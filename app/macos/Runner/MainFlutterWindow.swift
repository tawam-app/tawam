import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  override func awakeFromNib() {
    // The nib loads before applicationWillFinishLaunching, so set the
    // environment here too: Rust may read it as soon as Dart starts.
    LaunchConfig.apply()
    let project = FlutterDartProject()
    project.dartEntrypointArguments = LaunchConfig.dartArguments
    let flutterViewController = FlutterViewController(project: project)
    let windowFrame = self.frame
    self.contentViewController = flutterViewController
    self.setFrame(windowFrame, display: true)
    self.title = "Tawam"
    self.minSize = NSSize(width: 720, height: 480)

    RegisterGeneratedPlugins(registry: flutterViewController)

    let drop = DropView(frame: flutterViewController.view.bounds)
    drop.autoresizingMask = [.width, .height]
    drop.channel = FlutterMethodChannel(
      name: "tawam/drop",
      binaryMessenger: flutterViewController.engine.binaryMessenger
    )
    flutterViewController.view.addSubview(drop)

    super.awakeFromNib()
  }

  /// Hide rather than destroy, so Open Tawam can show the same window. A
  /// small window (reply, send a link, call) closes for good.
  override func close() {
    if LaunchConfig.isSmallWindow {
      super.close()
    } else {
      orderOut(nil)
    }
  }
}
