import Flutter
import UIKit

/// Transfer progress for the Flutter home screen (`app.tawam/transfers`).
enum TransferChannel {
  static let name = "app.tawam/transfers"
  private static var sink: FlutterEventSink?

  static func register(messenger: FlutterBinaryMessenger) {
    let channel = FlutterEventChannel(name: name, binaryMessenger: messenger)
    channel.setStreamHandler(Handler())
    PhoneFiles.shared.onUpdate = { update in
      sink?(update)
    }
  }

  private final class Handler: NSObject, FlutterStreamHandler {
    func onListen(withArguments arguments: Any?, eventSink events: @escaping FlutterEventSink) -> FlutterError? {
      sink = events
      return nil
    }

    func onCancel(withArguments arguments: Any?) -> FlutterError? {
      sink = nil
      return nil
    }
  }
}
