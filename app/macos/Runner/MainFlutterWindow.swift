import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  /// The mirror and camera windows' decoder.
  private var mirror: MirrorChannel?

  override func awakeFromNib() {
    // The nib loads before applicationWillFinishLaunching, so set the
    // environment here too: Rust may read it as soon as Dart starts.
    LaunchConfig.apply()
    let dart = LaunchConfig.dartArguments
    if !MediaWindowLock.claim(dart) {
      exit(0)
    }
    let project = FlutterDartProject()
    project.dartEntrypointArguments = dart
    let flutterViewController = FlutterViewController(project: project)
    let windowFrame = self.frame
    self.contentViewController = flutterViewController
    self.setFrame(windowFrame, display: true)
    self.title = "Tawam"
    self.minSize = NSSize(width: 720, height: 480)
    // macOS keeps one saved window shape for the whole app: a small window
    // would open in another's.
    self.isRestorable = !LaunchConfig.isSmallWindow
    let media = dart.count == 2 ? dart[0] : ""
    if media == "--mirror" || media == "--camera" {
      self.title = media == "--mirror" ? "Phone screen" : "Phone camera"
      // A phone held upright, which the window follows in shape once its
      // picture comes, or a 16:9 preview with the bar under it.
      self.minSize = NSSize(width: 200, height: 200)
      self.setContentSize(media == "--mirror" ? NSSize(width: 400, height: 820) : NSSize(width: 640, height: 440))
      self.center()
    }

    RegisterGeneratedPlugins(registry: flutterViewController)

    if media == "--mirror" || media == "--camera" {
      mirror = MirrorChannel(registrar: flutterViewController.registrar(forPlugin: "TawamMirror"))
    }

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
