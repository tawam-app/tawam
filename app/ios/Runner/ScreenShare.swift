import ReplayKit
import UIKit

/// The iPhone's screen on the desktop (docs/ios-macos.md, decision 9). The
/// desktop asks; the app asks its user, while it's on the screen; on yes the
/// core gets the desktop's grant for a key made for this session, and the
/// app leaves a one-use record in the Keychain and shows the system's
/// broadcast button. Tawam's broadcast extension takes the record and sends
/// the screen on its own connection, so it goes on after the user leaves
/// the app. State is on the main thread.
final class ScreenShare {
  static let shared = ScreenShare()

  // Stop reasons, as the C ABI takes them.
  static let stopUser: Int32 = 1
  static let stopDenied: Int32 = 2
  static let stopFailed: Int32 = 4
  static let stopBackground: Int32 = 5

  private enum State {
    case idle
    /// The user is being asked.
    case asking
    /// They said yes; the desktop's grant is on its way.
    case waiting
    /// The record waits for the broadcast to start.
    case picking(expiresAtMs: Int64)
    /// The extension took it.
    case sharing
  }

  private var state = State.idle
  private var desktop = ""
  private var alert: UIAlertController?
  private var picker: ScreenPicker?
  private var timer: Timer?
  private var started = false
  private let keychain = ScreenKeychain.shared

  #if DEBUG
    /// Tests answer for the user, and send a drawn screen through the
    /// extension's code: the simulator runs no broadcast.
    var debugAnswer: Bool?
    var debugPattern = false
    private(set) var debugAsks = 0
    private(set) var debugLastStop: Int32 = 0
    private(set) var debugGrants = 0
    private var debugSender: ScreenDebugSender?
  #endif

  /// At launch: a record left from before is stale. Main thread.
  func start() {
    dispatchPrecondition(condition: .onQueue(.main))
    guard !started else { return }
    started = true
    keychain.wipe()
    ScreenSignal.observe(ScreenSignal.started) { [weak self] in self?.broadcastStarted() }
    ScreenSignal.observe(ScreenSignal.ended) { [weak self] in self?.broadcastEnded() }
    NotificationCenter.default.addObserver(
      forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main
    ) { [weak self] _ in self?.appLeft() }
  }

  /// Drains the core's screen commands. Main thread.
  func drain() {
    dispatchPrecondition(condition: .onQueue(.main))
    start()
    var kind: Int32 = 0
    var text: UnsafeMutablePointer<CChar>?
    var desktopID: UnsafeMutablePointer<CChar>?
    var size: UInt32 = 0
    while tawam_ios_take_screen(&kind, &text, &desktopID, &size) {
      // One desktop's screen is all the app shows: which one doesn't matter yet.
      if let desktopID { tawam_ios_free_string(desktopID) }
      desktopID = nil
      var data: Data?
      if let text {
        data = Data(bytes: text, count: strlen(text))
        tawam_ios_free_secret(text)
      }
      text = nil
      switch kind {
      case 0: ask(desktop: data.flatMap { String(data: $0, encoding: .utf8) } ?? "")
      case 1: granted(data ?? Data())
      case 2: stop(reason: nil)
      default: break
      }
      if let count = data?.count { data?.resetBytes(in: 0..<count) }
    }
  }

  private func ask(desktop: String) {
    self.desktop = desktop.isEmpty ? "your desktop" : desktop
    guard case .idle = state else {
      // The core ends the session before asking again; just in case.
      stop(reason: nil)
      return ask(desktop: desktop)
    }
    guard UIApplication.shared.applicationState != .background else {
      report(Self.stopBackground)
      return
    }
    state = .asking
    #if DEBUG
      debugAsks += 1
      if let answer = debugAnswer {
        if answer { accepted() } else { stop(reason: Self.stopDenied) }
        return
      }
    #endif
    let alert = UIAlertController(
      title: "Show this iPhone’s screen on \(self.desktop)?",
      message:
        "Everything on your screen goes to the desktop until you stop it, also when you leave Tawam. No sound from the mic.",
      preferredStyle: .alert)
    alert.addAction(UIAlertAction(title: "Not now", style: .cancel) { [weak self] _ in
      self?.alert = nil
      self?.stop(reason: Self.stopDenied)
    })
    alert.addAction(UIAlertAction(title: "Continue", style: .default) { [weak self] _ in
      self?.alert = nil
      self?.accepted()
    })
    alert.preferredAction = alert.actions.last
    guard let root = PhoneCamera.topViewController() else {
      state = .idle
      report(Self.stopFailed)
      return
    }
    self.alert = alert
    root.present(alert, animated: true)
  }

  private func accepted() {
    guard case .asking = state else { return }
    state = .waiting
    tawam_ios_screen_accepted()
  }

  /// The desktop waits for the extension: leave it the record, then show
  /// the button that starts the broadcast.
  private func granted(_ record: Data) {
    guard case .waiting = state, let parsed = ScreenRecord.parse(record) else {
      keychain.wipe()
      return
    }
    do {
      try keychain.save(record)
    } catch {
      stop(reason: Self.stopFailed)
      return
    }
    state = .picking(expiresAtMs: parsed.expiresAtMs)
    #if DEBUG
      debugGrants += 1
      if debugPattern {
        debugSender = ScreenDebugSender.start()
        return
      }
    #endif
    picker = ScreenPicker(desktop: desktop) { [weak self] in
      self?.stop(reason: Self.stopDenied)
    }
    tick()
    timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
      self?.tick()
    }
  }

  /// Counts down; the record taken means the broadcast started.
  private func tick() {
    guard case .picking(let expires) = state else { return }
    if !keychain.waiting {
      broadcastStarted()
      return
    }
    let left = Int((expires - ScreenRecord.nowMs()) / 1000)
    if left <= 0 {
      // Didn't start in time: as if they said no.
      stop(reason: Self.stopDenied)
      return
    }
    picker?.show(secondsLeft: left)
  }

  private func broadcastStarted() {
    guard case .picking = state else { return }
    state = .sharing
    closePicker()
  }

  /// The extension ended: the user stopped the broadcast, or the desktop or
  /// the link ended it.
  private func broadcastEnded() {
    switch state {
    case .picking, .sharing: stop(reason: Self.stopUser)
    default: break
    }
  }

  /// Stops asking, waiting or sharing. `reason` tells the core it stopped
  /// here; nil when the core asked for it.
  func stop(reason: Int32?) {
    dispatchPrecondition(condition: .onQueue(.main))
    let before = state
    state = .idle
    alert?.dismiss(animated: false)
    alert = nil
    closePicker()
    keychain.wipe()
    #if DEBUG
      debugSender?.stop()
      debugSender = nil
    #endif
    switch before {
    case .idle: return
    case .picking, .sharing: ScreenSignal.post(ScreenSignal.stop)
    default: break
    }
    if let reason { report(reason) }
  }

  private func closePicker() {
    timer?.invalidate()
    timer = nil
    picker?.close()
    picker = nil
  }

  /// Asking needs the app on the screen; a broadcast that started doesn't.
  /// The core gets a moment to tell the desktop before iOS suspends it.
  private func appLeft() {
    guard case .asking = state else { return }
    let task = BackgroundTask()
    stop(reason: Self.stopBackground)
    DispatchQueue.main.asyncAfter(deadline: .now() + 2) { task.end() }
  }

  private func report(_ reason: Int32) {
    #if DEBUG
      debugLastStop = reason
    #endif
    tawam_ios_screen_stopped(reason)
  }

  #if DEBUG
    func debugState() -> [String: Any] {
      let name: String
      switch state {
      case .idle: name = "idle"
      case .asking: name = "asking"
      case .waiting: name = "waiting"
      case .picking: name = "picking"
      case .sharing: name = "sharing"
      }
      let size = debugSender?.size ?? (0, 0)
      return [
        "asks": debugAsks,
        "grants": debugGrants,
        "state": name,
        "frames": debugSender?.frames ?? 0,
        "width": size.0,
        "height": size.1,
        "recordWaiting": keychain.waiting,
        "lastStop": Int(debugLastStop),
        "senderEnd": debugSender?.end ?? -1,
        "senderMemoryKB": debugSender.map {
          Int($0.footprintPeak > $0.footprintBefore ? ($0.footprintPeak - $0.footprintBefore) / 1024 : 0)
        } ?? -1,
        "inFront": UIApplication.shared.applicationState != .background,
      ]
    }
  #endif
}

/// Over the whole app until the broadcast starts: what to tap, the time
/// left, and Cancel. The button is the system's own; nothing presses it.
private final class ScreenPicker {
  private let window: UIWindow?
  private let controller: ScreenPickerController?

  init(desktop: String, cancel: @escaping () -> Void) {
    let scene =
      UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .first { $0.activationState == .foregroundActive }
      ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
    guard let scene else {
      window = nil
      controller = nil
      return
    }
    let controller = ScreenPickerController(desktop: desktop, cancel: cancel)
    let window = UIWindow(windowScene: scene)
    window.windowLevel = .alert + 1
    window.rootViewController = controller
    window.isHidden = false
    self.window = window
    self.controller = controller
  }

  func show(secondsLeft: Int) {
    controller?.show(secondsLeft: secondsLeft)
  }

  func close() {
    window?.isHidden = true
  }
}

private final class ScreenPickerController: UIViewController {
  private let desktop: String
  private let cancel: () -> Void
  private let left = UILabel()

  init(desktop: String, cancel: @escaping () -> Void) {
    self.desktop = desktop
    self.cancel = cancel
    super.init(nibName: nil, bundle: nil)
  }

  required init?(coder: NSCoder) { nil }

  override func viewDidLoad() {
    super.viewDidLoad()
    view.backgroundColor = .systemBackground

    let title = Self.label("Show your screen on \(desktop)", style: .title2)
    let steps = Self.label(
      "1. Tap the round button below.\n2. Tap Start Broadcast.\nTo stop, tap the red time at the top of the screen, or use Control Center.",
      style: .body)
    steps.textAlignment = .natural
    steps.textColor = .secondaryLabel
    left.font = .monospacedDigitSystemFont(ofSize: 17, weight: .regular)
    left.textAlignment = .center
    left.textColor = .secondaryLabel

    let button = RPSystemBroadcastPickerView(frame: CGRect(x: 0, y: 0, width: 88, height: 88))
    button.preferredExtension = (Bundle.main.bundleIdentifier ?? "app.tawam.mobile") + ".broadcast"
    button.showsMicrophoneButton = false
    button.backgroundColor = .secondarySystemBackground
    button.layer.cornerRadius = 44
    button.tintColor = .systemRed

    var style = UIButton.Configuration.plain()
    style.title = "Cancel"
    style.buttonSize = .large
    let cancelButton = UIButton(configuration: style)
    cancelButton.addTarget(self, action: #selector(cancelTapped), for: .touchUpInside)

    let stack = UIStackView(arrangedSubviews: [title, steps, button, left, cancelButton])
    stack.axis = .vertical
    stack.alignment = .center
    stack.spacing = 20
    stack.setCustomSpacing(28, after: steps)
    stack.translatesAutoresizingMaskIntoConstraints = false
    view.addSubview(stack)
    let safe = view.safeAreaLayoutGuide
    NSLayoutConstraint.activate([
      stack.centerYAnchor.constraint(equalTo: safe.centerYAnchor),
      stack.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 24),
      stack.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -24),
      steps.widthAnchor.constraint(equalTo: stack.widthAnchor),
      button.widthAnchor.constraint(equalToConstant: 88),
      button.heightAnchor.constraint(equalToConstant: 88),
    ])
  }

  func show(secondsLeft: Int) {
    left.text = "\(secondsLeft) s left to start"
  }

  private static func label(_ text: String, style: UIFont.TextStyle) -> UILabel {
    let label = UILabel()
    label.text = text
    label.font = .preferredFont(forTextStyle: style)
    label.adjustsFontForContentSizeCategory = true
    label.numberOfLines = 0
    label.textAlignment = .center
    return label
  }

  @objc private func cancelTapped() {
    cancel()
  }
}
