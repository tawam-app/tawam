#ifndef RUNNER_SOUND_PLAYER_H_
#define RUNNER_SOUND_PLAYER_H_

#include <mftransform.h>
#include <windows.h>
#include <mmsystem.h>
#include <wrl/client.h>

#include <array>
#include <cstdint>
#include <string>
#include <vector>

// Plays the phone's sound: AAC frames, each with its ADTS header, through
// Media Foundation's decoder to Windows' default output. It's made on the
// sound's thread and used only there.
class SoundPlayer {
 public:
  SoundPlayer() = default;
  ~SoundPlayer();
  SoundPlayer(const SoundPlayer&) = delete;
  SoundPlayer& operator=(const SoundPlayer&) = delete;

  // One frame. False, with `error` set, if it can't play. `muted` plays
  // silence, so the timing stays.
  bool Play(const uint8_t* frame, size_t size, bool muted, std::string* error);

  void Close();

 private:
  // Sets up for the format the first frame's header says.
  bool Open(const uint8_t* header, std::string* error);
  bool Drain(bool muted, std::string* error);
  // Queues decoded samples for the output; dropped if it's backed up, so
  // the delay stays short.
  void Output(const uint8_t* pcm, size_t size, bool muted);

  // Buffers given to Windows at a time, about 20 ms each: about 160 ms at most.
  static constexpr size_t kBlocks = 8;
  struct Block {
    WAVEHDR header = {};
    std::vector<uint8_t> data;
    bool prepared = false;
  };

  Microsoft::WRL::ComPtr<IMFTransform> decoder_;
  Microsoft::WRL::ComPtr<IMFSample> output_;
  DWORD output_size_ = 0;
  LONGLONG time_ = 0;
  LONGLONG frame_time_ = 0;
  HWAVEOUT device_ = nullptr;
  std::array<Block, kBlocks> blocks_;
};

#endif  // RUNNER_SOUND_PLAYER_H_
