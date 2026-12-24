import Foundation
import UniformTypeIdentifiers

/// App Group queue the share extension writes and the app drains. The
/// extension never gets the device key and never opens a connection.
enum ShareQueue {
  static let groupId = "group.app.tawam.mobile"
  static let maxFiles = 1000
  static let maxText = 256 * 1024
  static let maxImage = 32 * 1024 * 1024
  static let copyChunk = 256 * 1024
  static let stagingLife: TimeInterval = 24 * 60 * 60

  enum Kind: String, Codable {
    case file, text, link
  }

  struct Item: Codable, Equatable {
    var id: String
    var kind: Kind
    var name: String
    var size: Int64
    /// The ID of the desktop picked for it. None for text, which goes to
    /// every desktop, and for items left by a version before this one.
    var desktop: String?
  }

  /// A paired desktop as the app lists it for the extension.
  struct Desktop: Codable, Equatable {
    var id: String
    var name: String
  }

  /// Where a waiting item goes.
  enum Route: Equatable {
    case desktop(String)
    case everyDesktop
    /// The user has to pick.
    case ask
    /// Its desktop isn't paired any more.
    case gone
    case wait
  }

  /// `paired` holds the IDs paired now. An item's own ID is only data from
  /// the App Group: it counts only if it's one of them.
  static func route(_ item: Item, paired: [String]) -> Route {
    if item.kind == .text { return paired.isEmpty ? .wait : .everyDesktop }
    if let chosen = item.desktop { return paired.contains(chosen) ? .desktop(chosen) : .gone }
    if paired.count > 1 { return .ask }
    return paired.first.map(Route.desktop) ?? .wait
  }

  enum QueueError: Error, Equatable {
    case noContainer
    case tooMany
    case tooBig
    case unreadable
    case writeFailed
  }

  /// What a shared item is, from the types it comes as. Links and text count
  /// as files to iOS too, so look for those first, except in a real file,
  /// which has a file URL or a name.
  static func kind(of types: [String], name: String?) -> Kind {
    let types = types.compactMap { UTType($0) }
    if types.contains(where: { $0.conforms(to: .fileURL) }) { return .file }
    if types.contains(where: { $0.conforms(to: .url) }) { return .link }
    if name == nil, types.contains(where: { $0.conforms(to: .plainText) }) { return .text }
    return .file
  }

  /// The App Group folder, or `override` in tests.
  static func container(override: URL? = nil) -> URL? {
    if let override { return override }
    return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: groupId)
  }

  /// Queues a file by streaming `from` into the container. Atomic: the item
  /// appears only once the copy and its metadata are both in place.
  static func enqueueFile(
    from source: URL,
    name: String,
    size: Int64,
    desktop: String? = nil,
    container: URL
  ) throws -> Item {
    try ensureSpace(container: container, adding: 1)
    let id = newId()
    let staging = stagingDir(container).appendingPathComponent(id, isDirectory: true)
    try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
    let payload = staging.appendingPathComponent("payload")
    do {
      try streamCopy(from: source, to: payload)
      let written =
        (try? FileManager.default.attributesOfItem(atPath: payload.path)[.size] as? Int64) ?? size
      let item = Item(id: id, kind: .file, name: name, size: written, desktop: desktop)
      try writeMeta(item, in: staging)
      try commit(staging: staging, id: id, container: container)
      return item
    } catch {
      try? FileManager.default.removeItem(at: staging)
      throw error is QueueError ? error : QueueError.writeFailed
    }
  }

  /// Queues text or a link. Size is checked before anything is written.
  static func enqueueText(
    _ text: String, kind: Kind, desktop: String? = nil, container: URL
  ) throws -> Item {
    let data = Data(text.utf8)
    if data.count > maxText { throw QueueError.tooBig }
    try ensureSpace(container: container, adding: 1)
    let id = newId()
    let staging = stagingDir(container).appendingPathComponent(id, isDirectory: true)
    try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
    do {
      try data.write(to: staging.appendingPathComponent("payload"), options: .atomic)
      let item = Item(
        id: id, kind: kind, name: kind == .link ? "link" : "text", size: Int64(data.count),
        desktop: kind == .link ? desktop : nil)
      try writeMeta(item, in: staging)
      try commit(staging: staging, id: id, container: container)
      return item
    } catch {
      try? FileManager.default.removeItem(at: staging)
      throw error is QueueError ? error : QueueError.writeFailed
    }
  }

  /// Keeps the pick made for an item that came without one.
  static func assign(_ desktop: String, to item: Item, container: URL) {
    var item = item
    item.desktop = desktop
    try? writeMeta(item, in: queueDir(container).appendingPathComponent(item.id))
  }

  /// Keeps the paired desktops where the extension can list them.
  static func publish(_ desktops: [Desktop], container: URL) {
    let url = desktopsURL(container)
    if desktops.isEmpty {
      try? FileManager.default.removeItem(at: url)
    } else if desktops != published(container: container),
      let data = try? JSONEncoder().encode(desktops)
    {
      try? data.write(to: url, options: .atomic)
    }
    if let last = lastDesktop(container: container), !desktops.contains(where: { $0.id == last }) {
      try? FileManager.default.removeItem(at: lastURL(container))
    }
  }

  static func published(container: URL) -> [Desktop] {
    guard let data = try? Data(contentsOf: desktopsURL(container)) else { return [] }
    return (try? JSONDecoder().decode([Desktop].self, from: data)) ?? []
  }

  /// The desktop last picked for files or links, by the app or the extension.
  static func lastDesktop(container: URL) -> String? {
    (try? Data(contentsOf: lastURL(container))).flatMap { String(data: $0, encoding: .utf8) }
  }

  static func setLastDesktop(_ id: String, container: URL) {
    try? Data(id.utf8).write(to: lastURL(container), options: .atomic)
  }

  /// The order to offer desktops in: those connected (only the app knows),
  /// then the rest; in each, the last one picked first, then as paired.
  static func ordered(
    _ desktops: [Desktop], last: String?, connected: Set<String> = []
  ) -> [Desktop] {
    let rank = { (d: Desktop) in (connected.contains(d.id) ? 0 : 2) + (d.id == last ? 0 : 1) }
    return desktops.enumerated()
      .sorted { (rank($0.element), $0.offset) < (rank($1.element), $1.offset) }
      .map(\.element)
  }

  /// Ready items, oldest first.
  static func pending(container: URL) -> [Item] {
    let queue = queueDir(container)
    let ids = (try? FileManager.default.contentsOfDirectory(atPath: queue.path)) ?? []
    return ids.compactMap { id -> Item? in
      let meta = queue.appendingPathComponent(id).appendingPathComponent("meta.json")
      guard let data = try? Data(contentsOf: meta) else { return nil }
      return try? JSONDecoder().decode(Item.self, from: data)
    }
    .sorted { $0.id < $1.id }
  }

  static func payloadURL(for item: Item, container: URL) -> URL {
    queueDir(container).appendingPathComponent(item.id).appendingPathComponent("payload")
  }

  /// Removes an item the core now owns. Missing is fine (already drained).
  /// Remembered first: dying in between must not send it twice.
  static func remove(_ item: Item, container: URL) {
    rememberDrained(item.id, container: container)
    let dir = queueDir(container).appendingPathComponent(item.id)
    try? FileManager.default.removeItem(at: dir)
  }

  /// True if this id was already handed to the core (crash between send and
  /// delete, or the share ran twice).
  static func alreadyDrained(_ id: String, container: URL) -> Bool {
    drainedIds(container).contains(id)
  }

  static func payloadData(for item: Item, container: URL) -> Data? {
    try? Data(contentsOf: payloadURL(for: item, container: container))
  }

  // MARK: - internals

  private static func queueDir(_ container: URL) -> URL {
    container.appendingPathComponent("queue", isDirectory: true)
  }

  private static func stagingDir(_ container: URL) -> URL {
    container.appendingPathComponent("staging", isDirectory: true)
  }

  private static func desktopsURL(_ container: URL) -> URL {
    container.appendingPathComponent("desktops.json")
  }

  private static func lastURL(_ container: URL) -> URL {
    container.appendingPathComponent("last-desktop")
  }

  private static func drainedURL(_ container: URL) -> URL {
    container.appendingPathComponent("drained.json")
  }

  private static func ensureSpace(container: URL, adding: Int) throws {
    try FileManager.default.createDirectory(at: queueDir(container), withIntermediateDirectories: true)
    try FileManager.default.createDirectory(at: stagingDir(container), withIntermediateDirectories: true)
    if pending(container: container).count + adding > maxFiles { throw QueueError.tooMany }
  }

  private static func writeMeta(_ item: Item, in dir: URL) throws {
    let data = try JSONEncoder().encode(item)
    try data.write(to: dir.appendingPathComponent("meta.json"), options: .atomic)
  }

  private static func commit(staging: URL, id: String, container: URL) throws {
    let dest = queueDir(container).appendingPathComponent(id, isDirectory: true)
    if FileManager.default.fileExists(atPath: dest.path) {
      try FileManager.default.removeItem(at: dest)
    }
    try FileManager.default.moveItem(at: staging, to: dest)
  }

  /// Copies in chunks so a large file never sits in the extension's memory.
  static func streamCopy(from source: URL, to dest: URL) throws {
    guard let input = try? FileHandle(forReadingFrom: source) else { throw QueueError.unreadable }
    FileManager.default.createFile(atPath: dest.path, contents: nil)
    guard let output = try? FileHandle(forWritingTo: dest) else { throw QueueError.writeFailed }
    defer {
      try? input.close()
      try? output.close()
    }
    var done = false
    while !done {
      // Each chunk is freed here: read ones would otherwise pile up until
      // the whole file is copied, past what an extension may use.
      try autoreleasepool {
        let chunk = try input.read(upToCount: copyChunk) ?? Data()
        done = chunk.isEmpty
        if !done { try output.write(contentsOf: chunk) }
      }
    }
  }

  /// Drops copies a killed extension left behind. Only old ones: another
  /// share may be copying right now.
  static func sweepStaging(container: URL, now: Date = Date()) {
    let leftovers =
      (try? FileManager.default.contentsOfDirectory(
        at: stagingDir(container), includingPropertiesForKeys: nil)) ?? []
    for url in leftovers {
      let made =
        (try? FileManager.default.attributesOfItem(atPath: url.path)[.creationDate] as? Date) ?? now
      if now.timeIntervalSince(made) > stagingLife {
        try? FileManager.default.removeItem(at: url)
      }
    }
  }

  /// Sorts by when it was shared.
  private static func newId() -> String {
    String(format: "%014.0f-", Date().timeIntervalSince1970 * 1000) + UUID().uuidString
  }

  private static func drainedIds(_ container: URL) -> Set<String> {
    guard let data = try? Data(contentsOf: drainedURL(container)),
      let ids = try? JSONDecoder().decode([String].self, from: data)
    else { return [] }
    return Set(ids)
  }

  private static func rememberDrained(_ id: String, container: URL) {
    var ids = Array(drainedIds(container))
    ids.append(id)
    if ids.count > 200 { ids = Array(ids.suffix(200)) }
    if let data = try? JSONEncoder().encode(ids) {
      try? data.write(to: drainedURL(container), options: .atomic)
    }
  }
}
