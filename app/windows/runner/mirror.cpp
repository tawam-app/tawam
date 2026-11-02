#include "mirror.h"

#include <flutter/plugin_registrar_windows.h>
#include <flutter/standard_method_codec.h>

#include <algorithm>
#include <cstring>
#include <optional>

#include "utils.h"

namespace {

// The Tawam camera's filter, as `tawam_camera.dll` registers it
// (windows/camera/camera.cpp).
constexpr wchar_t kCameraClsid[] = L"{DEF8EC6B-376D-4C97-80FF-0C0940DAF1DF}";
constexpr char kCameraName[] = "Tawam camera";

// GStreamer's video-direction names, in Direction's order.
constexpr const char* kDirections[] = {"identity", "90r",  "180",   "90l",
                                       "horiz",    "vert", "ul-lr", "ur-ll"};

// tawam_camera.dll, beside tawam.exe.
std::wstring CameraDll() {
  wchar_t exe[MAX_PATH];
  DWORD length = ::GetModuleFileName(nullptr, exe, MAX_PATH);
  std::wstring path(exe, length);
  return path.substr(0, path.find_last_of(L'\\') + 1) + L"tawam_camera.dll";
}

// Whether the Tawam camera is registered with Windows, where apps find it.
bool CameraRegistered() {
  std::wstring key = std::wstring(L"CLSID\\") + kCameraClsid +
                     L"\\InprocServer32";
  wchar_t path[MAX_PATH];
  DWORD size = sizeof(path);
  if (::RegGetValue(HKEY_CLASSES_ROOT, key.c_str(), nullptr, RRF_RT_REG_SZ,
                    nullptr, path, &size) != ERROR_SUCCESS) {
    return false;
  }
  return ::GetFileAttributes(path) != INVALID_FILE_ATTRIBUTES;
}

const flutter::EncodableValue* Lookup(const flutter::EncodableMap& map,
                                      const char* key) {
  auto it = map.find(flutter::EncodableValue(key));
  return it == map.end() ? nullptr : &it->second;
}

// An int from the codec, which sends small ones as 32 bits.
std::optional<int64_t> AsInt(const flutter::EncodableValue* value) {
  if (value == nullptr) return std::nullopt;
  if (auto i = std::get_if<int32_t>(value)) return *i;
  if (auto i = std::get_if<int64_t>(value)) return *i;
  return std::nullopt;
}

}  // namespace

Mirror::Mirror(flutter::FlutterEngine* engine, HWND window)
    : window_(window) {
  // The textures come through a plugin's registrar, which the manager keeps.
  registrar_ = flutter::PluginRegistrarManager::GetInstance()
                   ->GetRegistrar<flutter::PluginRegistrarWindows>(
                       engine->GetRegistrarForPlugin("TawamMirror"))
                   ->texture_registrar();
  channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      engine->messenger(), "tawam/mirror",
      &flutter::StandardMethodCodec::GetInstance());
  channel_->SetMethodCallHandler([this](const auto& call, auto result) {
    HandleCall(call, std::move(result));
  });
}

Mirror::~Mirror() {
  Stop();
  if (camera_dll_ != nullptr) ::FreeLibrary(camera_dll_);
}

void Mirror::HandleCall(
    const flutter::MethodCall<flutter::EncodableValue>& call,
    std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>> result) {
  const std::string& method = call.method_name();
  const flutter::EncodableValue* args = call.arguments();
  if (method == "start") {
    if (auto handle = AsInt(args)) {
      // A handle the bridge opened for us, sign-extended as Windows does.
      HANDLE pipe = reinterpret_cast<HANDLE>(static_cast<intptr_t>(
          static_cast<int32_t>(*handle)));
      return Start(pipe, false, 0, 0, result.get());
    }
    auto map = args != nullptr ? std::get_if<flutter::EncodableMap>(args)
                               : nullptr;
    auto handle = map != nullptr ? AsInt(Lookup(*map, "fd")) : std::nullopt;
    auto width = map != nullptr ? AsInt(Lookup(*map, "width")) : std::nullopt;
    auto height = map != nullptr ? AsInt(Lookup(*map, "height")) : std::nullopt;
    auto device = map != nullptr ? Lookup(*map, "device") : nullptr;
    // The camera's name: there's only one.
    auto name = device != nullptr ? std::get_if<std::string>(device) : nullptr;
    if (!handle) {
      return result->Error("arguments", "bad arguments");
    }
    HANDLE pipe = reinterpret_cast<HANDLE>(
        static_cast<intptr_t>(static_cast<int32_t>(*handle)));
    // Its size must be a multiple of 4.
    if (!width || !height || name == nullptr || *width <= 0 || *height <= 0 ||
        *width % 4 != 0 || *height % 4 != 0) {
      ::CloseHandle(pipe);
      return result->Error("arguments", "bad arguments");
    }
    return Start(pipe, true, static_cast<int>(*width),
                 static_cast<int>(*height), result.get());
  }
  if (method == "direction") {
    auto name = args != nullptr ? std::get_if<std::string>(args) : nullptr;
    if (name != nullptr) {
      auto found = std::find(std::begin(kDirections), std::end(kDirections),
                             *name);
      if (found != std::end(kDirections)) {
        direction_ = static_cast<int>(found - std::begin(kDirections));
      }
    }
    return result->Success();
  }
  if (method == "cameraDevice") {
    return CameraRegistered()
               ? result->Success(flutter::EncodableValue(kCameraName))
               : result->Success();
  }
  if (method == "fit") {
    auto list = args != nullptr ? std::get_if<flutter::EncodableList>(args)
                                : nullptr;
    if (list != nullptr && list->size() == 3) {
      Fit(AsInt(&(*list)[0]).value_or(-1), AsInt(&(*list)[1]).value_or(-1),
          AsInt(&(*list)[2]).value_or(-1));
    }
    return result->Success();
  }
  if (method == "screenshot") {
    // The newest frame: [width, height, RGBA bytes], or null before the first.
    std::lock_guard<std::mutex> hold(lock_);
    if (back_.empty()) return result->Success();
    return result->Success(flutter::EncodableValue(flutter::EncodableList{
        flutter::EncodableValue(static_cast<int64_t>(back_width_)),
        flutter::EncodableValue(static_cast<int64_t>(back_height_)),
        flutter::EncodableValue(back_),
    }));
  }
  if (method == "startSound") {
    auto handle = AsInt(args);
    if (!handle) return result->Error("arguments", "bad arguments");
    StartSound(reinterpret_cast<HANDLE>(
        static_cast<intptr_t>(static_cast<int32_t>(*handle))));
    return result->Success();
  }
  if (method == "soundMuted") {
    auto muted = args != nullptr ? std::get_if<bool>(args) : nullptr;
    if (muted != nullptr) sound_muted_ = *muted;
    return result->Success();
  }
  if (method == "stop") {
    Stop();
    return result->Success();
  }
  result->NotImplemented();
}

bool Mirror::LoadCamera(std::string* error) {
  if (send_frame_ != nullptr) return true;
  if (camera_dll_ == nullptr) {
    camera_dll_ = ::LoadLibrary(CameraDll().c_str());
  }
  if (camera_dll_ == nullptr) {
    *error = "tawam_camera.dll is missing";
    return false;
  }
  create_camera_ = reinterpret_cast<decltype(create_camera_)>(
      ::GetProcAddress(camera_dll_, "scCreateCamera"));
  delete_camera_ = reinterpret_cast<decltype(delete_camera_)>(
      ::GetProcAddress(camera_dll_, "scDeleteCamera"));
  send_frame_ = reinterpret_cast<decltype(send_frame_)>(
      ::GetProcAddress(camera_dll_, "scSendFrame"));
  if (create_camera_ == nullptr || delete_camera_ == nullptr ||
      send_frame_ == nullptr) {
    send_frame_ = nullptr;
    *error = "tawam_camera.dll is broken";
    return false;
  }
  return true;
}

void Mirror::Start(HANDLE pipe, bool camera, int width,
                   int height,
                   flutter::MethodResult<flutter::EncodableValue>* result) {
  Stop();
  if (camera) {
    std::string error;
    if (!LoadCamera(&error)) {
      ::CloseHandle(pipe);
      return result->Error("camera", error);
    }
    // Frames go out as they come (0: no pacing).
    camera_ = create_camera_(width, height, 0);
    if (camera_ == nullptr) {
      ::CloseHandle(pipe);
      return result->Error("camera",
                           "the Tawam camera device is in use by another "
                           "window");
    }
    camera_width_ = width;
    camera_height_ = height;
    camera_frame_.assign(static_cast<size_t>(width) * height * 3, uint8_t{0});
  }
  pipe_ = pipe;
  stopping_ = false;
  texture_ = std::make_shared<flutter::TextureVariant>(
      flutter::PixelBufferTexture([this](size_t, size_t)
                                      -> const FlutterDesktopPixelBuffer* {
        std::lock_guard<std::mutex> hold(lock_);
        if (fresh_) {
          std::swap(front_, back_);
          pixels_.width = back_width_;
          pixels_.height = back_height_;
          fresh_ = false;
        }
        if (front_.empty()) return nullptr;
        pixels_.buffer = front_.data();
        return &pixels_;
      }));
  texture_id_ = registrar_->RegisterTexture(texture_.get());
  const unsigned generation = ++generation_;
  thread_ = std::thread([this, pipe, generation] { Run(pipe, generation); });
  result->Success(flutter::EncodableValue(texture_id_));
}

void Mirror::StartSound(HANDLE pipe) {
  StopSound();
  sound_pipe_ = pipe;
  sound_stopping_ = false;
  const unsigned generation = generation_;
  sound_thread_ = std::thread([this, pipe, generation] {
    RunSound(pipe, generation);
  });
}

void Mirror::StopSound() {
  if (sound_thread_.joinable()) {
    sound_stopping_ = true;
    // A read waiting for the phone ends only when cancelled.
    HANDLE thread = sound_thread_.native_handle();
    while (::WaitForSingleObject(thread, 20) == WAIT_TIMEOUT) {
      ::CancelSynchronousIo(thread);
    }
    sound_thread_.join();
  }
  if (sound_pipe_ != nullptr) {
    ::CloseHandle(sound_pipe_);
    sound_pipe_ = nullptr;
  }
}

// The sound's thread. A frame per read, as with the picture. A failure leaves
// the picture alone, and closing the pipe tells tawamd to stop writing to it.
void Mirror::RunSound(HANDLE pipe, unsigned generation) {
  ::CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  std::string error;
  SoundPlayer player;
  std::vector<uint8_t> buffer(1 << 14);
  while (!sound_stopping_) {
    DWORD read = 0;
    if (!::ReadFile(pipe, buffer.data(), static_cast<DWORD>(buffer.size()),
                    &read, nullptr)) {
      const DWORD why = ::GetLastError();
      if (!sound_stopping_ && why != ERROR_BROKEN_PIPE) {
        error = "reading the sound failed (" + std::to_string(why) + ")";
      }
      break;
    }
    if (!player.Play(buffer.data(), read, sound_muted_, &error)) break;
  }
  if (!error.empty() && !sound_stopping_) {
    {
      std::lock_guard<std::mutex> hold(lock_);
      sound_error_ = error;
    }
    Post(kSoundError, generation);
  }
  player.Close();
  ::CoUninitialize();
}

void Mirror::Stop() {
  StopSound();
  if (thread_.joinable()) {
    generation_++;
    stopping_ = true;
    // A read waiting for the phone ends only when cancelled.
    HANDLE thread = thread_.native_handle();
    while (::WaitForSingleObject(thread, 20) == WAIT_TIMEOUT) {
      ::CancelSynchronousIo(thread);
    }
    thread_.join();
  }
  if (pipe_ != nullptr) {
    ::CloseHandle(pipe_);
    pipe_ = nullptr;
  }
  if (texture_id_ >= 0) {
    // Flutter may still be reading it: it goes when Flutter's done.
    auto texture = texture_;
    registrar_->UnregisterTexture(texture_id_, [texture] {});
    texture_ = nullptr;
    texture_id_ = -1;
  }
  {
    std::lock_guard<std::mutex> hold(lock_);
    back_.clear();
    fresh_ = false;
  }
  told_width_ = told_height_ = 0;
  if (camera_ != nullptr) {
    delete_camera_(camera_);
    camera_ = nullptr;
  }
}

void Mirror::Run(HANDLE pipe, unsigned generation) {
  ::CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  std::string error;
  auto decoder = VideoDecoder::Create(&error);
  // A frame per read; one bigger than the buffer comes in parts.
  std::vector<uint8_t> message, buffer(1 << 20);
  while (decoder != nullptr && !stopping_) {
    DWORD read = 0;
    BOOL ok = ::ReadFile(pipe, buffer.data(), static_cast<DWORD>(buffer.size()),
                         &read, nullptr);
    DWORD why = ok ? ERROR_SUCCESS : ::GetLastError();
    if (!ok && why != ERROR_MORE_DATA) {
      if (stopping_) break;
      if (why == ERROR_BROKEN_PIPE) {
        Post(kEnded, generation);
      } else {
        error = "reading the video failed (" + std::to_string(why) + ")";
      }
      break;
    }
    message.insert(message.end(), buffer.begin(), buffer.begin() + read);
    if (why == ERROR_MORE_DATA) continue;
    if (!decoder->Decode(message.data(), message.size(),
                         [this](const VideoFrame& frame) { Show(frame); },
                         &error)) {
      break;
    }
    message.clear();
  }
  if (!error.empty() && !stopping_) {
    {
      std::lock_guard<std::mutex> hold(lock_);
      error_ = error;
    }
    Post(kError, generation);
  }
  decoder = nullptr;
  ::CoUninitialize();
}

// A decoded frame (the decoder's thread): turned as asked, for Flutter and
// the camera.
void Mirror::Show(const VideoFrame& frame) {
  const uint8_t* rgba = frame.rgba;
  uint32_t width = frame.width, height = frame.height;
  // Read once: the main thread may change it while this frame turns.
  const int direction = direction_;
  if (camera_ != nullptr && direction != 0) {
    const bool sideways = direction == 1 || direction == 3 || direction == 6 ||
                          direction == 7;
    const uint32_t w = frame.width, h = frame.height;
    width = sideways ? h : w;
    height = sideways ? w : h;
    turned_.resize(static_cast<size_t>(width) * height * 4);
    const uint32_t* from = reinterpret_cast<const uint32_t*>(frame.rgba);
    uint32_t* to = reinterpret_cast<uint32_t*>(turned_.data());
    for (uint32_t y = 0; y < height; y++) {
      for (uint32_t x = 0; x < width; x++) {
        uint32_t sx, sy;
        switch (direction) {
          case 1: sx = y; sy = h - 1 - x; break;          // 90r
          case 2: sx = w - 1 - x; sy = h - 1 - y; break;  // 180
          case 3: sx = w - 1 - y; sy = x; break;          // 90l
          case 4: sx = w - 1 - x; sy = y; break;          // horiz
          case 5: sx = x; sy = h - 1 - y; break;          // vert
          case 6: sx = y; sy = x; break;                  // ul-lr
          case 7: sx = w - 1 - y; sy = h - 1 - x; break;  // ur-ll
          default: sx = x; sy = y; break;                 // identity
        }
        *to++ = from[static_cast<size_t>(sy) * w + sx];
      }
    }
    rgba = turned_.data();
  }
  bool resized;
  {
    std::lock_guard<std::mutex> hold(lock_);
    back_.assign(rgba, rgba + static_cast<size_t>(width) * height * 4);
    resized = width != back_width_ || height != back_height_;
    back_width_ = width;
    back_height_ = height;
    fresh_ = true;
  }
  registrar_->MarkTextureFrameAvailable(texture_id_);
  if (resized) Post(kSize, generation_);
  if (camera_ == nullptr) return;
  // Letterboxed into the camera's size, top row first, BGR.
  const double scale = (std::min)(static_cast<double>(camera_width_) / width,
                                  static_cast<double>(camera_height_) / height);
  const int shown_width = (std::max)(1, static_cast<int>(width * scale));
  const int shown_height = (std::max)(1, static_cast<int>(height * scale));
  const int left = (camera_width_ - shown_width) / 2;
  const int top = (camera_height_ - shown_height) / 2;
  std::fill(camera_frame_.begin(), camera_frame_.end(), uint8_t{0});
  std::vector<uint32_t> columns(shown_width);
  for (int x = 0; x < shown_width; x++) {
    columns[x] = (std::min)(width - 1, static_cast<uint32_t>(x / scale));
  }
  for (int y = 0; y < shown_height; y++) {
    const uint32_t sy = (std::min)(height - 1, static_cast<uint32_t>(y / scale));
    const uint8_t* row = rgba + static_cast<size_t>(sy) * width * 4;
    uint8_t* out = camera_frame_.data() +
                   (static_cast<size_t>(top + y) * camera_width_ + left) * 3;
    for (int x = 0; x < shown_width; x++) {
      const uint8_t* pixel = row + columns[x] * 4;
      out[0] = pixel[2];
      out[1] = pixel[1];
      out[2] = pixel[0];
      out += 3;
    }
  }
  send_frame_(camera_, camera_frame_.data());
}

void Mirror::Post(Event event, unsigned generation) {
  ::PostMessage(window_, kMessage, event, generation);
}

void Mirror::OnPosted(WPARAM event, LPARAM generation) {
  if (static_cast<unsigned>(generation) != generation_ || !thread_.joinable()) {
    return;
  }
  switch (event) {
    case kSize: {
      uint32_t width, height;
      {
        std::lock_guard<std::mutex> hold(lock_);
        width = back_width_;
        height = back_height_;
      }
      if (width == told_width_ && height == told_height_) return;
      told_width_ = width;
      told_height_ = height;
      channel_->InvokeMethod(
          "size", std::make_unique<flutter::EncodableValue>(
                      flutter::EncodableList{
                          flutter::EncodableValue(static_cast<int64_t>(width)),
                          flutter::EncodableValue(static_cast<int64_t>(height))}));
      break;
    }
    case kEnded:
      channel_->InvokeMethod("ended", nullptr);
      break;
    case kSoundError: {
      std::string error;
      {
        std::lock_guard<std::mutex> hold(lock_);
        error = sound_error_;
      }
      channel_->InvokeMethod("soundError",
                             std::make_unique<flutter::EncodableValue>(error));
      break;
    }
    case kError: {
      std::string error;
      {
        std::lock_guard<std::mutex> hold(lock_);
        error = error_;
      }
      channel_->InvokeMethod("error",
                             std::make_unique<flutter::EncodableValue>(error));
      break;
    }
  }
}

// Shapes the window to a `width` × `height` picture with `extra` pixels under
// it (the phone's buttons): the picture keeps the longer side it has now, so
// a phone turned on its side turns the window too, within the screen's room.
void Mirror::Fit(int64_t width, int64_t height, int64_t extra) {
  if (width <= 0 || height <= 0 || extra < 0) return;
  // The user placed it: leave it.
  if (::IsZoomed(window_) || ::IsIconic(window_)) return;
  RECT outer, client;
  ::GetWindowRect(window_, &outer);
  ::GetClientRect(window_, &client);
  const double dpi = ::GetDpiForWindow(window_) / 96.0;
  const double bar = extra * dpi;
  const int chrome_width =
      (outer.right - outer.left) - (client.right - client.left);
  const int chrome_height =
      (outer.bottom - outer.top) - (client.bottom - client.top);
  double longer = (std::max)(static_cast<double>(client.right),
                             client.bottom - bar);
  double scale = longer / (std::max)(width, height);
  MONITORINFO monitor = {sizeof(monitor)};
  ::GetMonitorInfo(::MonitorFromWindow(window_, MONITOR_DEFAULTTONEAREST),
                   &monitor);
  const RECT& room = monitor.rcWork;
  const double most_width = (room.right - room.left) * 0.9 - chrome_width;
  const double most_height =
      (room.bottom - room.top) * 0.9 - chrome_height - bar;
  scale = (std::min)(scale, (std::min)(most_width / width,
                                       most_height / height));
  if (scale <= 0) return;
  const int new_width = static_cast<int>(width * scale) + chrome_width;
  const int new_height = static_cast<int>(height * scale + bar) + chrome_height;
  // Kept on the screen.
  const int x = (std::max)(room.left, (std::min)(outer.left,
                                                 room.right - new_width));
  const int y = (std::max)(room.top, (std::min)(outer.top,
                                                room.bottom - new_height));
  ::SetWindowPos(window_, nullptr, x, y, new_width, new_height,
                 SWP_NOZORDER | SWP_NOACTIVATE);
}
