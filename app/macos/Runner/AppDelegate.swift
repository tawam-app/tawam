import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  override func applicationWillFinishLaunching(_ notification: Notification) {
    LaunchConfig.apply()
    super.applicationWillFinishLaunching(notification)
  }

  /// No call to super: FlutterAppDelegate doesn't implement this one, and calling it
  /// raises an exception.
  override func applicationDidFinishLaunching(_ notification: Notification) {
    if let controller = mainFlutterWindow?.contentViewController as? FlutterViewController {
      SystemChannel.register(messenger: controller.engine.binaryMessenger)
    }
  }

  /// Closing the window leaves the app (and tawamd) running, as on a Mac.
  /// The menu bar's Open Tawam brings the window back. Small windows quit.
  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return LaunchConfig.isSmallWindow
  }

  override func applicationShouldHandleReopen(
    _ sender: NSApplication, hasVisibleWindows flag: Bool
  ) -> Bool {
    if !flag {
      mainFlutterWindow?.makeKeyAndOrderFront(self)
    }
    return true
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }
}
