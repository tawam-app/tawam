import Foundation
import Network
import UIKit

/// A paired desktop, as the core lists them.
struct PairedDesktop {
  let id: String
  let name: String
  let connected: Bool

  /// In the order they were paired.
  static func all() -> [PairedDesktop] {
    var found: [PairedDesktop] = []
    withUnsafeMutablePointer(to: &found) { list in
      _ = tawam_ios_desktops(list) { ctx, id, name, connected in
        ctx?.assumingMemoryBound(to: [PairedDesktop].self).pointee.append(
          PairedDesktop(
            id: id.map { String(cString: $0) } ?? "",
            name: name.map { String(cString: $0) } ?? "",
            connected: connected))
      }
    }
    return found
  }

  /// The first one's ID, which the app sends to while it knows only one;
  /// empty with none paired, which the core refuses.
  static var firstID: String { all().first?.id ?? "" }
}

/// Starts the Rust core once per process and keeps the objects the C ABI
/// callbacks need. Swift talks to Rust here; Dart keeps using FRB.
final class TawamRuntime {
  static let shared = TawamRuntime()

  /// Why the core didn't start, shown on the home screen.
  private(set) var startError: String?

  private let deviceKey = DeviceKey()
  /// Whether the desktop is there now. On the main thread.
  fileprivate(set) var connected = false
  /// The first desktop's `tawam_ios_heard` when the app last came to the front.
  private var heardBefore: UInt64 = 0
  /// Connected, and proven since the app came to the front.
  var desktopAnswered: Bool { connected && heard() > heardBefore }
  private var started = false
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
    heardBefore = heard()
    PhoneFiles.shared.drainShareQueue()
    drainOnceAnswered(tries: 30)
    PhoneClipboard.shared.applyPending()
    PhoneLinks.shared.offerPending()
  }

  /// Heartbeats go every 3 s, so an answer comes soon if the link is alive.
  /// If it isn't, connecting again drains the queue.
  private func drainOnceAnswered(tries: Int) {
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
      if self.desktopAnswered {
        PhoneFiles.shared.drainShareQueue()
      } else if tries > 0, self.connected {
        self.drainOnceAnswered(tries: tries - 1)
      }
    }
  }

  private func heard() -> UInt64 {
    PairedDesktop.firstID.withCString { tawam_ios_heard($0) }
  }

  private func excludeFromBackup(_ url: URL) {
    var url = url
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? url.setResourceValues(values)
  }
}

/// State changes from the core. While it's searching, the desktop may have a
/// new address, so look again.
func tawamOnState(ctx: UnsafeMutableRawPointer?, link: Int32, desktopName: UnsafePointer<CChar>?) {
  DispatchQueue.main.async {
    let was = TawamRuntime.shared.connected
    TawamRuntime.shared.connected = link == 2
    if link == 2, !was { PhoneFiles.shared.drainShareQueue() }
  }
  if link == 1 {
    BonjourDiscovery.shared.refresh()
  }
}
