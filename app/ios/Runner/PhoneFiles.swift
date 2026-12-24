import PhotosUI
import UIKit
import UniformTypeIdentifiers

/// File drop on the iPhone: pick from Files or Photos, send while the app
/// is open, receive into Documents/Tawam (visible in the Files app). Never
/// overwrites; names are cleaned by the core.
final class PhoneFiles: NSObject, UIDocumentPickerDelegate, PHPickerViewControllerDelegate {
  static let shared = PhoneFiles()

  struct Transfer {
    let id: String
    let incoming: Bool
    let state: String
    let name: String
    let files: Int
    let done: Int64
    let total: Int64
    let detail: String
  }

  private var backgroundTask = UIBackgroundTaskIdentifier.invalid
  private var active = Set<String>()
  /// Transfers to the desktop that haven't ended.
  private var sending = Set<String>()
  /// Sends being got ready, or not heard of from the core yet.
  private var preparing = 0
  private var pickerResult: ((String) -> Void)?
  var onUpdate: (([String: Any]) -> Void)?

  func documentsTawam() -> URL {
    let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
    let dir = docs.appendingPathComponent("Tawam", isDirectory: true)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
  }

  /// Copies of what's being sent, each in a folder of its own so it keeps its
  /// name. Not in the temporary folder, which iOS may empty before they go.
  private func outgoingDir() -> URL {
    TawamRuntime.shared.filesDir().appendingPathComponent("tawam/outgoing", isDirectory: true)
  }

  private func newOutgoing(name: String) throws -> URL {
    let dir = outgoingDir().appendingPathComponent(UUID().uuidString, isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir.appendingPathComponent(name.isEmpty ? "file" : name)
  }

  /// Deletes the copies once nothing is left to send.
  func sweepOutgoing() {
    guard sending.isEmpty, preparing == 0 else { return }
    try? FileManager.default.removeItem(at: outgoingDir())
  }

  /// Received files the app died before moving.
  func moveLeftovers() {
    let incoming = TawamRuntime.shared.filesDir().appendingPathComponent("tawam/incoming")
    guard let walker = FileManager.default.enumerator(at: incoming, includingPropertiesForKeys: nil)
    else { return }
    var found: [(path: String, name: String)] = []
    for case let url as URL in walker where !url.lastPathComponent.hasSuffix(".tawam-part") {
      var isDir: ObjCBool = false
      guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), !isDir.boolValue
      else { continue }
      // By depth: the paths may differ in /private.
      var parts = Array(url.pathComponents.suffix(walker.level))
      // Each desktop's files come into a folder named by its ID.
      if parts.count > 1, parts[0].count == 64, parts[0].allSatisfy(\.isHexDigit) {
        parts.removeFirst()
      }
      found.append((url.path, parts.joined(separator: "/")))
    }
    for file in found { place(path: file.path, name: file.name) }
  }

  func pickAndSend(from presenter: UIViewController, done: @escaping (String) -> Void) {
    pickerResult = done
    let sheet = UIAlertController(title: "Send files", message: nil, preferredStyle: .actionSheet)
    sheet.addAction(UIAlertAction(title: "Files", style: .default) { [weak self] _ in
      self?.presentFiles(from: presenter)
    })
    sheet.addAction(UIAlertAction(title: "Photos", style: .default) { [weak self] _ in
      self?.presentPhotos(from: presenter)
    })
    sheet.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in
      self?.pickerResult?("Nothing to send")
      self?.pickerResult = nil
    })
    presenter.presentSheet(sheet)
  }

  /// True when the core took the files. They must stay on disk until the
  /// transfer ends: the core opens them again on resume.
  func sendOwned(_ files: [(path: String, name: String)]) -> Bool {
    guard !files.isEmpty else { return false }
    let cPaths = files.map { $0.path.withCString { strdup($0) } }
    let cNames = files.map { $0.name.withCString { strdup($0) } }
    defer {
      cPaths.forEach { free($0) }
      cNames.forEach { free($0) }
    }
    let desktop = PairedDesktop.firstID
    let sent = cPaths.withUnsafeBufferPointer { pBuf in
      cNames.withUnsafeBufferPointer { nBuf in
        let paths = pBuf.map { $0.map { UnsafePointer($0) } }
        let names = nBuf.map { $0.map { UnsafePointer($0) } }
        return paths.withUnsafeBufferPointer { p in
          names.withUnsafeBufferPointer { n in
            desktop.withCString { id in
              tawam_ios_send_files(id, p.baseAddress, n.baseAddress, files.count)
            }
          }
        }
      }
    }
    guard sent > 0 else { return false }
    // `onTransfer` counts these off as the core reports each.
    preparing += Int(sent)
    return true
  }

  func sendPaths(_ files: [(path: String, name: String)]) -> String {
    guard !files.isEmpty else { return "Nothing to send" }
    if !sendOwned(files) { return "Pair Tawam with a desktop first" }
    return TawamRuntime.shared.connected ? "Sending" : "Will send when your desktop is back"
  }

  func cancel(_ id: String) {
    id.withCString { tawam_ios_cancel_transfer($0) }
  }

  func onTransfer(_ t: Transfer) {
    if t.state == "active" {
      if active.insert(t.id).inserted {
        holdBackground()
        if !t.incoming {
          sending.insert(t.id)
          preparing = max(0, preparing - 1)
        }
      }
    } else {
      active.remove(t.id)
      if active.isEmpty { releaseBackground() }
      if sending.remove(t.id) != nil { sweepOutgoing() }
    }
    onUpdate?([
      "id": t.id,
      "incoming": t.incoming,
      "state": t.state,
      "name": t.name,
      "files": t.files,
      "done": t.done,
      "total": t.total,
      "detail": t.detail,
    ])
  }

  func onSaved(id: String, path: String, name: String) {
    place(path: path, name: name)
  }

  /// Drains the share-extension queue. Items leave it only once the core has
  /// them; unpaired, they wait.
  func drainShareQueue() {
    guard tawam_ios_is_paired(), let container = ShareQueue.container() else { return }
    ShareQueue.sweepStaging(container: container)
    for item in ShareQueue.pending(container: container) {
      if ShareQueue.alreadyDrained(item.id, container: container) || drain(item, container) {
        ShareQueue.remove(item, container: container)
      }
    }
  }

  /// Whether the core took it, or never will.
  private func drain(_ item: ShareQueue.Item, _ container: URL) -> Bool {
    if item.kind == .file {
      // The same volume, so this is a clone, not a second copy.
      guard let dest = try? newOutgoing(name: (item.name as NSString).lastPathComponent),
        (try? FileManager.default.copyItem(
          at: ShareQueue.payloadURL(for: item, container: container), to: dest)) != nil
      else { return false }
      if sendOwned([(dest.path, item.name)]) { return true }
      try? FileManager.default.removeItem(at: dest.deletingLastPathComponent())
      return false
    }
    guard let data = ShareQueue.payloadData(for: item, container: container),
      let text = String(data: data, encoding: .utf8)
    else { return true }
    if item.kind == .link {
      switch PhoneLinks.shared.send(text) {
      case 0, 1: return true
      case 2: break  // not a link after all: send it as text
      default: return false
      }
    }
    // The core keeps waiting text only in memory, and only the last one, so it
    // stays here until the desktop is back.
    guard TawamRuntime.shared.desktopAnswered else { return false }
    // Sent, or skipped for good (empty or too large).
    return (0...2).contains(text.withCString { tawam_ios_send_clipboard_text($0) })
  }

  /// The newest first.
  func receivedFiles() -> [[String: String]] {
    let dir = documentsTawam()
    guard let walker = FileManager.default.enumerator(at: dir, includingPropertiesForKeys: nil) else {
      return []
    }
    var out: [(Date, [String: String])] = []
    for case let url as URL in walker {
      var isDir: ObjCBool = false
      FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir)
      if isDir.boolValue { continue }
      let made =
        (try? FileManager.default.attributesOfItem(atPath: url.path)[.creationDate] as? Date)
        ?? .distantPast
      out.append((made, ["path": url.path, "name": url.lastPathComponent]))
    }
    return out.sorted { $0.0 > $1.0 }.prefix(50).map(\.1)
  }

  func shareOrOpen(path: String, from presenter: UIViewController) {
    let url = URL(fileURLWithPath: path)
    let sheet = UIActivityViewController(activityItems: [url], applicationActivities: nil)
    presenter.presentSheet(sheet)
  }

  // MARK: - pickers

  private func presentFiles(from presenter: UIViewController) {
    let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
    picker.allowsMultipleSelection = true
    picker.delegate = self
    presenter.present(picker, animated: true)
  }

  private func presentPhotos(from presenter: UIViewController) {
    var config = PHPickerConfiguration()
    config.selectionLimit = 0
    config.filter = .any(of: [.images, .videos])
    let picker = PHPickerViewController(configuration: config)
    picker.delegate = self
    presenter.present(picker, animated: true)
  }

  func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
    // Already copies of our own (`asCopy`).
    let files = urls.compactMap { url -> URL? in
      guard let dest = try? newOutgoing(name: url.lastPathComponent),
        (try? FileManager.default.moveItem(at: url, to: dest)) != nil
      else { return nil }
      return dest
    }
    finishPick(files, of: urls.count)
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    pickerResult?("Nothing to send")
    pickerResult = nil
  }

  func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
    picker.dismiss(animated: true)
    if results.isEmpty {
      pickerResult?("Nothing to send")
      pickerResult = nil
      return
    }
    preparing += 1
    let group = DispatchGroup()
    var copied: [URL] = []
    let lock = NSLock()
    for result in results {
      group.enter()
      let provider = result.itemProvider
      let type = provider.hasItemConformingToTypeIdentifier(UTType.movie.identifier)
        ? UTType.movie.identifier : UTType.image.identifier
      provider.loadFileRepresentation(forTypeIdentifier: type) { url, _ in
        defer { group.leave() }
        // The file is gone once this returns.
        guard let url, let dest = try? self.newOutgoing(name: url.lastPathComponent),
          (try? FileManager.default.copyItem(at: url, to: dest)) != nil
        else { return }
        lock.lock()
        copied.append(dest)
        lock.unlock()
      }
    }
    group.notify(queue: .main) {
      self.preparing -= 1
      self.finishPick(copied, of: results.count)
    }
  }

  private func finishPick(_ files: [URL], of picked: Int) {
    var message = files.isEmpty
      ? "Couldn't read what you picked" : sendPaths(files.map { ($0.path, $0.lastPathComponent) })
    if !files.isEmpty, files.count < picked {
      message += ". \(picked - files.count) couldn't be read"
    }
    pickerResult?(message)
    pickerResult = nil
  }

  private func place(path: String, name: String) {
    let dest = documentsTawam()
    path.withCString { src in
      name.withCString { n in
        dest.path.withCString { d in
          if let placed = tawam_ios_place_received(src, n, d) {
            tawam_ios_free_string(placed)
          }
        }
      }
    }
  }

  private func holdBackground() {
    guard backgroundTask == .invalid else { return }
    backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "tawam-transfer") { [weak self] in
      self?.releaseBackground()
    }
  }

  private func releaseBackground() {
    guard backgroundTask != .invalid else { return }
    UIApplication.shared.endBackgroundTask(backgroundTask)
    backgroundTask = .invalid
  }
}
