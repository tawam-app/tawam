#include "sound_player.h"

#include <mfapi.h>
#include <mferror.h>
#include <mmsystem.h>
#include <wmcodecdsp.h>

#include <cstdio>
#include <cstring>

#pragma comment(lib, "mfplat.lib")
#pragma comment(lib, "mfuuid.lib")
#pragma comment(lib, "wmcodecdspuuid.lib")
#pragma comment(lib, "winmm.lib")

using Microsoft::WRL::ComPtr;

namespace {

constexpr size_t kAdtsHeader = 7;
constexpr UINT32 kSamplesPerFrame = 1024;

// AAC's sample rates, by the number its headers call them.
constexpr UINT32 kRates[] = {96000, 88200, 64000, 48000, 44100, 32000, 24000,
                             22050, 16000, 12000, 11025, 8000,  7350};

std::string Failed(const char* what, HRESULT hr) {
  char text[96];
  snprintf(text, sizeof(text), "%s failed (0x%08lx)", what,
           static_cast<unsigned long>(hr));
  return text;
}

}  // namespace

SoundPlayer::~SoundPlayer() { Close(); }

void SoundPlayer::Close() {
  if (device_ != nullptr) {
    ::waveOutReset(device_);
    for (Block& block : blocks_) {
      if (block.prepared) {
        ::waveOutUnprepareHeader(device_, &block.header, sizeof(block.header));
        block.prepared = false;
      }
    }
    ::waveOutClose(device_);
    device_ = nullptr;
  }
  if (decoder_) {
    decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
    decoder_.Reset();
  }
}

bool SoundPlayer::Open(const uint8_t* header, std::string* error) {
  const UINT32 object_type = (header[2] >> 6) + 1;
  const UINT32 rate_index = (header[2] >> 2) & 0x0f;
  const UINT32 channels = ((header[2] & 1) << 2) | (header[3] >> 6);
  if (rate_index >= ARRAYSIZE(kRates) || channels == 0) {
    *error = "the sound's format isn't one Windows can play";
    return false;
  }
  const UINT32 rate = kRates[rate_index];
  static const HRESULT started = MFStartup(MF_VERSION, MFSTARTUP_LITE);
  if (FAILED(started)) {
    *error = Failed("Media Foundation", started);
    return false;
  }
  HRESULT hr = CoCreateInstance(CLSID_CMSAACDecMFT, nullptr,
                                CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&decoder_));
  if (FAILED(hr)) {
    // Windows' N editions come without it.
    *error = hr == REGDB_E_CLASSNOTREG
                 ? "Windows has no AAC decoder (install the Media Feature Pack)"
                 : Failed("The AAC decoder", hr);
    return false;
  }
  // Raw frames: HEAACWAVEINFO's fields past its WAVEFORMATEX (all zero is raw
  // AAC, profile not said), then the AudioSpecificConfig.
  uint8_t user_data[14] = {};
  user_data[12] = static_cast<uint8_t>((object_type << 3) | (rate_index >> 1));
  user_data[13] = static_cast<uint8_t>((rate_index << 7) | (channels << 3));
  ComPtr<IMFMediaType> input;
  MFCreateMediaType(&input);
  input->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Audio);
  input->SetGUID(MF_MT_SUBTYPE, MFAudioFormat_AAC);
  input->SetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND, rate);
  input->SetUINT32(MF_MT_AUDIO_NUM_CHANNELS, channels);
  input->SetUINT32(MF_MT_AAC_PAYLOAD_TYPE, 0);
  input->SetBlob(MF_MT_USER_DATA, user_data, sizeof(user_data));
  hr = decoder_->SetInputType(0, input.Get(), 0);
  if (FAILED(hr)) {
    *error = Failed("Setting up the AAC decoder", hr);
    return false;
  }
  // 16-bit samples, which the old output takes everywhere.
  WAVEFORMATEX format = {};
  for (DWORD i = 0;; i++) {
    ComPtr<IMFMediaType> type;
    hr = decoder_->GetOutputAvailableType(0, i, &type);
    if (FAILED(hr)) {
      *error = Failed("Choosing the decoder's output", hr);
      return false;
    }
    GUID subtype;
    if (FAILED(type->GetGUID(MF_MT_SUBTYPE, &subtype)) ||
        subtype != MFAudioFormat_PCM ||
        MFGetAttributeUINT32(type.Get(), MF_MT_AUDIO_BITS_PER_SAMPLE, 0) != 16) {
      continue;
    }
    hr = decoder_->SetOutputType(0, type.Get(), 0);
    if (FAILED(hr)) {
      *error = Failed("Setting the decoder's output", hr);
      return false;
    }
    format.wFormatTag = WAVE_FORMAT_PCM;
    format.nChannels = static_cast<WORD>(
        MFGetAttributeUINT32(type.Get(), MF_MT_AUDIO_NUM_CHANNELS, channels));
    format.nSamplesPerSec =
        MFGetAttributeUINT32(type.Get(), MF_MT_AUDIO_SAMPLES_PER_SECOND, rate);
    format.wBitsPerSample = 16;
    format.nBlockAlign = format.nChannels * 2;
    format.nAvgBytesPerSec = format.nSamplesPerSec * format.nBlockAlign;
    break;
  }
  frame_time_ = LONGLONG{10'000'000} * kSamplesPerFrame / rate;
  decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
  decoder_->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
  const MMRESULT opened = ::waveOutOpen(&device_, WAVE_MAPPER, &format, 0, 0,
                                        CALLBACK_NULL);
  if (opened != MMSYSERR_NOERROR) {
    device_ = nullptr;
    *error = "Windows has no sound output to play on (" +
             std::to_string(opened) + ")";
    return false;
  }
  return true;
}

bool SoundPlayer::Play(const uint8_t* frame, size_t size, bool muted,
                       std::string* error) {
  // The pipe gives whole frames; anything else isn't one.
  if (size <= kAdtsHeader || frame[0] != 0xff || (frame[1] & 0xf0) != 0xf0) {
    return true;
  }
  if (!decoder_ && !Open(frame, error)) return false;
  const DWORD raw = static_cast<DWORD>(size - kAdtsHeader);
  ComPtr<IMFMediaBuffer> buffer;
  HRESULT hr = MFCreateMemoryBuffer(raw, &buffer);
  if (FAILED(hr)) {
    *error = Failed("A buffer", hr);
    return false;
  }
  BYTE* into = nullptr;
  buffer->Lock(&into, nullptr, nullptr);
  memcpy(into, frame + kAdtsHeader, raw);
  buffer->Unlock();
  buffer->SetCurrentLength(raw);
  ComPtr<IMFSample> sample;
  MFCreateSample(&sample);
  sample->AddBuffer(buffer.Get());
  sample->SetSampleTime(time_);
  sample->SetSampleDuration(frame_time_);
  time_ += frame_time_;
  hr = decoder_->ProcessInput(0, sample.Get(), 0);
  if (hr == MF_E_NOTACCEPTING) {
    if (!Drain(muted, error)) return false;
    hr = decoder_->ProcessInput(0, sample.Get(), 0);
  }
  if (FAILED(hr)) {
    *error = Failed("Taking sound in", hr);
    return false;
  }
  return Drain(muted, error);
}

// Takes everything the decoder has ready.
bool SoundPlayer::Drain(bool muted, std::string* error) {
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
    ComPtr<IMFMediaBuffer> buffer;
    output_->GetBufferByIndex(0, &buffer);
    buffer->SetCurrentLength(0);
    MFT_OUTPUT_DATA_BUFFER out = {};
    out.pSample = output_.Get();
    DWORD status = 0;
    HRESULT hr = decoder_->ProcessOutput(0, 1, &out, &status);
    if (out.pEvents != nullptr) out.pEvents->Release();
    if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) return true;
    if (FAILED(hr)) {
      *error = Failed("Decoding sound", hr);
      return false;
    }
    BYTE* pcm = nullptr;
    DWORD length = 0;
    if (SUCCEEDED(buffer->Lock(&pcm, nullptr, &length))) {
      Output(pcm, length, muted);
      buffer->Unlock();
    }
  }
}

void SoundPlayer::Output(const uint8_t* pcm, size_t size, bool muted) {
  if (size == 0) return;
  for (Block& block : blocks_) {
    if (block.prepared) {
      if ((block.header.dwFlags & WHDR_DONE) == 0) continue;
      ::waveOutUnprepareHeader(device_, &block.header, sizeof(block.header));
      block.prepared = false;
    }
    if (muted) {
      block.data.assign(size, uint8_t{0});
    } else {
      block.data.assign(pcm, pcm + size);
    }
    block.header = {};
    block.header.lpData = reinterpret_cast<LPSTR>(block.data.data());
    block.header.dwBufferLength = static_cast<DWORD>(size);
    if (::waveOutPrepareHeader(device_, &block.header, sizeof(block.header)) !=
        MMSYSERR_NOERROR) {
      return;
    }
    block.prepared = true;
    ::waveOutWrite(device_, &block.header, sizeof(block.header));
    return;
  }
}
