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
    // The window is also a destination so a drag still lands if the overlay
    // lets hits through to Flutter.
    registerForDraggedTypes([.fileURL])
    dropChannel = drop.channel

    super.awakeFromNib()
  }

  private var dropChannel: FlutterMethodChannel?

  /// Hide rather than destroy, so Open Tawam can show the same window. A
  /// small window (reply, send a link, call) closes for good.
  override func close() {
    if LaunchConfig.isSmallWindow {
      super.close()
    } else {
      orderOut(nil)
    }
  }

  func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
    dropChannel?.invokeMethod("enter", arguments: nil)
    return .copy
  }

  func draggingExited(_ sender: NSDraggingInfo?) {
    dropChannel?.invokeMethod("leave", arguments: nil)
  }

  func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
    true
  }

  func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
    dropChannel?.invokeMethod("leave", arguments: nil)
    let urls =
      sender.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [
        .urlReadingFileURLsOnly: true
      ]) as? [URL] ?? []
    let paths = urls.map(\.path).filter { !$0.isEmpty }
    if !paths.isEmpty {
      dropChannel?.invokeMethod("drop", arguments: paths)
    }
    return !paths.isEmpty
  }
}
