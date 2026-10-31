#ifndef RUNNER_VIDEO_DECODER_H_
#define RUNNER_VIDEO_DECODER_H_

#include <mftransform.h>
#include <windows.h>
#include <wrl/client.h>

#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <vector>

// A decoded picture: RGBA, `width` × `height`, rows packed.
struct VideoFrame {
  const uint8_t* rgba;
  uint32_t width;
  uint32_t height;
};

// Decodes an H.264 byte stream (Annex B), a frame at a time, with Media
// Foundation's decoder, as GStreamer's decodebin does on Linux
// (linux/runner/mirror.cc). It's set for the least delay: each frame comes
// out as soon as it's in. Use it from one thread, with COM started there.
class VideoDecoder {
 public:
  // The decoder, or null with `error` set.
  static std::unique_ptr<VideoDecoder> Create(std::string* error);
  ~VideoDecoder();

  // Feeds `size` bytes (a frame, or the stream's parameter sets); calls
  // `on_frame` for each picture that comes out. False with `error` set if
  // decoding failed.
  bool Decode(const uint8_t* data, size_t size,
              const std::function<void(const VideoFrame&)>& on_frame,
              std::string* error);

 private:
  VideoDecoder() = default;
  bool PickOutput(std::string* error);
  bool Drain(const std::function<void(const VideoFrame&)>& on_frame,
             std::string* error);
  void Convert(const uint8_t* nv12, LONG pitch);

  Microsoft::WRL::ComPtr<IMFTransform> decoder_;
  Microsoft::WRL::ComPtr<IMFSample> output_;
  DWORD output_size_ = 0;
  LONGLONG time_ = 0;
  // The output's layout: the decoded size (rows a multiple of 16) and the
  // picture in it.
  uint32_t coded_height_ = 0;
  uint32_t left_ = 0, top_ = 0, width_ = 0, height_ = 0;
  // YUV to RGB: BT.709 (else BT.601), full range (else limited).
  bool bt709_ = false;
  bool full_range_ = false;
  std::vector<uint8_t> rgba_;
  // Convert's lookups, for the colours they were made for (-1: none yet).
  static constexpr int kClampOffset = 512;
  static constexpr int kClampSize = 1536;
  struct Tables {
    int y[256], rv[256], g[256][2], bu[256];
    uint8_t clamp[kClampSize];
  } tables_;
  int tables_for_ = -1;
};

#endif  // RUNNER_VIDEO_DECODER_H_
