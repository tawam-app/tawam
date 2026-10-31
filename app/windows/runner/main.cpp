#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <shobjidl.h>
#include <windows.h>

#include "flutter_window.h"
#include "utils.h"

namespace {

// The main window's title: a second launch finds the first by it.
constexpr const wchar_t kMainTitle[] = L"Tawam";

// Held by the main window's process; a second launch sees it.
constexpr const wchar_t kMainMutex[] = L"Local\\app.tawam.Desktop.Window";

// What the arguments ask for, as on Linux (linux/runner/main.cc).
struct WindowKind {
  const wchar_t* title;
  int width;
  int height;
  bool main;
  // The mirror and camera windows: a video decoder for the window.
  bool video = false;
};

// `--reply ID` (Reply pressed on a phone's notification): a small window with
// just the reply box. `--mirror ID`: a phone's screen, in a window of its own.
// `--camera ID`: its camera, which the window also hands to the Tawam camera. `--send-link ID` (the tray): a small window for typing a
// link to send to a phone. `--call ID` (the tray), `--call-number NUMBER`
// (tawamd, asking which phone) or `tel:NUMBER`: a small window for sending a
// number to call. Otherwise the main window.
WindowKind KindFor(const std::vector<std::string>& args) {
  const std::string first = args.empty() ? "" : args[0];
  if (first == "--reply") return {L"Reply", 460, 260, false};
  // A phone held upright; it follows the picture's shape once it comes.
  if (first == "--mirror") return {L"Phone screen", 400, 820, false, true};
  // A 16:9 preview with the bar under it.
  if (first == "--camera") return {L"Phone camera", 640, 440, false, true};
  if (first == "--send-link") return {L"Send a link", 460, 260, false};
  if (first == "--call" || first == "--call-number" ||
      _strnicmp(first.c_str(), "tel:", 4) == 0) {
    // Room for picking the phone when there's more than one.
    return {L"Call on phone", 460, 330, false};
  }
  return {kMainTitle, 1280, 720, true};
}

// If the main window is open in another process, brings it up and returns
// true.
bool ShowRunningMain() {
  HWND running = ::FindWindow(L"FLUTTER_RUNNER_WIN32_WINDOW", kMainTitle);
  if (running == nullptr) return false;
  if (::IsIconic(running)) ::ShowWindow(running, SW_RESTORE);
  ::SetForegroundWindow(running);
  return true;
}

}  // namespace

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t *command_line, _In_ int show_command) {
  // Attach to console when present (e.g., 'flutter run') or create a
  // new console when running with a debugger.
  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }

  // The app ID tawamd's toasts and the Start menu shortcut carry, so the
  // taskbar groups them with this window.
  ::SetCurrentProcessExplicitAppUserModelID(L"app.tawam.Desktop");

  std::vector<std::string> command_line_arguments =
      GetCommandLineArguments();
  const WindowKind kind = KindFor(command_line_arguments);

  // One main window: a second launch (the Start menu, the tray's "Open
  // Tawam") shows the first and exits. The other windows stand on their own,
  // and so do debug builds (`flutter run`) beside an installed Tawam.
#ifdef NDEBUG
  if (kind.main) {
    ::CreateMutex(nullptr, TRUE, kMainMutex);
    if (::GetLastError() == ERROR_ALREADY_EXISTS && ShowRunningMain()) {
      return EXIT_SUCCESS;
    }
  }
#endif

  // Initialize COM, so that it is available for use in the library and/or
  // plugins.
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  flutter::DartProject project(L"data");

  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project, kind.main, kind.video);
  Win32Window::Point origin(10, 10);
  Win32Window::Size size(kind.width, kind.height);
  if (!window.Create(kind.title, origin, size)) {
    return EXIT_FAILURE;
  }
  window.SetQuitOnClose(true);

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }

  ::CoUninitialize();
  return EXIT_SUCCESS;
}
