import AVFoundation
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
    case "sendClipboard":
      present(or: result, fallback: "Nothing to send") {
        PhoneClipboard.shared.sendFromPasteboard(from: $0) { message in
          result(message)
        }
      }
    case "pickAndSendFiles":
      let args = call.arguments as? [String: Any] ?? [:]
      let desktop = args["desktop"] as? String ?? ""
      present(or: result, fallback: "Nothing to send") {
        PhoneFiles.shared.pickAndSend(to: desktop, from: $0) { message in
          result(message)
        }
      }
    case "sendLink":
      let args = call.arguments as? [String: Any] ?? [:]
      let desktop = args["desktop"] as? String ?? ""
      if PairedDesktop.with(id: desktop) != nil {
        PhoneFiles.shared.remember(desktop)
      }
      result(Int(PhoneLinks.shared.send(args["text"] as? String ?? "", to: desktop)))
    case "lastDesktop":
      let last = ShareQueue.container().flatMap { ShareQueue.lastDesktop(container: $0) }
      result(last.flatMap { PairedDesktop.with(id: $0)?.id })
    case "cancelTransfer":
      if let id = call.arguments as? String {
        PhoneFiles.shared.cancel(id)
      }
      result(nil)
    case "receivedFiles":
      result(PhoneFiles.shared.receivedFiles())
    case "shareFile":
      if let path = call.arguments as? String {
        present { PhoneFiles.shared.shareOrOpen(path: path, from: $0) }
      }
      result(nil)
    case "cameraBlocked":
      let status = AVCaptureDevice.authorizationStatus(for: .video)
      result(status == .denied || status == .restricted)
    case "openAppInfo":
      if let url = URL(string: UIApplication.openSettingsURLString) {
        UIApplication.shared.open(url)
      }
      result(nil)
    #if DEBUG
      case "debugCamera":
        debugCamera(call.arguments, result: result)
      case "debugScreen":
        debugScreen(call.arguments, result: result)
    #endif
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
      "canWriteDownloads",
      "requestWriteDownloads",
      "canSetBrightness",
      "openBrightnessSettings",
      "isControlServiceOn",
      "openAccessibilitySettings",
      "mayRestrictSettings",
      "hasMakerSettings",
      "openMakerSettings":
      result(nil)
    default:
      result(nil)
    }
  }

  #if DEBUG
    /// For integration tests: answers the camera's question, sends a drawn
    /// picture, stops as the Stop button does; returns where it stands.
    private static func debugCamera(_ arguments: Any?, result: @escaping FlutterResult) {
      let args = arguments as? [String: Any] ?? [:]
      let camera = PhoneCamera.shared
      if let answer = args["answer"] as? Bool { camera.debugAnswer = answer }
      if let pattern = args["pattern"] as? Bool { camera.debugPattern = pattern }
      if args["stop"] as? Bool == true { camera.stop(reason: PhoneCamera.stopUser) }
      result(camera.debugState())
    }

    /// For integration tests: answers the screen's question (or lets the
    /// real one show, with `ask`), sends a drawn screen through the
    /// broadcast extension's code, stops as the user stopping the broadcast
    /// does; returns where it stands.
    private static func debugScreen(_ arguments: Any?, result: @escaping FlutterResult) {
      let args = arguments as? [String: Any] ?? [:]
      let screen = ScreenShare.shared
      if let answer = args["answer"] as? Bool { screen.debugAnswer = answer }
      if args["ask"] as? Bool == true { screen.debugAnswer = nil }
      if let pattern = args["pattern"] as? Bool { screen.debugPattern = pattern }
      if args["stop"] as? Bool == true { screen.stop(reason: ScreenShare.stopUser) }
      result(screen.debugState())
    }
  #endif

  private static func present(_ body: @escaping (UIViewController) -> Void) {
    present(or: nil, fallback: nil, body)
  }

  /// Runs `body` with the root view controller. If there isn't one, answers
  /// `result` with `fallback` so Dart isn't left waiting.
  private static func present(
    or result: FlutterResult?,
    fallback: String?,
    _ body: @escaping (UIViewController) -> Void
  ) {
    DispatchQueue.main.async {
      let root = UIApplication.shared.connectedScenes
        .compactMap { $0 as? UIWindowScene }
        .flatMap(\.windows)
        .first { $0.isKeyWindow }?
        .rootViewController?.topmost
      if let root {
        body(root)
      } else {
        result?(fallback)
      }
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
