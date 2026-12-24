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
    let desktopId: String
    let desktop: String
  }

  private var backgroundTask = UIBackgroundTaskIdentifier.invalid
  /// Transfers that haven't ended, and whose desktop each is with.
  private var active: [String: String] = [:]
  /// Those of them that go to a desktop.
  private var sending = Set<String>()
  /// Sends being got ready, or not heard of from the core yet.
  private var preparing = 0
  private var pickerResult: ((String) -> Void)?
  /// The desktop picked for what's being picked.
  private var pickerDesktop = ""
  /// A question about the share queue is up.
  private var question: AlertWindow?
  /// Items the user put off choosing for.
  private var postponed = Set<String>()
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
    var found: [(path: String, name: String, from: String)] = []
    for case let url as URL in walker where !url.lastPathComponent.hasSuffix(".tawam-part") {
      var isDir: ObjCBool = false
      guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), !isDir.boolValue
      else { continue }
      // By depth: the paths may differ in /private.
      var parts = Array(url.pathComponents.suffix(walker.level))
      // Each desktop's files come into a folder named by its ID.
      var from = ""
      if parts.count > 1, parts[0].count == 64, parts[0].allSatisfy(\.isHexDigit) {
        from = parts.removeFirst()
      }
      found.append((url.path, parts.joined(separator: "/"), from))
    }
    for file in found {
      place(
        path: file.path, name: file.name,
        from: file.from, desktop: PairedDesktop.with(id: file.from)?.name ?? "")
    }
  }

  private static let notPaired = "That desktop isn't paired any more"

  func pickAndSend(
    to desktop: String, from presenter: UIViewController, done: @escaping (String) -> Void
  ) {
    guard PairedDesktop.with(id: desktop) != nil else { return done(Self.notPaired) }
    remember(desktop)
    pickerDesktop = desktop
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

  /// The one `lastDesktop` answers.
  func remember(_ desktop: String) {
    if let container = ShareQueue.container() {
      ShareQueue.setLastDesktop(desktop, container: container)
    }
  }

  /// True when the core took the files. They must stay on disk until the
  /// transfer ends: the core opens them again on resume.
  func sendOwned(_ files: [(path: String, name: String)], to desktop: String) -> Bool {
    guard !files.isEmpty else { return false }
    let cPaths = files.map { $0.path.withCString { strdup($0) } }
    let cNames = files.map { $0.name.withCString { strdup($0) } }
    defer {
      cPaths.forEach { free($0) }
      cNames.forEach { free($0) }
    }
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

  private func sendPaths(_ files: [(path: String, name: String)], to id: String) -> String {
    guard !files.isEmpty else { return "Nothing to send" }
    let sent = sendOwned(files, to: id)
    if !sent {
      for file in files {
        try? FileManager.default.removeItem(
          at: URL(fileURLWithPath: file.path).deletingLastPathComponent())
      }
    }
    guard let desktop = PairedDesktop.with(id: id) else { return Self.notPaired }
    if !sent { return "Couldn't send that to \(desktop.name)" }
    return desktop.connected ? "Sending" : "Will send when \(desktop.name) is back"
  }

  func cancel(_ id: String) {
    id.withCString { tawam_ios_cancel_transfer($0) }
  }

  func onTransfer(_ t: Transfer) {
    if t.state == "active" {
      if active.updateValue(t.desktopId, forKey: t.id) == nil {
        if !t.incoming {
          sending.insert(t.id)
          preparing = max(0, preparing - 1)
        }
        holdWhileNeeded(PairedDesktop.all())
      }
    } else {
      active[t.id] = nil
      holdWhileNeeded(PairedDesktop.all())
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
      "desktopId": t.desktopId,
      "desktop": t.desktop,
    ])
  }

  func desktopsChanged(_ desktops: [PairedDesktop]) {
    // The core drops an unpaired desktop's transfers without a last word.
    let paired = Set(desktops.map(\.id))
    let dropped = active.filter { !paired.contains($0.value) }.map(\.key)
    for id in dropped {
      active[id] = nil
      sending.remove(id)
    }
    if !dropped.isEmpty { sweepOutgoing() }
    holdWhileNeeded(desktops)
  }

  /// Time in the background is only worth asking for while something is left
  /// for a desktop that's there.
  static func needsBackground(active: [String: String], desktops: [PairedDesktop]) -> Bool {
    let connected = Set(desktops.filter(\.connected).map(\.id))
    return active.values.contains(where: connected.contains)
  }

  private func holdWhileNeeded(_ desktops: [PairedDesktop]) {
    if Self.needsBackground(active: active, desktops: desktops) {
      holdBackground()
    } else {
      releaseBackground()
    }
  }

  func onSaved(id: String, path: String, name: String, desktopId: String, desktop: String) {
    place(path: path, name: name, from: desktopId, desktop: desktop)
  }

  /// Drains the share-extension queue. Items leave it only once the core has
  /// them, or the user is told they won't go.
  func drainShareQueue() {
    guard TawamRuntime.shared.started, let container = ShareQueue.container() else { return }
    ShareQueue.sweepStaging(container: container)
    let desktops = PairedDesktop.all()
    let paired = desktops.map(\.id)
    var undecided: [ShareQueue.Item] = []
    var gone: [ShareQueue.Item] = []
    for item in ShareQueue.pending(container: container) {
      if ShareQueue.alreadyDrained(item.id, container: container) {
        ShareQueue.remove(item, container: container)
        continue
      }
      switch ShareQueue.route(item, paired: paired) {
      case .desktop(let id):
        if drain(item, to: id, container) { ShareQueue.remove(item, container: container) }
      case .everyDesktop:
        if sendText(item, container) { ShareQueue.remove(item, container: container) }
      case .ask: if !postponed.contains(item.id) { undecided.append(item) }
      case .gone: gone.append(item)
      case .wait: break
      }
    }
    // In the background the rest waits: there's nobody to tell or ask.
    guard question == nil, UIApplication.shared.applicationState == .active else { return }
    if !gone.isEmpty {
      tellGone(gone, container)
    } else if !undecided.isEmpty {
      ask(about: undecided, desktops: desktops, container)
    }
  }

  private func tellGone(_ items: [ShareQueue.Item], _ container: URL) {
    let alert = UIAlertController(
      title: "Not sent",
      message: "\(Self.describe(items)) was for a desktop that isn't paired any more.",
      preferredStyle: .alert)
    alert.addAction(UIAlertAction(title: "OK", style: .default) { _ in
      for item in items { ShareQueue.remove(item, container: container) }
      self.answered()
    })
    question = AlertWindow(alert)
  }

  /// For what a version before this one left without a desktop, or what was
  /// shared before the extension could list them.
  private func ask(
    about items: [ShareQueue.Item], desktops: [PairedDesktop], _ container: URL
  ) {
    let alert = UIAlertController(
      title: "Send to which desktop?",
      message: "\(Self.describe(items)) is waiting to be sent.",
      preferredStyle: .alert)
    let offered = ShareQueue.ordered(
      desktops.map { ShareQueue.Desktop(id: $0.id, name: $0.name) },
      last: ShareQueue.lastDesktop(container: container),
      connected: Set(desktops.filter(\.connected).map(\.id)))
    for desktop in offered {
      alert.addAction(UIAlertAction(title: desktop.name, style: .default) { _ in
        for item in items { ShareQueue.assign(desktop.id, to: item, container: container) }
        self.remember(desktop.id)
        self.answered()
      })
    }
    alert.addAction(UIAlertAction(title: "Don't send", style: .destructive) { _ in
      for item in items { ShareQueue.remove(item, container: container) }
      self.answered()
    })
    // Kept, and asked again the next time the app comes to the front.
    alert.addAction(UIAlertAction(title: "Not now", style: .cancel) { _ in
      self.postponed.formUnion(items.map(\.id))
      self.answered()
    })
    question = AlertWindow(alert)
  }

  /// The app came to the front.
  func askAgain() {
    postponed = []
  }

  private func answered() {
    question?.close()
    question = nil
    drainShareQueue()
  }

  private static func describe(_ items: [ShareQueue.Item]) -> String {
    if items.count > 1 { return "What you shared (\(items.count) items)" }
    return items[0].kind == .file ? "“\(items[0].name)”" : "A link you shared"
  }

  /// Whether the core took it.
  private func drain(_ item: ShareQueue.Item, to desktop: String, _ container: URL) -> Bool {
    if item.kind == .file {
      // The same volume, so this is a clone, not a second copy.
      guard let dest = try? newOutgoing(name: (item.name as NSString).lastPathComponent),
        (try? FileManager.default.copyItem(
          at: ShareQueue.payloadURL(for: item, container: container), to: dest)) != nil
      else { return false }
      if sendOwned([(dest.path, item.name)], to: desktop) { return true }
      try? FileManager.default.removeItem(at: dest.deletingLastPathComponent())
      return false
    }
    guard let data = ShareQueue.payloadData(for: item, container: container),
      let text = String(data: data, encoding: .utf8)
    else { return true }
    switch PhoneLinks.shared.send(text, to: desktop) {
    case 0, 1: return true
    case 2: return sendText(item, container)  // not a link after all
    default: return false
    }
  }

  /// To every desktop's clipboard. Whether it's done with.
  private func sendText(_ item: ShareQueue.Item, _ container: URL) -> Bool {
    guard let data = ShareQueue.payloadData(for: item, container: container),
      let text = String(data: data, encoding: .utf8)
    else { return true }
    // The core keeps waiting text only in memory, and only the last one, so it
    // stays here until the desktops that are there have answered.
    guard TawamRuntime.shared.readyForAll else { return false }
    // Sent, or skipped for good (empty or too large).
    return (0...2).contains(text.withCString { tawam_ios_send_clipboard_text($0) })
  }

  /// The newest first.
  func receivedFiles() -> [[String: String]] {
    let dir = documentsTawam()
    guard let walker = FileManager.default.enumerator(atPath: dir.path) else { return [] }
    let senders = Self.senders()
    var out: [(Date, [String: String])] = []
    for case let relative as String in walker {
      let url = dir.appendingPathComponent(relative)
      var isDir: ObjCBool = false
      FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir)
      if isDir.boolValue { continue }
      let made =
        (try? FileManager.default.attributesOfItem(atPath: url.path)[.creationDate] as? Date)
        ?? .distantPast
      var file = ["path": url.path, "name": url.lastPathComponent]
      if let from = senders[relative], from.count == 2 {
        file["desktopId"] = from[0]
        file["desktop"] = from[1]
      }
      out.append((made, file))
    }
    return out.sorted { $0.0 > $1.0 }.prefix(50).map(\.1)
  }

  /// Which desktop each received file came from, by its path under
  /// Documents/Tawam: [ID, name].
  private static let sendersKey = "receivedFrom"

  private static func senders() -> [String: [String]] {
    UserDefaults.standard.dictionary(forKey: sendersKey) as? [String: [String]] ?? [:]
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
      ? "Couldn't read what you picked"
      : sendPaths(files.map { ($0.path, $0.lastPathComponent) }, to: pickerDesktop)
    if !files.isEmpty, files.count < picked {
      message += ". \(picked - files.count) couldn't be read"
    }
    pickerResult?(message)
    pickerResult = nil
  }

  private func place(path: String, name: String, from id: String, desktop: String) {
    let dest = documentsTawam()
    path.withCString { src in
      name.withCString { n in
        dest.path.withCString { d in
          guard let placed = tawam_ios_place_received(src, n, d) else { return }
          let relative = String(String(cString: placed).dropFirst(dest.path.count + 1))
          tawam_ios_free_string(placed)
          guard !id.isEmpty else { return }
          // Files the user has removed since are forgotten here.
          var senders = Self.senders().filter {
            FileManager.default.fileExists(atPath: dest.appendingPathComponent($0.key).path)
          }
          senders[relative] = [id, desktop]
          UserDefaults.standard.set(senders, forKey: Self.sendersKey)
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
