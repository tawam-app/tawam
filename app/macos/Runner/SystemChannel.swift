import Cocoa
import FlutterMacOS

/// Channel `tawam/macos`: login-item queries for the setup card.
enum SystemChannel {
  static let name = "tawam/macos"

  static func register(messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: name, binaryMessenger: messenger)
    channel.setMethodCallHandler { call, result in
      switch call.method {
      case "autostart":
        if let on = LoginItem.enabled() {
          result(on)
        } else {
          result(nil)
        }
      case "setAutostart":
        let on = (call.arguments as? Bool) ?? false
        do {
          try LoginItem.setEnabled(on)
          result(nil)
        } catch {
          result(
            FlutterError(
              code: "login-item",
              message: error.localizedDescription,
              details: nil
            )
          )
        }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
  }
}
