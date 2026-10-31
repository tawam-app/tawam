#ifndef RUNNER_FLUTTER_WINDOW_H_
#define RUNNER_FLUTTER_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>

#include <memory>

#include "mirror.h"
#include "win32_window.h"

// A window that hosts a Flutter view, and passes files dropped on it to Dart.
class FlutterWindow : public Win32Window {
 public:
  // Creates a new FlutterWindow hosting a Flutter view running |project|.
  // With |accept_drops|, files dragged from Explorer onto it go to Dart;
  // with |video|, it can show a phone's screen or camera ([Mirror]).
  FlutterWindow(const flutter::DartProject& project, bool accept_drops,
                bool video);
  virtual ~FlutterWindow();

 protected:
  // Win32Window:
  bool OnCreate() override;
  void OnDestroy() override;
  LRESULT MessageHandler(HWND window, UINT const message, WPARAM const wparam,
                         LPARAM const lparam) noexcept override;

 private:
  // The project to run.
  flutter::DartProject project_;

  // The Flutter instance hosted by this window.
  std::unique_ptr<flutter::FlutterViewController> flutter_controller_;

  bool accept_drops_;
  bool video_;

  // `tawam/drop`, as on Linux: "drop" with the dropped files' paths.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      drop_channel_;

  // The mirror and camera windows' video.
  std::unique_ptr<Mirror> mirror_;
};

#endif  // RUNNER_FLUTTER_WINDOW_H_
