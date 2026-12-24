import AVFoundation
import CoreMotion
import UIKit

/// Sizes, angles and rates for the camera, as Android works them out
/// (PhoneCamera.kt), without the camera.
enum CameraLogic {
  static let fps: Int32 = 30
  /// About 2.8 Mb/s at 1280×720, 30 fps.
  static let bitsPerPixel = 0.1
  /// An iPhone's cameras send landscape: how far to turn the picture
  /// clockwise with the phone held upright, as Android's SENSOR_ORIENTATION
  /// says it. The front one too, unmirrored: the usual "left mirrored" for it
  /// is this quarter turn, then a mirror.
  static let sensorBack = 90
  static let sensorFront = 90

  /// The largest size that fits in `maxSize` on the longer side, 16:9 if
  /// there's one, else the smallest there is.
  static func pickSize(_ sizes: [(Int, Int)], maxSize: Int) -> (Int, Int)? {
    let fits = sizes.filter { max($0.0, $0.1) <= maxSize }
    let wide = fits.filter { $0.0 * 9 == $0.1 * 16 || $0.1 * 9 == $0.0 * 16 }
    return (wide.isEmpty ? fits : wide).max { $0.0 * $0.1 < $1.0 * $1.1 }
      ?? sizes.min { $0.0 * $0.1 < $1.0 * $1.1 }
  }

  /// How far the phone is turned clockwise from upright (0–359), from the
  /// accelerometer's x and y (in g; upright is y = -1). Nil when it lies
  /// nearly flat.
  static func deviceDegrees(x: Double, y: Double) -> Int? {
    guard x * x + y * y >= 0.25 else { return nil }
    let degrees = Int((atan2(x, -y) * 180 / .pi).rounded())
    return (degrees + 360) % 360
  }

  /// The quarter turn the phone is now at, if it moved to another one, with
  /// some slack so it doesn't flicker between two.
  static func turned(from current: Int, to degrees: Int) -> Int? {
    let snapped = (degrees + 45) / 90 % 4 * 90
    let off = abs((degrees - current + 540) % 360 - 180)
    return snapped == current || off < 60 ? nil : snapped
  }

  /// Degrees to turn the picture clockwise so it's upright, as for a JPEG's
  /// orientation: the sensor's angle, plus (back) or less (front) the phone's
  /// own turn.
  static func rotation(sensor: Int, front: Bool, device: Int) -> Int {
    front ? (sensor - device + 360) % 360 : (sensor + device) % 360
  }
}

/// Keeps the screen on while something needs it: ringing, the camera.
enum KeepAwake {
  private static var reasons = Set<String>()

  static func set(_ reason: String, _ on: Bool) {
    dispatchPrecondition(condition: .onQueue(.main))
    if on { reasons.insert(reason) } else { reasons.remove(reason) }
    UIApplication.shared.isIdleTimerDisabled = !reasons.isEmpty
  }
}

/// The phone as the desktop's webcam (docs/webcam.md). The desktop asks; the
/// app asks its user each time, while it's on the screen; then the camera
/// goes through a hardware H.264 encoder to the core, as on Android. iOS
/// lets an iPhone app use the camera only while it's on the screen, so the
/// camera stops when Tawam leaves it, and the desktop is told why. While
/// it runs, the screen stays on and shows that the camera is on, with Stop.
/// State is on the main thread.
final class PhoneCamera {
  static let shared = PhoneCamera()

  // Stop reasons, as the C ABI takes them.
  static let stopUser: Int32 = 1
  static let stopDenied: Int32 = 2
  static let stopFailed: Int32 = 4
  static let stopBackground: Int32 = 5

  private var desktop = ""
  private var maxSize = 1280
  private var facing = CameraFacing.any
  /// The user is being asked (or iOS asks for the camera).
  private var asking = false
  private var running = false
  private var alert: AlertWindow?
  private var source: CameraSource?
  private let slot = EncoderSlot()
  private var opened: CameraOpened?
  /// Bumped for each camera opened, so an old one's news is ignored.
  private var generation = 0
  private let motion = CMMotionManager()
  private var deviceDegrees = 0
  private var screen: CameraScreen?
  private var watching = false

  #if DEBUG
    /// Tests answer for the user, and send a drawn picture: the simulator
    /// has no camera.
    var debugAnswer: Bool?
    var debugPattern = false
    private(set) var debugAsks = 0
    private(set) var debugLastStop: Int32 = 0
  #endif

  /// Drains the core's camera commands. Main thread.
  func drain() {
    dispatchPrecondition(condition: .onQueue(.main))
    watchApp()
    var kind: Int32 = 0
    var name: UnsafeMutablePointer<CChar>?
    var desktopID: UnsafeMutablePointer<CChar>?
    var size: UInt32 = 0
    var wanted: Int32 = 0
    while tawam_ios_take_camera(&kind, &name, &desktopID, &size, &wanted) {
      if let desktopID { tawam_ios_free_string(desktopID) }
      desktopID = nil
      let desktop = name.map { String(cString: $0) } ?? ""
      if let name { tawam_ios_free_string(name) }
      name = nil
      switch kind {
      case 0: ask(desktop: desktop, maxSize: Int(size), facing: wanted)
      case 1: stop(reason: nil)
      case 2: switchTo(wanted)
      default: break
      }
    }
  }

  private func watchApp() {
    guard !watching else { return }
    watching = true
    NotificationCenter.default.addObserver(
      forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main
    ) { [weak self] _ in self?.appLeft() }
  }

  private func ask(desktop: String, maxSize: Int, facing: Int32) {
    self.desktop = desktop.isEmpty ? "your desktop" : desktop
    self.maxSize = maxSize
    self.facing = facing
    if running {
      // Already sending: the new session takes over.
      open()
      return
    }
    if asking { return }
    guard UIApplication.shared.applicationState != .background else {
      report(Self.stopBackground)
      return
    }
    asking = true
    #if DEBUG
      debugAsks += 1
      if let answer = debugAnswer {
        if answer { allowed() } else { declined() }
        return
      }
    #endif
    let alert = UIAlertController(
      title: "Use this phone’s camera on \(self.desktop)?",
      message: "As a webcam for its video calls. Keep Tawam open while it’s on.",
      preferredStyle: .alert)
    alert.addAction(UIAlertAction(title: "Not now", style: .cancel) { [weak self] _ in
      self?.alert?.close()
      self?.alert = nil
      self?.declined()
    })
    alert.addAction(UIAlertAction(title: "Start camera", style: .default) { [weak self] _ in
      self?.alert?.close()
      self?.alert = nil
      self?.allowed()
    })
    alert.preferredAction = alert.actions.last
    self.alert = AlertWindow(alert)
    if self.alert == nil {
      asking = false
      report(Self.stopFailed)
    }
  }

  /// The user said yes: iOS asks for the camera the first time.
  private func allowed() {
    #if DEBUG
      // A drawn picture needs no camera.
      if debugPattern {
        begin()
        return
      }
    #endif
    switch AVCaptureDevice.authorizationStatus(for: .video) {
    case .authorized:
      begin()
    case .notDetermined:
      AVCaptureDevice.requestAccess(for: .video) { granted in
        DispatchQueue.main.async {
          if granted { self.begin() } else { self.declined() }
        }
      }
    default:
      declined()
      showBlocked()
    }
  }

  private func declined() {
    guard asking else { return }
    asking = false
    report(Self.stopDenied)
  }

  private func begin() {
    // Stopped, or left the screen, while iOS asked.
    guard asking else { return }
    asking = false
    guard UIApplication.shared.applicationState != .background else {
      report(Self.stopBackground)
      return
    }
    running = true
    KeepAwake.set("camera", true)
    watchOrientation()
    screen = CameraScreen(desktop: desktop) { [weak self] in
      self?.stop(reason: Self.stopUser)
    }
    open()
  }

  /// Opens camera `facing` (switching from one that's open) and starts
  /// sending it.
  private func open() {
    slot.set(nil)?.invalidate()
    opened = nil
    generation += 1
    let mine = generation
    let source = self.source ?? makeSource()
    self.source = source
    source.onEnd = { [weak self] end in
      DispatchQueue.main.async {
        guard let self, mine == self.generation else { return }
        self.stop(reason: end == .background ? Self.stopBackground : Self.stopFailed)
      }
    }
    let slot = self.slot
    source.start(
      facing: facing, maxSize: maxSize,
      onFrame: { pixels, pts in slot.encoder?.encode(pixels, pts: pts) },
      done: { [weak self] opened in
        DispatchQueue.main.async { self?.opened(opened, generation: mine) }
      })
  }

  private func makeSource() -> CameraSource {
    #if DEBUG
      if debugPattern { return PatternCameraSource() }
    #endif
    return CaptureCameraSource()
  }

  private func opened(_ camera: CameraOpened?, generation mine: Int) {
    guard running, mine == generation else { return }
    guard let camera else {
      stop(reason: Self.stopFailed)
      return
    }
    let ended = { [weak self] in
      DispatchQueue.main.async {
        guard let self else { return }
        // Over because a new session took its place? That one goes on.
        self.drain()
        guard mine == self.generation else { return }
        self.stop(reason: nil)
      }
    }
    let encoder: H264Encoder
    do {
      encoder = try H264Encoder(
        width: Int32(camera.width), height: Int32(camera.height), fps: CameraLogic.fps,
        bitsPerPixel: CameraLogic.bitsPerPixel, send: Self.send, ended: ended)
    } catch {
      stop(reason: Self.stopFailed)
      return
    }
    guard tawam_ios_camera_started(UInt32(camera.width), UInt32(camera.height)) else {
      // The session ended meanwhile.
      encoder.invalidate()
      stop(reason: nil)
      return
    }
    opened = camera
    facing = camera.facing
    slot.set(encoder)
    sendInfo()
    screen?.show(session: source?.captureSession)
  }

  private static func send(_ unit: EncodedUnit) -> Int32 {
    unit.data.withUnsafeBytes { raw in
      tawam_ios_camera_frame(
        raw.bindMemory(to: UInt8.self).baseAddress, raw.count, unit.ptsUs, unit.keyframe,
        unit.config, unit.width, unit.height)
    }
  }

  private func switchTo(_ wanted: Int32) {
    guard running, wanted != facing else { return }
    facing = wanted
    open()
  }

  /// Stops asking or sending. `reason` tells the core it stopped here; nil
  /// when the core asked for it.
  func stop(reason: Int32?) {
    dispatchPrecondition(condition: .onQueue(.main))
    if asking {
      asking = false
      // At once: another question may be about to go up.
      alert?.close()
      alert = nil
      if let reason { report(reason) }
      return
    }
    guard running else { return }
    running = false
    generation += 1
    slot.set(nil)?.invalidate()
    source?.stop()
    source = nil
    opened = nil
    motion.stopAccelerometerUpdates()
    KeepAwake.set("camera", false)
    screen?.close()
    screen = nil
    if let reason { report(reason) }
  }

  private func report(_ reason: Int32) {
    #if DEBUG
      debugLastStop = reason
    #endif
    tawam_ios_camera_stopped(reason)
  }

  /// iOS takes the camera away now, and suspends the app soon after: stop,
  /// and give the core a moment to tell the desktop.
  private func appLeft() {
    guard asking || running else { return }
    let task = BackgroundTask()
    stop(reason: Self.stopBackground)
    DispatchQueue.main.asyncAfter(deadline: .now() + 2) { task.end() }
  }

  /// Follows how the phone is held with the accelerometer, so it works with
  /// the rotation lock on, and tells the desktop when the turn changes.
  private func watchOrientation() {
    guard motion.isAccelerometerAvailable else { return }
    motion.accelerometerUpdateInterval = 0.2
    motion.startAccelerometerUpdates(to: .main) { [weak self] data, _ in
      guard let self, let data,
        let degrees = CameraLogic.deviceDegrees(x: data.acceleration.x, y: data.acceleration.y),
        let turned = CameraLogic.turned(from: self.deviceDegrees, to: degrees)
      else { return }
      self.deviceDegrees = turned
      self.sendInfo()
    }
  }

  private func sendInfo() {
    guard let camera = opened else { return }
    let rotation = CameraLogic.rotation(
      sensor: camera.sensorDegrees, front: camera.facing == CameraFacing.front,
      device: deviceDegrees)
    tawam_ios_camera_info(camera.facing, camera.canSwitch, UInt32(rotation))
  }

  private func showBlocked() {
    let alert = UIAlertController(
      title: "Tawam can’t use the camera",
      message: "Allow it in Settings, under Tawam.", preferredStyle: .alert)
    alert.addAction(UIAlertAction(title: "Not now", style: .cancel))
    alert.addAction(UIAlertAction(title: "Settings", style: .default) { _ in
      if let url = URL(string: UIApplication.openSettingsURLString) {
        UIApplication.shared.open(url)
      }
    })
    Self.topViewController()?.present(alert, animated: true)
  }

  static func topViewController() -> UIViewController? {
    UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .flatMap(\.windows)
      .first { $0.isKeyWindow }?
      .rootViewController?.topmost
  }

  #if DEBUG
    func debugState() -> [String: Any] {
      [
        "asks": debugAsks,
        "asking": asking,
        "running": running,
        "facing": Int(opened?.facing ?? 0),
        "frames": slot.encoder?.sent ?? 0,
        "lastStop": Int(debugLastStop),
        "inFront": UIApplication.shared.applicationState != .background,
      ]
    }
  #endif
}

/// A question in a window of its own: it shows above the camera's and the
/// broadcast picker's screens, which may belong to another desktop, and taking
/// it down leaves any other question up. Each action must `close` it.
final class AlertWindow {
  private let window: UIWindow

  init?(_ alert: UIAlertController) {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    guard let scene = scenes.first(where: { $0.activationState == .foregroundActive })
      ?? scenes.first
    else { return nil }
    window = UIWindow(windowScene: scene)
    window.windowLevel = .alert + 2
    window.rootViewController = UIViewController()
    window.isHidden = false
    window.rootViewController?.present(alert, animated: true)
  }

  func close() {
    // At once: another question may be about to go up.
    window.rootViewController?.dismiss(animated: false)
    window.isHidden = true
  }
}

/// A little more time after leaving the screen. Main thread.
final class BackgroundTask {
  private var id = UIBackgroundTaskIdentifier.invalid

  init() {
    id = UIApplication.shared.beginBackgroundTask { [weak self] in self?.end() }
  }

  func end() {
    guard id != .invalid else { return }
    UIApplication.shared.endBackgroundTask(id)
    id = .invalid
  }
}

/// The encoder frames go to; frames come on the camera's queue, changes on
/// the main thread.
private final class EncoderSlot {
  private let lock = NSLock()
  private var current: H264Encoder?

  var encoder: H264Encoder? {
    lock.lock()
    defer { lock.unlock() }
    return current
  }

  /// Puts `encoder` in; returns the one it replaced.
  @discardableResult
  func set(_ encoder: H264Encoder?) -> H264Encoder? {
    lock.lock()
    defer { lock.unlock() }
    let old = current
    current = encoder
    return old
  }
}

/// Over the whole app while the camera is on: what it shows, that it goes
/// to the desktop, and Stop camera.
private final class CameraScreen {
  private let window: UIWindow?
  private let preview = AVCaptureVideoPreviewLayer()
  private let stopped: () -> Void

  init(desktop: String, stopped: @escaping () -> Void) {
    self.stopped = stopped
    let scene =
      UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .first { $0.activationState == .foregroundActive }
      ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
    guard let scene else {
      window = nil
      return
    }
    let window = UIWindow(windowScene: scene)
    window.windowLevel = .alert + 1
    window.rootViewController = CameraScreenController(
      desktop: desktop, preview: preview, stop: stopped)
    window.isHidden = false
    self.window = window
  }

  func show(session: AVCaptureSession?) {
    preview.session = session
    window?.rootViewController?.view.setNeedsLayout()
  }

  func close() {
    preview.session = nil
    window?.isHidden = true
  }
}

private final class CameraScreenController: UIViewController {
  private let desktop: String
  private let preview: AVCaptureVideoPreviewLayer
  private let stop: () -> Void

  init(desktop: String, preview: AVCaptureVideoPreviewLayer, stop: @escaping () -> Void) {
    self.desktop = desktop
    self.preview = preview
    self.stop = stop
    super.init(nibName: nil, bundle: nil)
  }

  required init?(coder: NSCoder) { nil }

  override func viewDidLoad() {
    super.viewDidLoad()
    view.backgroundColor = .black
    preview.videoGravity = .resizeAspect
    view.layer.addSublayer(preview)

    let title = UILabel()
    title.text = "Camera on for \(desktop)"
    title.font = .preferredFont(forTextStyle: .title2)
    title.adjustsFontForContentSizeCategory = true
    title.textColor = .white
    title.numberOfLines = 0
    title.textAlignment = .center
    let hint = UILabel()
    hint.text = "Keep Tawam open: the camera stops if you leave it."
    hint.font = .preferredFont(forTextStyle: .subheadline)
    hint.adjustsFontForContentSizeCategory = true
    hint.textColor = UIColor.white.withAlphaComponent(0.8)
    hint.numberOfLines = 0
    hint.textAlignment = .center
    var style = UIButton.Configuration.filled()
    style.title = "Stop camera"
    style.baseBackgroundColor = .systemRed
    style.baseForegroundColor = .white
    style.cornerStyle = .large
    style.buttonSize = .large
    let button = UIButton(configuration: style)
    button.addTarget(self, action: #selector(stopTapped), for: .touchUpInside)

    let top = UIStackView(arrangedSubviews: [title, hint])
    top.axis = .vertical
    top.spacing = 6
    for view in [top, button] {
      view.translatesAutoresizingMaskIntoConstraints = false
      self.view.addSubview(view)
    }
    let safe = view.safeAreaLayoutGuide
    NSLayoutConstraint.activate([
      top.topAnchor.constraint(equalTo: safe.topAnchor, constant: 16),
      top.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 20),
      top.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -20),
      button.centerXAnchor.constraint(equalTo: safe.centerXAnchor),
      button.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -24),
    ])
  }

  override func viewDidLayoutSubviews() {
    super.viewDidLayoutSubviews()
    preview.frame = view.bounds
    // The same four values, by the same names.
    if let way = view.window?.windowScene?.interfaceOrientation,
      let orientation = AVCaptureVideoOrientation(rawValue: way.rawValue),
      let connection = preview.connection, connection.isVideoOrientationSupported
    {
      connection.videoOrientation = orientation
    }
  }

  @objc private func stopTapped() {
    stop()
  }
}
