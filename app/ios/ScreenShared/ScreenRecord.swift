import Foundation
import Security

/// What the broadcast extension needs for one screen session, as the core
/// writes it (phone_core/screen.rs): this session's own key, the desktop
/// and where it is, the session, until when it may connect, the longest side
/// to send, and whether the sound goes too. Hex for bytes.
struct ScreenRecord: Codable, Equatable {
  let v: Int
  let sessionId: String
  let desktopId: String
  let address: String
  let cert: String
  let key: String
  let expiresAtMs: Int64
  let maxSize: Int
  let sound: Bool

  enum CodingKeys: String, CodingKey {
    case v
    case sessionId = "session_id"
    case desktopId = "desktop_id"
    case address
    case cert
    case key
    case expiresAtMs = "expires_at_ms"
    case maxSize = "max_size"
    case sound
  }

  /// Nil unless it's a record of this version with every field sound.
  static func parse(_ data: Data) -> ScreenRecord? {
    guard let record = try? JSONDecoder().decode(ScreenRecord.self, from: data),
      record.v == 1, Self.bytes(record.sessionId)?.count == 16,
      Self.bytes(record.desktopId)?.count == 32, Self.bytes(record.cert) != nil,
      Self.bytes(record.key) != nil, !record.address.isEmpty, record.maxSize > 0
    else { return nil }
    return record
  }

  func expired(nowMs: Int64) -> Bool { nowMs >= expiresAtMs }

  static func nowMs() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }

  static func bytes(_ hex: String) -> Data? {
    let digits = Array(hex.utf8)
    guard !digits.isEmpty, digits.count % 2 == 0 else { return nil }
    var out = Data(capacity: digits.count / 2)
    var i = 0
    while i < digits.count {
      guard let high = nibble(digits[i]), let low = nibble(digits[i + 1]) else { return nil }
      out.append(high << 4 | low)
      i += 2
    }
    return out
  }

  private static func nibble(_ c: UInt8) -> UInt8? {
    switch c {
    case 48...57: return c - 48
    case 97...102: return c - 87
    case 65...70: return c - 55
    default: return nil
    }
  }
}

/// The one record waiting for the broadcast extension, in a Keychain group
/// only the app and the extension have (not the App Group, which the share
/// extension has too): this device only, while unlocked, never synced. The
/// extension takes it once and deletes it at once.
struct ScreenKeychain {
  enum Taken: Equatable {
    case record(ScreenRecord)
    /// None waiting: started from Control Center, or used already.
    case none
    case expired
    /// Unreadable: wiped.
    case broken
  }

  let group: String?
  var service = "app.tawam.mobile.screen"
  var account = "record"

  /// The group, from the Info.plist key both targets set from their
  /// entitlements' prefix. Nil if missing (then nothing is shared: the
  /// broadcast says so rather than leaking into another group).
  static var shared: ScreenKeychain {
    ScreenKeychain(group: Bundle.main.object(forInfoDictionaryKey: "TawamScreenKeychainGroup") as? String)
  }

  private func query() -> [String: Any]? {
    guard let group, !group.isEmpty else { return nil }
    return [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: account,
      kSecAttrAccessGroup as String: group,
      kSecAttrSynchronizable as String: false,
    ]
  }

  /// Replaces any record with `record` (the core's JSON). Throws the
  /// Keychain's status.
  func save(_ record: Data) throws {
    guard var add = query() else { throw KeychainError(status: errSecMissingEntitlement) }
    wipe()
    add[kSecValueData as String] = record
    add[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
    let status = SecItemAdd(add as CFDictionary, nil)
    guard status == errSecSuccess else { throw KeychainError(status: status) }
  }

  /// Reads the record and deletes it before anything else, then checks it.
  func take(nowMs: Int64 = ScreenRecord.nowMs()) -> Taken {
    guard var read = query() else { return .none }
    read[kSecReturnData as String] = true
    read[kSecMatchLimit as String] = kSecMatchLimitOne
    var item: CFTypeRef?
    let status = SecItemCopyMatching(read as CFDictionary, &item)
    wipe()
    guard status == errSecSuccess, let data = item as? Data else {
      return status == errSecItemNotFound ? .none : .broken
    }
    guard let record = ScreenRecord.parse(data) else { return .broken }
    return record.expired(nowMs: nowMs) ? .expired : .record(record)
  }

  /// Whether a record waits (the extension hasn't taken it).
  var waiting: Bool {
    guard var read = query() else { return false }
    read[kSecMatchLimit as String] = kSecMatchLimitOne
    return SecItemCopyMatching(read as CFDictionary, nil) == errSecSuccess
  }

  func wipe() {
    guard let query = query() else { return }
    SecItemDelete(query as CFDictionary)
  }

  struct KeychainError: Error, Equatable {
    let status: OSStatus
  }
}

/// What a broadcast does when it starts, and what iOS shows when it ends
/// ("Live broadcast to Tawam has stopped due to: …").
enum BroadcastStart {
  /// The record to send with, or why not: then it connects to nothing.
  static func begin(_ keychain: ScreenKeychain = .shared) -> Result<ScreenRecord, Refusal> {
    switch keychain.take() {
    case .record(let record): return .success(record)
    case .none: return .failure(Refusal(Self.noRecord))
    case .expired: return .failure(Refusal(Self.expired))
    case .broken: return .failure(Refusal(Self.broken))
    }
  }

  struct Refusal: Error, Equatable {
    let message: String
    init(_ message: String) { self.message = message }
  }

  static let noRecord = "Start it from Tawam, when your desktop asks for this screen."
  static let expired = "It took too long to start. Ask again on your desktop."
  static let broken = "Something went wrong. Ask again on your desktop."
  static let unreachable = "Couldn’t reach your desktop."
  static let refused = "Your desktop didn’t accept it. Ask again on your desktop."
  static let desktopStopped = "Your desktop stopped showing this screen."
  static let lost = "Lost the connection to your desktop."
  static let stoppedInTawam = "Stopped in Tawam."
}

/// Darwin notifications between the app and the broadcast extension: names
/// only, nothing in them.
enum ScreenSignal {
  /// The extension took the record and is connecting.
  static let started = "app.tawam.mobile.screen.started"
  /// The broadcast ended.
  static let ended = "app.tawam.mobile.screen.ended"
  /// The app says stop: the desktop stopped, or the phone unpaired.
  static let stop = "app.tawam.mobile.screen.stop"

  static func post(_ name: String) {
    CFNotificationCenterPostNotification(
      CFNotificationCenterGetDarwinNotifyCenter(), CFNotificationName(name as CFString), nil, nil,
      true)
  }

  /// Calls `handler` on the main queue for each `name`, until the process
  /// ends.
  static func observe(_ name: String, _ handler: @escaping () -> Void) {
    let box = Unmanaged.passRetained(Handler(handler)).toOpaque()
    CFNotificationCenterAddObserver(
      CFNotificationCenterGetDarwinNotifyCenter(), box,
      { _, observer, _, _, _ in
        guard let observer else { return }
        let handler = Unmanaged<Handler>.fromOpaque(observer).takeUnretainedValue()
        DispatchQueue.main.async { handler.run() }
      }, name as CFString, nil, .deliverImmediately)
  }

  private final class Handler {
    let run: () -> Void
    init(_ run: @escaping () -> Void) { self.run = run }
  }
}
