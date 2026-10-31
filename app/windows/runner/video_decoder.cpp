#include "video_decoder.h"

#include <codecapi.h>
#include <mfapi.h>
#include <mferror.h>
#include <wmcodecdsp.h>

#include <algorithm>

#pragma comment(lib, "mfplat.lib")
#pragma comment(lib, "mfuuid.lib")
#pragma comment(lib, "wmcodecdspuuid.lib")

using Microsoft::WRL::ComPtr;

namespace {

// Android's encoder doesn't say its frame rate; timestamps only need to go
// up.
constexpr LONGLONG kFrameTime = 10'000'000 / 30;

std::string Failed(const char* what, HRESULT hr) {
  char text[96];
  snprintf(text, sizeof(text), "%s failed (0x%08lx)", what,
           static_cast<unsigned long>(hr));
  return text;
}

uint8_t Clamp(int value) {
  return static_cast<uint8_t>(std::clamp(value, 0, 255));
}

}  // namespace

std::unique_ptr<VideoDecoder> VideoDecoder::Create(std::string* error) {
  static const HRESULT started = MFStartup(MF_VERSION, MFSTARTUP_LITE);
  if (FAILED(started)) {
    *error = Failed("Media Foundation", started);
    return nullptr;
  }
  std::unique_ptr<VideoDecoder> self(new VideoDecoder());
  HRESULT hr = CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr,
                                CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(&self->decoder_));
  if (FAILED(hr)) {
    // Windows' N editions come without it.
    *error = hr == REGDB_E_CLASSNOTREG
                 ? "Windows has no H.264 decoder (install the Media Feature "
                   "Pack)"
                 : Failed("The H.264 decoder", hr);
    return nullptr;
  }
  ComPtr<ICodecAPI> codec;
  if (SUCCEEDED(self->decoder_.As(&codec))) {
    VARIANT low_latency;
    low_latency.vt = VT_UI4;
    low_latency.ulVal = TRUE;
    codec->SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
  }
  ComPtr<IMFMediaType> input;
  MFCreateMediaType(&input);
  input->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video);
  input->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_H264);
  hr = self->decoder_->SetInputType(0, input.Get(), 0);
  if (FAILED(hr)) {
    *error = Failed("Setting up the H.264 decoder", hr);
    return nullptr;
  }
  if (!self->PickOutput(error)) return nullptr;
  self->decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
  self->decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
  return self;
}

VideoDecoder::~VideoDecoder() {
  if (decoder_) {
    decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
  }
}

// Picks NV12 out, and reads the picture's size and colours from it.
bool VideoDecoder::PickOutput(std::string* error) {
  for (DWORD i = 0;; i++) {
    ComPtr<IMFMediaType> type;
    HRESULT hr = decoder_->GetOutputAvailableType(0, i, &type);
    if (FAILED(hr)) {
      *error = Failed("Choosing the decoder's output", hr);
      return false;
    }
    GUID subtype;
    if (FAILED(type->GetGUID(MF_MT_SUBTYPE, &subtype)) ||
        subtype != MFVideoFormat_NV12) {
      continue;
    }
    hr = decoder_->SetOutputType(0, type.Get(), 0);
    if (FAILED(hr)) {
      *error = Failed("Setting the decoder's output", hr);
      return false;
    }
    UINT32 width = 0, height = 0;
    MFGetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, &width, &height);
    coded_height_ = height;
    left_ = top_ = 0;
    width_ = width;
    height_ = height;
    // The picture, when it's smaller than what's decoded (1080 rows decode
    // as 1088).
    MFVideoArea area;
    if (SUCCEEDED(type->GetBlob(MF_MT_MINIMUM_DISPLAY_APERTURE,
                                reinterpret_cast<UINT8*>(&area), sizeof(area),
                                nullptr)) &&
        area.Area.cx > 0 && area.Area.cy > 0) {
      left_ = (std::max<LONG>)(area.OffsetX.value, 0);
      top_ = (std::max<LONG>)(area.OffsetY.value, 0);
      width_ = (std::min<uint32_t>)(area.Area.cx, width - left_);
      height_ = (std::min<uint32_t>)(area.Area.cy, height - top_);
    }
    bt709_ = MFGetAttributeUINT32(type.Get(), MF_MT_YUV_MATRIX,
                                  MFVideoTransferMatrix_BT601) ==
             MFVideoTransferMatrix_BT709;
    full_range_ = MFGetAttributeUINT32(type.Get(), MF_MT_VIDEO_NOMINAL_RANGE,
                                       MFNominalRange_16_235) ==
                  MFNominalRange_0_255;
    output_.Reset();
    return true;
  }
}

bool VideoDecoder::Decode(
    const uint8_t* data, size_t size,
    const std::function<void(const VideoFrame&)>& on_frame,
    std::string* error) {
  ComPtr<IMFMediaBuffer> buffer;
  HRESULT hr = MFCreateMemoryBuffer(static_cast<DWORD>(size), &buffer);
  if (FAILED(hr)) {
    *error = Failed("A buffer", hr);
    return false;
  }
  BYTE* into = nullptr;
  buffer->Lock(&into, nullptr, nullptr);
  memcpy(into, data, size);
  buffer->Unlock();
  buffer->SetCurrentLength(static_cast<DWORD>(size));
  ComPtr<IMFSample> sample;
  MFCreateSample(&sample);
  sample->AddBuffer(buffer.Get());
  sample->SetSampleTime(time_);
  sample->SetSampleDuration(kFrameTime);
  time_ += kFrameTime;
  hr = decoder_->ProcessInput(0, sample.Get(), 0);
  if (hr == MF_E_NOTACCEPTING) {
    if (!Drain(on_frame, error)) return false;
    hr = decoder_->ProcessInput(0, sample.Get(), 0);
  }
  if (FAILED(hr)) {
    *error = Failed("Taking a frame in", hr);
    return false;
  }
  return Drain(on_frame, error);
}

// Takes every picture the decoder has ready.
bool VideoDecoder::Drain(
    const std::function<void(const VideoFrame&)>& on_frame,
    std::string* error) {
  for (;;) {
    MFT_OUTPUT_STREAM_INFO info = {};
    decoder_->GetOutputStreamInfo(0, &info);
    if (!output_ || output_size_ < info.cbSize) {
      ComPtr<IMFMediaBuffer> buffer;
      HRESULT hr = MFCreateMemoryBuffer(info.cbSize, &buffer);
      if (FAILED(hr)) {
        *error = Failed("A buffer", hr);
        return false;
      }
      output_.Reset();
      MFCreateSample(&output_);
      output_->AddBuffer(buffer.Get());
      output_size_ = info.cbSize;
    }
    // Emptied, or the decoder refuses it.
    ComPtr<IMFMediaBuffer> empty;
    if (SUCCEEDED(output_->GetBufferByIndex(0, &empty))) {
      empty->SetCurrentLength(0);
    }
    MFT_OUTPUT_DATA_BUFFER out = {};
    out.pSample = output_.Get();
    DWORD status = 0;
    HRESULT hr = decoder_->ProcessOutput(0, 1, &out, &status);
    if (out.pEvents != nullptr) out.pEvents->Release();
    if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) return true;
    if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
      // The stream's size is known, or changed (the phone turned).
      if (!PickOutput(error)) return false;
      continue;
    }
    if (FAILED(hr)) {
      *error = Failed("Decoding a frame", hr);
      return false;
    }
    ComPtr<IMFMediaBuffer> buffer;
    if (FAILED(output_->GetBufferByIndex(0, &buffer))) continue;
    ComPtr<IMF2DBuffer> planes;
    BYTE* nv12 = nullptr;
    LONG pitch = 0;
    if (SUCCEEDED(buffer.As(&planes)) &&
        SUCCEEDED(planes->Lock2D(&nv12, &pitch))) {
      Convert(nv12, pitch);
      planes->Unlock2D();
    } else if (SUCCEEDED(buffer->Lock(&nv12, nullptr, nullptr))) {
      // Rows as wide as the decoded picture.
      Convert(nv12, static_cast<LONG>(width_ + left_ + 15) / 16 * 16);
      buffer->Unlock();
    } else {
      continue;
    }
    on_frame({rgba_.data(), width_, height_});
  }
}

// NV12 (a Y plane, then interleaved U and V at half size) to RGBA, through
// tables: a frame of a phone's screen is millions of pixels.
void VideoDecoder::Convert(const uint8_t* nv12, LONG pitch) {
  rgba_.resize(static_cast<size_t>(width_) * height_ * 4);
  if (tables_for_ != (bt709_ ? 2 : 0) + (full_range_ ? 1 : 0)) {
    tables_for_ = (bt709_ ? 2 : 0) + (full_range_ ? 1 : 0);
    // Fixed point, × 256: Y's scale, then V's part of red, U's and V's of
    // green, U's of blue.
    const int y_scale = full_range_ ? 256 : 298;
    const int y_offset = full_range_ ? 0 : 16;
    int rv, gu, gv, bu;
    if (bt709_) {
      rv = full_range_ ? 403 : 459;
      gu = full_range_ ? 48 : 55;
      gv = full_range_ ? 120 : 136;
      bu = full_range_ ? 475 : 541;
    } else {
      rv = full_range_ ? 359 : 409;
      gu = full_range_ ? 88 : 100;
      gv = full_range_ ? 183 : 208;
      bu = full_range_ ? 454 : 516;
    }
    for (int i = 0; i < 256; i++) {
      tables_.y[i] = (i - y_offset) * y_scale + 128;
      tables_.rv[i] = rv * (i - 128);
      tables_.g[i][0] = gu * (i - 128);
      tables_.g[i][1] = gv * (i - 128);
      tables_.bu[i] = bu * (i - 128);
    }
    for (int i = 0; i < kClampSize; i++) {
      tables_.clamp[i] = Clamp(i - kClampOffset);
    }
  }
  const Tables& t = tables_;
  const uint8_t* clamp = t.clamp + kClampOffset;
  const uint8_t* uv_plane = nv12 + static_cast<size_t>(coded_height_) * pitch;
  for (uint32_t row = 0; row < height_; row++) {
    const uint8_t* y = nv12 + static_cast<size_t>(top_ + row) * pitch + left_;
    const uint8_t* uv = uv_plane +
                        static_cast<size_t>((top_ + row) / 2) * pitch +
                        (left_ & ~1u);
    uint32_t* out = reinterpret_cast<uint32_t*>(rgba_.data()) +
                    static_cast<size_t>(row) * width_;
    // An odd left edge starts halfway through a pair.
    uint32_t x = 0;
    for (uint32_t odd = left_ & 1; x < width_; odd = 0, uv += 2) {
      const int r = t.rv[uv[1]];
      const int g = t.g[uv[0]][0] + t.g[uv[1]][1];
      const int b = t.bu[uv[0]];
      for (uint32_t end = (std::min)(x + 2 - odd, width_); x < end; x++) {
        const int c = t.y[y[x]];
        *out++ = clamp[(c + r) >> 8] | clamp[(c - g) >> 8] << 8 |
                 clamp[(c + b) >> 8] << 16 | 0xff000000u;
      }
    }
  }
}
