import Cocoa
import FlutterMacOS

/// Files dragged onto the window: Dart gets "enter" and "leave" while a
/// drag hovers, and "drop" with the local paths, on `tawam/drop`.
final class DropView: NSView {
  var channel: FlutterMethodChannel?

  override init(frame frameRect: NSRect) {
    super.init(frame: frameRect)
    registerForDraggedTypes([.fileURL])
  }

  required init?(coder: NSCoder) {
    super.init(coder: coder)
    registerForDraggedTypes([.fileURL])
  }

  /// Clicks go through to Flutter; AppKit still delivers drags to a
  /// registered destination.
  override func hitTest(_ point: NSPoint) -> NSView? {
    nil
  }

  override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
    channel?.invokeMethod("enter", arguments: nil)
    return .copy
  }

  override func draggingExited(_ sender: NSDraggingInfo?) {
    channel?.invokeMethod("leave", arguments: nil)
  }

  override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
    true
  }

  override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
    channel?.invokeMethod("leave", arguments: nil)
    let urls =
      sender.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [
        .urlReadingFileURLsOnly: true
      ]) as? [URL] ?? []
    let paths = urls.map(\.path).filter { !$0.isEmpty }
    if !paths.isEmpty {
      channel?.invokeMethod("drop", arguments: paths)
    }
    return !paths.isEmpty
  }
}
