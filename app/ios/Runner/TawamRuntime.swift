import Foundation
import Network
import UIKit

/// A paired desktop, as the core lists them.
struct PairedDesktop: Equatable {
  let id: String
  let name: String
  let connected: Bool
  var searching = false

  /// In the order they were paired.
  static func all() -> [PairedDesktop] {
    var found: [PairedDesktop] = []
    withUnsafeMutablePointer(to: &found) { list in
      _ = tawam_ios_desktops(list) { ctx, id, name, link in
        ctx?.assumingMemoryBound(to: [PairedDesktop].self).pointee.append(
          PairedDesktop(
            id: id.map { String(cString: $0) } ?? "",
            name: name.map { String(cString: $0) } ?? "",
            connected: link == 2,
            searching: link == 1))
      }
    }
    return found
  }

  /// Nil if `id` isn't paired.
  static func with(id: String) -> PairedDesktop? {
    all().first { $0.id == id }
  }
}

/// Which desktops have answered since the app last came to the front. iOS
/// suspends the app, so a link may be dead and still say it's connected.
struct DesktopAnswers {
  /// Each one's `tawam_ios_heard` at that moment.
  private var before: [String: UInt64] = [:]

  mutating func cameToFront(_ desktops: [PairedDesktop], heard: (String) -> UInt64) {
    before = Dictionary(uniqueKeysWithValues: desktops.map { ($0.id, heard($0.id)) })
  }

  func answered(_ desktop: PairedDesktop, heard: (String) -> UInt64) -> Bool {
    desktop.connected && heard(desktop.id) > before[desktop.id, default: 0]
  }

  /// Whether what goes to every desktop can go: someone is there, and nobody
  /// that looks connected is still to prove it. The core keeps it for those
  /// that are away.
  func readyForAll(_ desktops: [PairedDesktop], heard: (String) -> UInt64) -> Bool {
    let connected = desktops.filter(\.connected)
    return !connected.isEmpty && connected.allSatisfy { answered($0, heard: heard) }
  }
}

/// Starts the Rust core once per process and keeps the objects the C ABI
/// callbacks need. Swift talks to Rust here; Dart keeps using FRB.
final class TawamRuntime {
  static let shared = TawamRuntime()

  /// Why the core didn't start, shown on the home screen.
  private(set) var startError: String?

  private let deviceKey = DeviceKey()
  /// The desktops as last heard of. On the main thread.
  private var desktops: [PairedDesktop] = []
  private var answers = DesktopAnswers()
  /// Every desktop that looks connected has answered since the app came to
  /// the front, and there is one.
  var readyForAll: Bool { answers.readyForAll(PairedDesktop.all(), heard: Self.heard) }
  private(set) var started = false
  private let paths = NWPathMonitor()

  /// Application Support, excluded from backup: it holds the sealed identity
  /// and the trusted peers.
  func filesDir() -> URL {
    let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    excludeFromBackup(dir)
    return dir
  }

  func start() {
    guard !started else { return }
    let dir = filesDir()
    excludeFromBackup(dir.appendingPathComponent("tawam"))
    let name = UIDevice.current.name
    let ctx = Unmanaged.passUnretained(deviceKey).toOpaque()
    let error = dir.path.withCString { dataDir in
      name.withCString { deviceName in
        tawam_ios_start(dataDir, deviceName, ctx, tawamSeal, tawamUnseal)
      }
    }
    if let error {
      startError = String(cString: error)
      tawam_ios_free_string(error)
      return
    }
    started = true
    startError = nil
    tawam_ios_set_state_callback(nil, tawamOnState)
    FeatureBridge.start()
    _ = PhoneFiles.shared.documentsTawam()
    PhoneFiles.shared.moveLeftovers()
    PhoneControls.shared.start()
    ScreenShare.shared.start()
    BonjourDiscovery.shared.start()
    paths.pathUpdateHandler = { path in
      guard path.status == .satisfied else { return }
      BonjourDiscovery.shared.refresh(now: true)
      tawam_ios_nudge()
    }
    paths.start(queue: .global(qos: .utility))
  }

  /// The app came to the front. Starts the core if it couldn't before: the
  /// Keychain is closed until the phone is first unlocked after a restart.
  /// Rebinds the UDP socket before the nudge: iOS can close it while the
  /// app is suspended.
  func nudge() {
    start()
    PhoneControls.shared.report()
    BonjourDiscovery.shared.refresh(now: true)
    tawam_ios_rebind()
    tawam_ios_nudge()
    answers.cameToFront(PairedDesktop.all(), heard: Self.heard)
    PhoneFiles.shared.askAgain()
    // Once the app counts as active, so it can ask about what's waiting.
    DispatchQueue.main.async { PhoneFiles.shared.drainShareQueue() }
    drainOnceAnswered(tries: 30)
    PhoneClipboard.shared.applyPending()
    PhoneLinks.shared.offerPending()
  }

  /// Heartbeats go every 3 s, so answers come soon over links that are
  /// alive. One that isn't connects again, which drains the queue.
  private func drainOnceAnswered(tries: Int) {
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
      if self.readyForAll {
        PhoneFiles.shared.drainShareQueue()
      } else if tries > 0, PairedDesktop.all().contains(where: \.connected) {
        self.drainOnceAnswered(tries: tries - 1)
      }
    }
  }

  private static func heard(_ id: String) -> UInt64 {
    id.withCString { tawam_ios_heard($0) }
  }

  /// A desktop connected, left, was paired or unpaired. Main thread.
  fileprivate func desktopsChanged() {
    let now = PairedDesktop.all()
    let was = desktops
    desktops = now
    if let container = ShareQueue.container() {
      ShareQueue.publish(
        now.map { ShareQueue.Desktop(id: $0.id, name: $0.name) }, container: container)
    }
    PhoneFiles.shared.desktopsChanged(now)
    let connected = { (list: [PairedDesktop]) in Set(list.filter(\.connected).map(\.id)) }
    // What was waiting may go now, or has nowhere to go any more.
    if connected(now) != connected(was) || now.map(\.id) != was.map(\.id) {
      PhoneFiles.shared.drainShareQueue()
    }
    if now.contains(where: \.searching) {
      BonjourDiscovery.shared.refresh()
    }
  }

  private func excludeFromBackup(_ url: URL) {
    var url = url
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? url.setResourceValues(values)
  }
}

/// State changes from the core. While it's searching, a desktop may have a
/// new address, so look again.
func tawamOnState(ctx: UnsafeMutableRawPointer?) {
  DispatchQueue.main.async { TawamRuntime.shared.desktopsChanged() }
}
