import CryptoKit
import Foundation
import Security

/// Seals the device's private key (docs/security.md): AES-256-GCM with a
/// random key in the Keychain, this device only, not synced. Rust calls
/// `seal` and `unseal` over the C ABI and stores only what `seal` returns:
/// the nonce, then the ciphertext and tag.
///
/// A Keychain item can outlive the app's files, or vanish while they stay.
/// Unseal never makes a new key: a missing key is an error, so a leftover
/// sealed identity isn't replaced with a new one.
///
/// The app also shares a Keychain group with the broadcast extension, for
/// screen sessions (ScreenKeychain). The key goes in the app's own group,
/// named, never there: the first in the entitlements, the app's identifier,
/// where installs before that group kept it too.
final class DeviceKey {
  private let service: String
  private let account: String
  private let group: String?

  init(
    service: String = DeviceKey.service, account: String = DeviceKey.account,
    group: String? = Bundle.main.object(forInfoDictionaryKey: "TawamKeychainGroup") as? String
  ) {
    self.service = service
    self.account = account
    self.group = group.flatMap { $0.isEmpty ? nil : $0 }
  }

  func seal(_ key: Data) throws -> Data {
    let sealed = try AES.GCM.seal(key, using: try existingOrNewKey())
    guard let combined = sealed.combined else {
      throw KeyError.failed("AES-GCM produced no combined box")
    }
    return combined
  }

  func unseal(_ sealed: Data) throws -> Data {
    guard let key = try storedKey() else {
      throw KeyError.missing
    }
    let box = try AES.GCM.SealedBox(combined: sealed)
    return try AES.GCM.open(box, using: key)
  }

  /// The Keychain key, if this install (or a previous one) made it.
  private func storedKey() throws -> SymmetricKey? {
    var query = baseQuery()
    query[kSecReturnData as String] = true
    query[kSecMatchLimit as String] = kSecMatchLimitOne
    var item: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &item)
    if status == errSecItemNotFound {
      return nil
    }
    guard status == errSecSuccess, let data = item as? Data, data.count == 32 else {
      throw KeyError.failed("Keychain read failed (\(status))")
    }
    return SymmetricKey(data: data)
  }

  /// First seal: keep a new random key. Later seals reuse it.
  private func existingOrNewKey() throws -> SymmetricKey {
    if let key = try storedKey() {
      return key
    }
    var bytes = [UInt8](repeating: 0, count: 32)
    let rng = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
    guard rng == errSecSuccess else {
      throw KeyError.failed("couldn't make a device key")
    }
    let data = Data(bytes)
    bytes.resetBytes(in: 0..<bytes.count)
    var add = baseQuery()
    add[kSecValueData as String] = data
    add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
    if let group { add[kSecAttrAccessGroup as String] = group }
    var status = SecItemAdd(add as CFDictionary, nil)
    if status == errSecMissingEntitlement, group != nil {
      // A build whose group name didn't come out as signed: the default
      // group is the same one, the first in the entitlements.
      add.removeValue(forKey: kSecAttrAccessGroup as String)
      status = SecItemAdd(add as CFDictionary, nil)
    }
    if status == errSecDuplicateItem, let key = try storedKey() {
      return key
    }
    guard status == errSecSuccess else {
      throw KeyError.failed("Keychain write failed (\(status))")
    }
    return SymmetricKey(data: data)
  }

  /// Reads find the key in whichever of the app's groups it is, as before
  /// the screen's group came.
  private func baseQuery() -> [String: Any] {
    [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: account,
      kSecAttrSynchronizable as String: false,
    ]
  }

  static let service = "app.tawam.mobile"
  static let account = "tawam-device-key"

  enum KeyError: LocalizedError {
    case missing
    case failed(String)

    var errorDescription: String? {
      switch self {
      case .missing:
        return
          "no device key in the Keychain; the sealed identity can't be opened and won't be replaced"
      case .failed(let why):
        return why
      }
    }
  }
}

/// C callbacks for `tawam_ios_start`. `ctx` is an Unmanaged<DeviceKey>.
func tawamSeal(
  ctx: UnsafeMutableRawPointer?,
  input: UnsafePointer<UInt8>?,
  inputLen: Int,
  output: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>?,
  outputLen: UnsafeMutablePointer<Int>?,
  error: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
) -> Int32 {
  crypt(ctx: ctx, input: input, inputLen: inputLen, output: output, outputLen: outputLen, error: error)
  { key, data in
    try key.seal(data)
  }
}

func tawamUnseal(
  ctx: UnsafeMutableRawPointer?,
  input: UnsafePointer<UInt8>?,
  inputLen: Int,
  output: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>?,
  outputLen: UnsafeMutablePointer<Int>?,
  error: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
) -> Int32 {
  crypt(ctx: ctx, input: input, inputLen: inputLen, output: output, outputLen: outputLen, error: error)
  { key, data in
    try key.unseal(data)
  }
}

private func crypt(
  ctx: UnsafeMutableRawPointer?,
  input: UnsafePointer<UInt8>?,
  inputLen: Int,
  output: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>?,
  outputLen: UnsafeMutablePointer<Int>?,
  error: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?,
  run: (DeviceKey, Data) throws -> Data
) -> Int32 {
  guard let ctx, let output, let outputLen else {
    setError(error, "seal callback missing context")
    return 1
  }
  let key = Unmanaged<DeviceKey>.fromOpaque(ctx).takeUnretainedValue()
  let data: Data
  if let input, inputLen > 0 {
    data = Data(bytes: input, count: inputLen)
  } else {
    data = Data()
  }
  do {
    var result = try run(key, data)
    let count = result.count
    // malloc: Rust copies, zeros, and free()s (tawam_ios.h).
    guard let rawBuf = malloc(max(count, 1)) else {
      setError(error, "out of memory")
      return 1
    }
    let buf = rawBuf.assumingMemoryBound(to: UInt8.self)
    result.withUnsafeBytes { raw in
      if let base = raw.baseAddress, count > 0 {
        buf.initialize(from: base.assumingMemoryBound(to: UInt8.self), count: count)
      }
    }
    result.resetBytes(in: 0..<result.count)
    output.pointee = buf
    outputLen.pointee = count
    return 0
  } catch let err {
    setError(error, err.localizedDescription)
    return 1
  }
}

private func setError(_ error: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?, _ message: String) {
  error?.pointee = strdup(message)
}
