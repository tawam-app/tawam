import Accelerate
import Cocoa
import FlutterMacOS

/// The newest picture, for Flutter to show. The decoder's thread replaces
/// it; Flutter's raster thread takes it. Pictures Flutter didn't get to are
/// dropped, so a late one never waits.
final class MirrorTexture: NSObject, FlutterTexture {
  private let lock = NSLock()
  private var picture: CVPixelBuffer?

  func copyPixelBuffer() -> Unmanaged<CVPixelBuffer>? {
    lock.lock()
    defer { lock.unlock() }
    return picture.map { Unmanaged.passRetained($0) }
  }

  func show(_ picture: CVPixelBuffer) {
    lock.lock()
    self.picture = picture
    lock.unlock()
  }

  var newest: CVPixelBuffer? {
    lock.lock()
    defer { lock.unlock() }
    return picture
  }
}

/// One stream of video into a texture: the pipe's reader, which also
/// decodes, and the picture's turn (the camera window's).
final class VideoSession {
  let texture = MirrorTexture()
  private var reader: PipeReader?
  private let lock = NSLock()
  private var direction = Direction.identity

  /// `frame` is told when a picture is ready (to tell Flutter), `size` when
  /// its size changed, `ended` when the stream did (nil: closed by tawamd),
  /// all on the reader's thread.
  init(
    fd: Int32, frame: @escaping () -> Void, size: @escaping (Int, Int) -> Void,
    ended: @escaping (String?) -> Void
  ) throws {
    var splitter = AnnexBSplitter()
    let turner = Turner()
    var told = (0, 0)
    let decoder = VideoDecoder { [weak self, texture] picture in
      guard let self else { return }
      guard let shown = turner.turn(picture, self.turn) else { return }
      texture.show(shown)
      frame()
      let now = (CVPixelBufferGetWidth(shown), CVPixelBufferGetHeight(shown))
      if now != told {
        told = now
        size(now.0, now.1)
      }
    }
    reader = try PipeReader(
      fd: fd, name: "tawam-video",
      received: { bytes in
        do {
          for units in try splitter.push(bytes) {
            try decoder.decode(units)
          }
          return nil
        } catch AnnexBSplitter.Failure.tooBig {
          return "the video stream is broken"
        } catch {
          return "\(error)"
        }
      },
      ended: { why in
        decoder.close()
        ended(why)
      })
  }

  var turn: Direction {
    get {
      lock.lock()
      defer { lock.unlock() }
      return direction
    }
    set {
      lock.lock()
      direction = newValue
      lock.unlock()
    }
  }

  func stop() {
    reader?.stop()
    reader = nil
  }
}

/// The phone's sound: its pipe's reader, which plays what comes.
final class SoundSession {
  private var reader: PipeReader?
  private let lock = NSLock()
  private var player: SoundPlayer?
  private var muted: Bool

  /// `failed` is told why, on the reader's thread, when it can't play.
  init(fd: Int32, muted: Bool, failed: @escaping (String) -> Void) throws {
    self.muted = muted
    var splitter = AdtsSplitter()
    reader = try PipeReader(
      fd: fd, name: "tawam-sound",
      received: { [weak self] bytes in
        guard let self else { return nil }
        for (config, frame) in splitter.push(bytes) {
          if let why = self.play(config, frame) { return why }
        }
        return nil
      },
      ended: { why in
        if let why { failed(why) }
      })
  }

  private func play(_ config: AdtsConfig, _ frame: [UInt8]) -> String? {
    lock.lock()
    defer { lock.unlock() }
    do {
      if player?.config != config {
        player?.close()
        player = try SoundPlayer(config: config, muted: muted)
      }
    } catch {
      player = nil
      return "\(error)"
    }
    return player?.play(frame) == false ? "the sound output failed" : nil
  }

  func setMuted(_ muted: Bool) {
    lock.lock()
    self.muted = muted
    player?.setMuted(muted)
    lock.unlock()
  }

  func stop() {
    reader?.stop()
    reader = nil
    lock.lock()
    player?.close()
    player = nil
    lock.unlock()
  }
}

/// Channel `tawam/mirror`, the same as Linux's and Windows' runners
/// (linux/runner/mirror.cc): the mirror and camera windows hand it the pipe
/// tawamd gave them, and it shows the video in a texture and plays the
/// sound. There's no virtual camera for other apps on a Mac yet, so the
/// camera window's picture only shows here. Main thread only.
final class MirrorChannel {
  private let channel: FlutterMethodChannel
  private let textures: FlutterTextureRegistry
  private weak var view: NSView?
  private var video: VideoSession?
  private var textureId: Int64?
  private var sound: SoundSession?
  private var muted = false
  private var direction = Direction.identity
  /// Bumped per session, so a late word from an old one is ignored.
  private var generation = 0
  private var told = (0, 0)
  /// A frame was announced to Flutter and not yet passed on.
  private let pendingLock = NSLock()
  private var pending = false

  init(registrar: FlutterPluginRegistrar) {
    channel = FlutterMethodChannel(
      name: "tawam/mirror", binaryMessenger: registrar.messenger)
    textures = registrar.textures
    view = registrar.view
    channel.setMethodCallHandler { [weak self] call, result in
      self?.handle(call, result)
    }
  }

  private func handle(_ call: FlutterMethodCall, _ result: FlutterResult) {
    switch call.method {
    case "start":
      // The mirror window sends the pipe; the camera window {fd, ...}.
      let fd = (call.arguments as? Int) ?? ((call.arguments as? [String: Any])?["fd"] as? Int)
      guard let fd, fd >= 0, fd <= Int(Int32.max) else {
        return result(FlutterError(code: "arguments", message: "bad arguments", details: nil))
      }
      start(Int32(fd), result)
    case "startSound":
      guard let fd = call.arguments as? Int, fd >= 0, fd <= Int(Int32.max) else {
        return result(FlutterError(code: "arguments", message: "bad arguments", details: nil))
      }
      startSound(Int32(fd), result)
    case "soundMuted":
      if let muted = call.arguments as? Bool {
        self.muted = muted
        sound?.setMuted(muted)
      }
      result(nil)
    case "direction":
      if let name = call.arguments as? String, let direction = Direction(rawValue: name) {
        self.direction = direction
        video?.turn = direction
      }
      result(nil)
    case "cameraDevice":
      // No virtual camera on a Mac yet: it needs a signed system extension.
      result(nil)
    case "fit":
      if let fit = call.arguments as? [Int], fit.count == 3 {
        self.fit(width: fit[0], height: fit[1], extra: fit[2])
      }
      result(nil)
    case "screenshot":
      result(screenshot())
    case "stop":
      stop()
      result(nil)
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private func start(_ fd: Int32, _ result: FlutterResult) {
    stop()
    generation += 1
    let generation = self.generation
    let session: VideoSession
    do {
      session = try VideoSession(
        fd: fd,
        frame: { [weak self] in self?.frameReady(generation) },
        size: { [weak self] width, height in
          DispatchQueue.main.async { self?.sized(generation, width, height) }
        },
        ended: { [weak self] why in
          DispatchQueue.main.async { self?.ended(generation, why) }
        })
    } catch {
      return result(
        FlutterError(code: "decoder", message: "\(error)", details: nil))
    }
    session.turn = direction
    let id = textures.register(session.texture)
    video = session
    textureId = id
    result(id)
  }

  private func startSound(_ fd: Int32, _ result: FlutterResult) {
    sound?.stop()
    sound = nil
    let generation = self.generation
    do {
      sound = try SoundSession(fd: fd, muted: muted) { [weak self] why in
        DispatchQueue.main.async {
          guard let self, generation == self.generation else { return }
          NSLog("mirror sound: %@", why)
          self.channel.invokeMethod("soundError", arguments: why)
          // tawamd stops writing when the pipe closes.
          self.sound?.stop()
          self.sound = nil
        }
      }
      result(nil)
    } catch {
      result(FlutterError(code: "sound", message: "\(error)", details: nil))
    }
  }

  private func stop() {
    sound?.stop()
    sound = nil
    if let video {
      generation += 1
      video.stop()
      self.video = nil
    }
    if let textureId {
      textures.unregisterTexture(textureId)
      self.textureId = nil
    }
    told = (0, 0)
  }

  /// A picture is ready (the decoder's thread): Flutter is told once, on
  /// the main thread, however many came meanwhile.
  private func frameReady(_ generation: Int) {
    pendingLock.lock()
    let already = pending
    pending = true
    pendingLock.unlock()
    if already { return }
    DispatchQueue.main.async { [weak self] in
      guard let self else { return }
      self.pendingLock.lock()
      self.pending = false
      self.pendingLock.unlock()
      if generation == self.generation, let id = self.textureId {
        self.textures.textureFrameAvailable(id)
      }
    }
  }

  private func sized(_ generation: Int, _ width: Int, _ height: Int) {
    guard generation == self.generation, video != nil, (width, height) != told else { return }
    told = (width, height)
    channel.invokeMethod("size", arguments: [width, height])
  }

  private func ended(_ generation: Int, _ why: String?) {
    guard generation == self.generation, video != nil else { return }
    if let why {
      NSLog("mirror: %@", why)
      channel.invokeMethod("error", arguments: why)
    } else {
      channel.invokeMethod("ended", arguments: nil)
    }
  }

  /// The newest picture: [width, height, RGBA bytes], or nil before the first.
  private func screenshot() -> Any? {
    guard let picture = video?.texture.newest else { return nil }
    let width = CVPixelBufferGetWidth(picture)
    let height = CVPixelBufferGetHeight(picture)
    CVPixelBufferLockBaseAddress(picture, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(picture, .readOnly) }
    var rgba = Data(count: width * height * 4)
    let error = rgba.withUnsafeMutableBytes { out -> vImage_Error in
      var from = vImage_Buffer(
        data: CVPixelBufferGetBaseAddress(picture), height: vImagePixelCount(height),
        width: vImagePixelCount(width), rowBytes: CVPixelBufferGetBytesPerRow(picture))
      var to = vImage_Buffer(
        data: out.baseAddress, height: vImagePixelCount(height),
        width: vImagePixelCount(width), rowBytes: width * 4)
      // BGRA to RGBA.
      let order: [UInt8] = [2, 1, 0, 3]
      return vImagePermuteChannels_ARGB8888(&from, &to, order, vImage_Flags(kvImageNoFlags))
    }
    guard error == kvImageNoError else { return nil }
    return [width, height, FlutterStandardTypedData(bytes: rgba)]
  }

  /// Shapes the window to a `width` × `height` picture with `extra` points
  /// under it (the phone's buttons): the picture keeps the longer side it
  /// has now, so a phone turned on its side turns the window too, within
  /// the screen's room.
  private func fit(width: Int, height: Int, extra: Int) {
    guard width > 0, height > 0, extra >= 0, let view, let window = view.window else { return }
    // The user placed it: leave it.
    if window.isZoomed || window.styleMask.contains(.fullScreen) || window.isMiniaturized {
      return
    }
    let shown = view.bounds.size
    let bar = CGFloat(extra)
    let longer = max(shown.width, shown.height - bar)
    var scale = longer / CGFloat(max(width, height))
    let room = (window.screen ?? NSScreen.main)?.visibleFrame
      ?? NSRect(x: 0, y: 0, width: 1280, height: 800)
    let chrome = window.frame.size.height - window.contentLayoutRect.height
    let mostWidth = room.width * 0.9
    let mostHeight = room.height * 0.9 - chrome - bar
    scale = min(scale, min(mostWidth / CGFloat(width), mostHeight / CGFloat(height)))
    guard scale > 0 else { return }
    let content = NSSize(
      width: (CGFloat(width) * scale).rounded(), height: (CGFloat(height) * scale + bar).rounded())
    var frame = window.frameRect(forContentRect: NSRect(origin: .zero, size: content))
    // The top left corner stays, kept on the screen.
    frame.origin.x = min(max(window.frame.minX, room.minX), room.maxX - frame.width)
    let top = min(window.frame.maxY, room.maxY)
    frame.origin.y = max(top - frame.height, room.minY)
    window.setFrame(frame, display: true, animate: false)
  }
}
