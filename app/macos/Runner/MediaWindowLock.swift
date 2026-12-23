import Cocoa

/// One mirror or camera window per phone, as on Linux and Windows: a second
/// click on "Show screen" brings the open window up instead of opening
/// another and starting the phone's session again. The window holds a lock
/// file named after the phone, with its process ID in it.
enum MediaWindowLock {
  /// Held while this process runs.
  private static var held: Int32 = -1

  /// For `--mirror ID` and `--camera ID`: true if this window may go on,
  /// false if another has this phone (it was brought up). Other windows
  /// always go on.
  static func claim(_ dart: [String]) -> Bool {
    guard dart.count == 2, ["--mirror", "--camera"].contains(dart[0]),
      let path = path(kind: String(dart[0].dropFirst(2)), device: dart[1])
    else { return true }
    let fd = open(path, O_RDWR | O_CREAT | O_CLOEXEC, 0o600)
    guard fd >= 0 else { return true }
    if flock(fd, LOCK_EX | LOCK_NB) == 0 {
      ftruncate(fd, 0)
      let pid = "\(getpid())"
      _ = pid.withCString { write(fd, $0, strlen($0)) }
      held = fd
      return true
    }
    var bytes = [CChar](repeating: 0, count: 32)
    let count = read(fd, &bytes, bytes.count - 1)
    close(fd)
    if count > 0, let pid = Int32(String(cString: bytes).trimmingCharacters(in: .whitespaces)),
      let other = NSRunningApplication(processIdentifier: pid)
    {
      if #available(macOS 14, *) {
        other.activate()
      } else {
        other.activate(options: [])
      }
    }
    return false
  }

  /// `$TMPDIR/tawam-mirror-ID.lock`; nil for an ID that isn't plain letters
  /// and digits.
  static func path(kind: String, device: String) -> String? {
    guard !device.isEmpty, device.count <= 128,
      device.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber) })
    else { return nil }
    return (NSTemporaryDirectory() as NSString).appendingPathComponent(
      "tawam-\(kind)-\(device).lock")
  }
}
