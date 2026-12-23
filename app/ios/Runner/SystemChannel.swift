import Flutter
import UIKit

/// Answers `app.tawam/system` on iOS. Android-only methods succeed with null
/// so Dart never sees a throw; the UI hides those settings.
enum SystemChannel {
  static let name = "app.tawam/system"

  static func register(messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: name, binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      handle(call, result: result)
    }
  }

  private static func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    switch call.method {
    case "filesDir":
      result(TawamRuntime.shared.filesDir().path)
    case "startError":
      result(TawamRuntime.shared.startError)
    case "manufacturer":
      result("apple")
    case "networkInfo":
      result(networkInfo())
    case "holdMulticast":
      result(nil)
    case "openUrl":
      if let url = call.arguments as? String, let parsed = URL(string: url) {
        UIApplication.shared.open(parsed)
      }
      result(nil)
    case "shareText":
      share(call.arguments, result: result)
    // Not built on iPhone yet, or Android-only: succeed with nothing.
    case "requestNotificationPermission",
      "hasNotificationPermission",
      "notificationState",
      "openNotificationSettings",
      "permissionState",
      "requestPermission",
      "isBatteryUnrestricted",
      "requestBatteryExemption",
      "hasNotificationAccess",
      "requestNotificationAccess",
      "openAppInfo",
      "canWriteDownloads",
      "requestWriteDownloads",
      "canSetBrightness",
      "openBrightnessSettings",
      "isControlServiceOn",
      "openAccessibilitySettings",
      "mayRestrictSettings",
      "hasMakerSettings",
      "openMakerSettings",
      "sendClipboard",
      "pickAndSendFiles":
      result(nil)
    default:
      result(nil)
    }
  }

  private static func share(_ arguments: Any?, result: @escaping FlutterResult) {
    guard let args = arguments as? [String: Any], let text = args["text"] as? String else {
      result(nil)
      return
    }
    DispatchQueue.main.async {
      let sheet = UIActivityViewController(activityItems: [text], applicationActivities: nil)
      let root = UIApplication.shared.connectedScenes
        .compactMap { $0 as? UIWindowScene }
        .flatMap(\.windows)
        .first { $0.isKeyWindow }?
        .rootViewController
      root?.present(sheet, animated: true)
      result(nil)
    }
  }

  /// Wi-Fi / Ethernet, VPN, and local prefixes, for the connection check.
  private static func networkInfo() -> [String: Any] {
    var lan = false
    var vpn = false
    var subnets: [String] = []
    var ifaddr: UnsafeMutablePointer<ifaddrs>?
    guard getifaddrs(&ifaddr) == 0, let first = ifaddr else {
      return ["lan": false, "vpn": false, "subnets": subnets]
    }
    defer { freeifaddrs(first) }
    var ptr: UnsafeMutablePointer<ifaddrs>? = first
    while let iface = ptr {
      defer { ptr = iface.pointee.ifa_next }
      let flags = Int32(iface.pointee.ifa_flags)
      guard (flags & IFF_UP) != 0, (flags & IFF_LOOPBACK) == 0 else { continue }
      let name = String(cString: iface.pointee.ifa_name)
      if name.hasPrefix("utun") || name.hasPrefix("ipsec") {
        vpn = true
        continue
      }
      guard name.hasPrefix("en") || name.hasPrefix("bridge") else { continue }
      guard let addr = iface.pointee.ifa_addr, addr.pointee.sa_family == UInt8(AF_INET) else {
        continue
      }
      lan = true
      var hostname = [CChar](repeating: 0, count: Int(NI_MAXHOST))
      getnameinfo(
        addr, socklen_t(addr.pointee.sa_len), &hostname, socklen_t(hostname.count), nil, 0,
        NI_NUMERICHOST)
      let ip = String(cString: hostname)
      var prefix = 24
      if let mask = iface.pointee.ifa_netmask, mask.pointee.sa_family == UInt8(AF_INET) {
        prefix = ipv4Prefix(mask)
      }
      subnets.append("\(ip)/\(prefix)")
    }
    return ["lan": lan, "vpn": vpn, "subnets": subnets]
  }

  private static func ipv4Prefix(_ mask: UnsafeMutablePointer<sockaddr>) -> Int {
    mask.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { sin in
      let bits = UInt32(bigEndian: sin.pointee.sin_addr.s_addr)
      return bits.nonzeroBitCount
    }
  }
}
