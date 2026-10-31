#include "flutter_window.h"

#include <commctrl.h>
#include <flutter/standard_method_codec.h>
#include <shellapi.h>

#include <optional>

#include "flutter/generated_plugin_registrant.h"
#include "utils.h"

#pragma comment(lib, "comctl32.lib")

namespace {

// Files dropped on the Flutter view go up to the main window, which sends
// them on.
LRESULT CALLBACK ForwardDrops(HWND hwnd, UINT message, WPARAM wparam,
                              LPARAM lparam, UINT_PTR, DWORD_PTR window) {
  if (message == WM_DROPFILES) {
    return ::SendMessage(reinterpret_cast<HWND>(window), message, wparam,
                         lparam);
  }
  return ::DefSubclassProc(hwnd, message, wparam, lparam);
}

}  // namespace

FlutterWindow::FlutterWindow(const flutter::DartProject& project,
                             bool accept_drops, bool video)
    : project_(project), accept_drops_(accept_drops), video_(video) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());
  SetChildContent(flutter_controller_->view()->GetNativeWindow());

  if (accept_drops_) {
    drop_channel_ =
        std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
            flutter_controller_->engine()->messenger(), "tawam/drop",
            &flutter::StandardMethodCodec::GetInstance());
    // The Flutter view fills the client area, so it takes the drops too.
    ::DragAcceptFiles(GetHandle(), TRUE);
    HWND view = flutter_controller_->view()->GetNativeWindow();
    ::DragAcceptFiles(view, TRUE);
    ::SetWindowSubclass(view, ForwardDrops, 1,
                        reinterpret_cast<DWORD_PTR>(GetHandle()));
  }

  if (video_) {
    mirror_ = std::make_unique<Mirror>(flutter_controller_->engine(),
                                       GetHandle());
  }

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    this->Show();
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

void FlutterWindow::OnDestroy() {
  // Before the engine its texture is in.
  mirror_ = nullptr;
  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
    case Mirror::kMessage:
      if (mirror_) mirror_->OnPosted(wparam, lparam);
      return 0;
    case WM_FONTCHANGE:
      flutter_controller_->engine()->ReloadSystemFonts();
      break;
    case WM_DROPFILES: {
      HDROP drop = reinterpret_cast<HDROP>(wparam);
      flutter::EncodableList paths;
      const UINT count = ::DragQueryFile(drop, 0xFFFFFFFF, nullptr, 0);
      for (UINT i = 0; i < count; i++) {
        const UINT length = ::DragQueryFile(drop, i, nullptr, 0);
        std::wstring path(length + 1, L'\0');
        ::DragQueryFile(drop, i, path.data(), length + 1);
        path.resize(length);
        paths.push_back(flutter::EncodableValue(Utf8FromUtf16(path.c_str())));
      }
      ::DragFinish(drop);
      if (drop_channel_ && !paths.empty()) {
        drop_channel_->InvokeMethod(
            "drop", std::make_unique<flutter::EncodableValue>(paths));
      }
      return 0;
    }
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
