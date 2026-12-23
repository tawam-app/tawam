import AVFoundation
import UIKit

/// Readings and command mapping that don't need the camera or the speaker.
enum PhoneControlsLogic {
  /// UIDevice.batteryLevel is 0…1, or negative when unknown.
  static func batteryPercent(_ level: Float) -> UInt32? {
    guard level >= 0 else { return nil }
    return UInt32(min(100, max(0, Int((level * 100).rounded()))))
  }

  static func isCharging(_ state: UIDevice.BatteryState) -> Bool {
    state == .charging || state == .full
  }

  /// UIScreen.brightness is 0…1.
  static func brightnessPercent(_ value: CGFloat) -> Int32 {
    Int32(min(100, max(0, Int((value * 100).rounded()))))
  }

  static func brightnessValue(_ percent: Int32) -> CGFloat {
    CGFloat(min(100, max(0, percent))) / 100
  }

  /// A `tel:` URL the core already accepted, as iOS should open it.
  static func diallerURL(_ checked: String) -> URL? {
    guard checked.lowercased().hasPrefix("tel:") else { return nil }
    return URL(string: checked)
  }
}

/// The phone's battery and controls, while the app is running. Commands
/// come from the core's queue; UIKit work stays on the main thread.
final class PhoneControls: NSObject {
  static let shared = PhoneControls()

  private static let ringFor: TimeInterval = 60

  // Kinds from the C ABI, matching Android.
  private static let kindRing: Int32 = 0
  private static let kindTorch: Int32 = 3
  private static let kindBrightness: Int32 = 4

  private var started = false
  private var ringing = false
  private var player: AVAudioPlayer?
  private var sessionBefore: (AVAudioSession.Category, AVAudioSession.Mode, AVAudioSession.CategoryOptions)?
  private var stopWork: DispatchWorkItem?
  private var stopWindow: UIWindow?
  private var torchWatch: NSKeyValueObservation?

  func start() {
    dispatchPrecondition(condition: .onQueue(.main))
    guard !started else {
      report()
      return
    }
    started = true
    UIDevice.current.isBatteryMonitoringEnabled = true
    let center = NotificationCenter.default
    center.addObserver(
      self, selector: #selector(batteryOrScreenChanged),
      name: UIDevice.batteryLevelDidChangeNotification, object: nil)
    center.addObserver(
      self, selector: #selector(batteryOrScreenChanged),
      name: UIDevice.batteryStateDidChangeNotification, object: nil)
    center.addObserver(
      self, selector: #selector(batteryOrScreenChanged),
      name: UIScreen.brightnessDidChangeNotification, object: nil)
    center.addObserver(
      self, selector: #selector(appLeft),
      name: UIApplication.didEnterBackgroundNotification, object: nil)
    center.addObserver(
      self, selector: #selector(batteryOrScreenChanged),
      name: UIApplication.didBecomeActiveNotification, object: nil)
    center.addObserver(
      self, selector: #selector(soundInterrupted),
      name: AVAudioSession.interruptionNotification, object: nil)
    // iOS turns the flashlight off by itself, and Control Center can too.
    torchWatch = torchDevice()?.observe(\.isTorchActive) { [weak self] _, _ in
      DispatchQueue.main.async { self?.report() }
    }
    let ctx = Unmanaged.passUnretained(self).toOpaque()
    tawam_ios_set_command_callback(ctx, tawamOnCommands)
    report()
    reportBattery()
  }

  func report() {
    dispatchPrecondition(condition: .onQueue(.main))
    let torch = torchDevice()
    tawam_ios_phone_controls_changed(
      torch != nil,
      torch?.isTorchActive ?? false,
      PhoneControlsLogic.brightnessPercent(UIScreen.main.brightness),
      ringing)
  }

  /// Drain what the core queued. Called from the wake callback, off the
  /// main thread, then hopped here.
  func drain() {
    dispatchPrecondition(condition: .onQueue(.main))
    var kind: Int32 = 0
    var value: Int32 = 0
    while tawam_ios_take_control(&kind, &value) {
      apply(kind: kind, value: value)
    }
    while let raw = tawam_ios_take_tel() {
      let url = String(cString: raw)
      tawam_ios_free_string(raw)
      openDialler(url)
    }
    report()
  }

  private func apply(kind: Int32, value: Int32) {
    switch kind {
    case Self.kindRing:
      if value != 0 { startRing() } else { stopRing() }
    case Self.kindTorch:
      setTorch(value != 0)
    case Self.kindBrightness:
      UIScreen.main.brightness = PhoneControlsLogic.brightnessValue(value)
    default:
      // Ringer and media volume: iPhone has none. Don't fake them.
      break
    }
  }

  private func reportBattery() {
    guard let percent = PhoneControlsLogic.batteryPercent(UIDevice.current.batteryLevel)
    else { return }
    tawam_ios_battery_changed(
      percent, PhoneControlsLogic.isCharging(UIDevice.current.batteryState))
  }

  @objc private func batteryOrScreenChanged() {
    reportBattery()
    report()
  }

  /// iOS suspends the app and its sound soon after this, so stop now and
  /// say so while the desktop can still hear it.
  @objc private func appLeft() {
    stopRing()
  }

  /// A call or an alarm took the speaker.
  @objc private func soundInterrupted(_ note: Notification) {
    let type = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
    guard type == AVAudioSession.InterruptionType.began.rawValue else { return }
    DispatchQueue.main.async { self.stopRing() }
  }

  private func torchDevice() -> AVCaptureDevice? {
    AVCaptureDevice.default(for: .video).flatMap { $0.hasTorch ? $0 : nil }
  }

  private func setTorch(_ on: Bool) {
    guard let device = torchDevice() else { return }
    if on, AVCaptureDevice.authorizationStatus(for: .video) != .authorized {
      AVCaptureDevice.requestAccess(for: .video) { granted in
        DispatchQueue.main.async {
          if granted { self.setTorch(true) }
        }
      }
      return
    }
    guard (try? device.lockForConfiguration()) != nil else { return }
    defer { device.unlockForConfiguration() }
    if on {
      try? device.setTorchModeOn(level: 1)
    } else {
      device.torchMode = .off
    }
  }

  /// Rings with a sound made for this, until Stop or a minute is up.
  /// Playback, which the silent switch doesn't mute, is set only while
  /// ringing, then put back. The screen stays on: locking it ends the ring.
  private func startRing() {
    if ringing { return }
    guard let url = Bundle.main.url(forResource: "find_phone", withExtension: "wav")
    else { return }
    let session = AVAudioSession.sharedInstance()
    sessionBefore = (session.category, session.mode, session.categoryOptions)
    do {
      try session.setCategory(.playback, mode: .default, options: [])
      try session.setActive(true)
      let ready = try AVAudioPlayer(contentsOf: url)
      ready.numberOfLoops = -1
      ready.prepareToPlay()
      guard ready.play() else {
        restoreSession()
        return
      }
      player = ready
    } catch {
      restoreSession()
      return
    }
    ringing = true
    UIApplication.shared.isIdleTimerDisabled = true
    showStopButton()
    let work = DispatchWorkItem { [weak self] in self?.stopRing() }
    stopWork = work
    DispatchQueue.main.asyncAfter(deadline: .now() + Self.ringFor, execute: work)
    report()
  }

  func stopRing() {
    dispatchPrecondition(condition: .onQueue(.main))
    stopWork?.cancel()
    stopWork = nil
    guard ringing || player != nil else {
      hideStopButton()
      return
    }
    player?.stop()
    player = nil
    ringing = false
    UIApplication.shared.isIdleTimerDisabled = false
    restoreSession()
    hideStopButton()
    report()
  }

  private func restoreSession() {
    let session = AVAudioSession.sharedInstance()
    try? session.setActive(false, options: .notifyOthersOnDeactivation)
    if let before = sessionBefore {
      try? session.setCategory(before.0, mode: before.1, options: before.2)
    }
    sessionBefore = nil
  }

  private func showStopButton() {
    guard stopWindow == nil else { return }
    let scene = UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .first { $0.activationState == .foregroundActive }
      ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
    guard let scene else { return }
    let window = StopWindow(windowScene: scene)
    window.windowLevel = .alert + 1
    let root = UIViewController()
    root.view.backgroundColor = .clear
    let button = UIButton(type: .system)
    button.setTitle("Stop ringing", for: .normal)
    button.titleLabel?.font = .preferredFont(forTextStyle: .headline)
    button.backgroundColor = UIColor.systemBackground.withAlphaComponent(0.92)
    button.layer.cornerRadius = 12
    button.contentEdgeInsets = UIEdgeInsets(top: 12, left: 20, bottom: 12, right: 20)
    button.addTarget(self, action: #selector(stopFromButton), for: .touchUpInside)
    button.translatesAutoresizingMaskIntoConstraints = false
    root.view.addSubview(button)
    NSLayoutConstraint.activate([
      button.centerXAnchor.constraint(equalTo: root.view.centerXAnchor),
      button.bottomAnchor.constraint(
        equalTo: root.view.safeAreaLayoutGuide.bottomAnchor, constant: -24),
    ])
    window.rootViewController = root
    window.isHidden = false
    stopWindow = window
  }

  private func hideStopButton() {
    stopWindow?.isHidden = true
    stopWindow = nil
  }

  @objc private func stopFromButton() {
    stopRing()
  }

  /// Opens the dialler. iOS asks the user; the core already checked the link.
  private func openDialler(_ url: String) {
    guard tawam_ios_tel_link_ok(url), let parsed = PhoneControlsLogic.diallerURL(url)
    else { return }
    UIApplication.shared.open(parsed)
  }
}

/// Floats over the app and takes only the touches on its button.
private final class StopWindow: UIWindow {
  override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
    let hit = super.hitTest(point, with: event)
    return hit is UIButton ? hit : nil
  }
}

/// Wake from the core: drain commands on the main thread.
func tawamOnCommands(ctx: UnsafeMutableRawPointer?) {
  DispatchQueue.main.async {
    PhoneControls.shared.drain()
  }
}
