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
      let item = Item(id: id, kind: .file, name: name, size: written)
      try writeMeta(item, in: staging)
      try commit(staging: staging, id: id, container: container)
      return item
    } catch {
      try? FileManager.default.removeItem(at: staging)
      throw error is QueueError ? error : QueueError.writeFailed
    }
  }

  /// Queues text or a link. Size is checked before anything is written.
  static func enqueueText(_ text: String, kind: Kind, container: URL) throws -> Item {
    let data = Data(text.utf8)
    if data.count > maxText { throw QueueError.tooBig }
    try ensureSpace(container: container, adding: 1)
    let id = newId()
    let staging = stagingDir(container).appendingPathComponent(id, isDirectory: true)
    try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
    do {
      try data.write(to: staging.appendingPathComponent("payload"), options: .atomic)
      let item = Item(id: id, kind: kind, name: kind == .link ? "link" : "text", size: Int64(data.count))
      try writeMeta(item, in: staging)
      try commit(staging: staging, id: id, container: container)
      return item
    } catch {
      try? FileManager.default.removeItem(at: staging)
      throw error is QueueError ? error : QueueError.writeFailed
    }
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
    while true {
      let chunk = try input.read(upToCount: copyChunk) ?? Data()
      if chunk.isEmpty { break }
      try output.write(contentsOf: chunk)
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
