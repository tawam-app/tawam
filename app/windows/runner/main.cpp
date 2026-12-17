#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <shobjidl.h>
#include <windows.h>

#include <cctype>
#include <string>
#include <vector>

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

// The name a mirror or camera window goes by for its phone (`--mirror ID`,
// `--camera ID`): one such window per phone, so a second click on "Show
// screen" or "Use its camera" brings it up instead of opening another (and
// starting the phone's session again). Empty for the other windows, or with
// no usable ID.
std::wstring MediaKey(const std::vector<std::string>& args) {
  if (args.size() < 2) return L"";
  const wchar_t* kind = args[0] == "--mirror"   ? L"Mirror"
                        : args[0] == "--camera" ? L"Camera"
                                                : nullptr;
  if (kind == nullptr || args[1].empty() || args[1].size() > 128) return L"";
  std::wstring key = L"app.tawam.Desktop.";
#ifndef NDEBUG
  // Debug builds (`flutter run`) apart from an installed Tawam's windows.
  key += L"Debug.";
#endif
  key += kind;
  key += L".";
  for (const char c : args[1]) {
    if (!isalnum(static_cast<unsigned char>(c))) return L"";
    key += static_cast<wchar_t>(c);
  }
  return key;
}

// If the window named `key` (MediaKey) is open in another process, brings it
// up and returns true.
bool ShowRunningMedia(const std::wstring& key) {
  struct Search {
    const wchar_t* key;
    HWND found;
  } search{key.c_str(), nullptr};
  ::EnumWindows(
      [](HWND window, LPARAM param) -> BOOL {
        auto* search = reinterpret_cast<Search*>(param);
        if (::GetPropW(window, search->key) == nullptr) return TRUE;
        search->found = window;
        return FALSE;
      },
      reinterpret_cast<LPARAM>(&search));
  if (search.found == nullptr) return false;
  if (::IsIconic(search.found)) ::ShowWindow(search.found, SW_RESTORE);
  ::SetForegroundWindow(search.found);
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

  // One mirror or camera window per phone: a second launch shows the first
  // (once it has a window: it may still be starting) and exits. The mutex is
  // held until this process ends.
  const std::wstring media_key = MediaKey(command_line_arguments);
  if (!media_key.empty()) {
    const std::wstring mutex = L"Local\\" + media_key;
    ::CreateMutexW(nullptr, TRUE, mutex.c_str());
    if (::GetLastError() == ERROR_ALREADY_EXISTS) {
      for (int tries = 0; tries < 30 && !ShowRunningMedia(media_key);
           tries++) {
        ::Sleep(100);
      }
      return EXIT_SUCCESS;
    }
  }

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
  // Found by ShowRunningMedia. A property's name is a global atom, readable
  // from other processes.
  if (!media_key.empty()) {
    ::SetPropW(window.GetHandle(), media_key.c_str(),
               reinterpret_cast<HANDLE>(1));
  }

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }

  ::CoUninitialize();
  return EXIT_SUCCESS;
}
