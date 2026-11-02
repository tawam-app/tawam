#ifndef RUNNER_MIRROR_H_
#define RUNNER_MIRROR_H_

#include <flutter/flutter_engine.h>
#include <flutter/method_channel.h>
#include <flutter/texture_registrar.h>
#include <windows.h>

#include <atomic>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "sound_player.h"
#include "video_decoder.h"

// The mirror and camera windows' video, on the tawam/mirror channel, as on
// Linux (linux/runner/mirror.h):
//
// "start" with a pipe handle (from StartMirror, through the bridge) decodes
// the H.264 in it ([VideoDecoder]) into a texture and returns the texture's
// ID; "stop" ends it. The runner tells Dart "size" ([width, height]) when the
// picture's size changes, "ended" at the end of the stream and "error" (a
// message) if decoding fails.
//
// The camera window: "start" with a map {fd, device, width, height} also
// sends the picture to the Tawam camera (`tawam_camera.dll`, a DirectShow
// camera other apps find) at `width` × `height`, letterboxed; "direction"
// turns or flips it (GStreamer's video-direction names: "identity", "90r",
// "180", "90l", "horiz", "vert", "ul-lr", "ur-ll"); "cameraDevice" returns
// the camera's name if it's set up (registered with Windows), else null.
//
// "startSound" with a pipe handle (from MirrorSoundPipe) plays the AAC in it
// ([SoundPlayer]); "soundMuted" (a bool) silences it. The runner tells Dart
// "soundError" (a message) if that fails; the picture goes on.
//
// "screenshot" returns the newest frame as [width, height, RGBA bytes], or
// null before the first.
//
// "fit" with [width, height, extra] shapes the window to a picture of that
// size with `extra` logical pixels of buttons under it.
class Mirror {
 public:
  // What the decoder's thread posts to `window`; FlutterWindow hands it to
  // OnPosted.
  static constexpr UINT kMessage = WM_APP + 1;

  Mirror(flutter::FlutterEngine* engine, HWND window);
  ~Mirror();

  // A kMessage, on the main thread.
  void OnPosted(WPARAM event, LPARAM generation);

 private:
  enum Event : WPARAM { kSize, kEnded, kError, kSoundError };

  void HandleCall(const flutter::MethodCall<flutter::EncodableValue>& call,
                  std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                      result);
  // Starts decoding from `pipe` (now ours); the texture's ID, or an error.
  // With `camera`, the picture also goes to the Tawam camera.
  void Start(HANDLE pipe, bool camera, int width, int height,
             flutter::MethodResult<flutter::EncodableValue>* result);
  void Stop();
  // Starts playing the sound from `pipe` (now ours).
  void StartSound(HANDLE pipe);
  void StopSound();
  void Fit(int64_t width, int64_t height, int64_t extra);

  // The decoder's thread.
  void Run(HANDLE pipe, unsigned generation);
  void Show(const VideoFrame& frame);
  void Post(Event event, unsigned generation);
  // The sound's thread.
  void RunSound(HANDLE pipe, unsigned generation);

  // The camera's DLL and its functions, once loaded.
  bool LoadCamera(std::string* error);

  HWND window_;
  flutter::TextureRegistrar* registrar_;
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> channel_;

  // Bumped per session, so a late post from an old one is ignored.
  std::atomic<unsigned> generation_{0};
  std::atomic<bool> stopping_{false};
  std::thread thread_;
  HANDLE pipe_ = nullptr;
  std::thread sound_thread_;
  HANDLE sound_pipe_ = nullptr;
  std::atomic<bool> sound_stopping_{false};
  std::atomic<bool> sound_muted_{false};
  std::string sound_error_;

  std::shared_ptr<flutter::TextureVariant> texture_;
  int64_t texture_id_ = -1;
  // The newest frame (decoder's thread) and the one Flutter shows (raster
  // thread), swapped under the lock, as on Linux.
  std::mutex lock_;
  std::vector<uint8_t> back_, front_;
  uint32_t back_width_ = 0, back_height_ = 0;
  bool fresh_ = false;
  FlutterDesktopPixelBuffer pixels_ = {};
  std::string error_;
  // The size last told to Dart (main thread).
  uint32_t told_width_ = 0, told_height_ = 0;

  // The camera window: how to turn the picture, and the camera it goes to.
  std::atomic<int> direction_{0};
  std::vector<uint8_t> turned_, camera_frame_;
  int camera_width_ = 0, camera_height_ = 0;
  HMODULE camera_dll_ = nullptr;
  void* camera_ = nullptr;
  void*(__cdecl* create_camera_)(int, int, float) = nullptr;
  void(__cdecl* delete_camera_)(void*) = nullptr;
  void(__cdecl* send_frame_)(void*, const void*) = nullptr;
};

#endif  // RUNNER_MIRROR_H_
