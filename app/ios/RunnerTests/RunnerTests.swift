import XCTest

@testable import Runner

final class RunnerTests: XCTestCase {
  var container: URL!

  override func setUp() {
    super.setUp()
    container = FileManager.default.temporaryDirectory
      .appendingPathComponent("share-queue-\(UUID().uuidString)", isDirectory: true)
    try? FileManager.default.createDirectory(at: container, withIntermediateDirectories: true)
  }

  override func tearDown() {
    try? FileManager.default.removeItem(at: container)
    super.tearDown()
  }

  func testEnqueueFileIsAtomicAndLists() throws {
    let source = container.appendingPathComponent("src.txt")
    try Data("hello".utf8).write(to: source)
    let item = try ShareQueue.enqueueFile(
      from: source, name: "src.txt", size: 5, container: container)
    let pending = ShareQueue.pending(container: container)
    XCTAssertEqual(pending, [item])
    XCTAssertEqual(
      try Data(contentsOf: ShareQueue.payloadURL(for: item, container: container)),
      Data("hello".utf8))
    let staging = container.appendingPathComponent("staging")
    let leftovers = (try? FileManager.default.contentsOfDirectory(atPath: staging.path)) ?? []
    XCTAssertTrue(leftovers.isEmpty)
  }

  func testOversizedTextIsRefused() {
    let big = String(repeating: "a", count: ShareQueue.maxText + 1)
    XCTAssertThrowsError(
      try ShareQueue.enqueueText(big, kind: .text, container: container)
    ) { error in
      XCTAssertEqual(error as? ShareQueue.QueueError, .tooBig)
    }
    XCTAssertTrue(ShareQueue.pending(container: container).isEmpty)
  }

  func testDrainRemovesOnlyAfterMarked() throws {
    let item = try ShareQueue.enqueueText(
      "https://example.com", kind: .link, container: container)
    XCTAssertEqual(ShareQueue.pending(container: container).count, 1)
    ShareQueue.remove(item, container: container)
    XCTAssertTrue(ShareQueue.pending(container: container).isEmpty)
    XCTAssertTrue(ShareQueue.alreadyDrained(item.id, container: container))
  }

  func testOnlyOldLeftoversAreSwept() throws {
    let staging = container.appendingPathComponent("staging", isDirectory: true)
    let half = staging.appendingPathComponent("half", isDirectory: true)
    try FileManager.default.createDirectory(at: half, withIntermediateDirectories: true)
    try Data("x".utf8).write(to: half.appendingPathComponent("payload"))
    XCTAssertTrue(ShareQueue.pending(container: container).isEmpty)
    ShareQueue.sweepStaging(container: container)
    XCTAssertTrue(FileManager.default.fileExists(atPath: half.path), "may still be copying")
    ShareQueue.sweepStaging(
      container: container, now: Date().addingTimeInterval(ShareQueue.stagingLife + 60))
    XCTAssertFalse(FileManager.default.fileExists(atPath: half.path))
  }

  func testManyFilesAtOnceAllArrive() throws {
    let count = 40
    let bytes = Data(repeating: 7, count: 2_000_000)
    let source = container.appendingPathComponent("big.bin")
    try bytes.write(to: source)
    let failures = NSMutableArray()
    let lock = NSLock()
    DispatchQueue.concurrentPerform(iterations: count) { i in
      do {
        _ = try ShareQueue.enqueueFile(
          from: source, name: "big-\(i).bin", size: 0, container: container)
      } catch {
        lock.lock()
        failures.add("\(error)")
        lock.unlock()
      }
    }
    XCTAssertEqual(failures.count, 0)
    let items = ShareQueue.pending(container: container)
    XCTAssertEqual(items.count, count)
    XCTAssertTrue(items.allSatisfy { $0.size == Int64(bytes.count) })
  }

  func testOldestFirst() throws {
    let names = try (0..<5).map { i -> String in
      Thread.sleep(forTimeInterval: 0.005)
      return try ShareQueue.enqueueText("note \(i)", kind: .text, container: container).id
    }
    XCTAssertEqual(ShareQueue.pending(container: container).map(\.id), names)
  }

  func testWhatWasShared() {
    XCTAssertEqual(ShareQueue.kind(of: ["public.url"], name: nil), .link)
    XCTAssertEqual(ShareQueue.kind(of: ["public.url", "public.plain-text"], name: "A page"), .link)
    XCTAssertEqual(ShareQueue.kind(of: ["public.utf8-plain-text"], name: nil), .text)
    XCTAssertEqual(ShareQueue.kind(of: ["public.plain-text"], name: "notes.txt"), .file)
    XCTAssertEqual(ShareQueue.kind(of: ["public.file-url"], name: nil), .file)
    XCTAssertEqual(ShareQueue.kind(of: ["public.jpeg"], name: "IMG_1"), .file)
    XCTAssertEqual(ShareQueue.kind(of: ["com.adobe.pdf", "public.file-url"], name: nil), .file)
  }

  func testImageKinds() {
    XCTAssertEqual(PhoneClipboard.imageMime(Data([0x89, 0x50, 0x4E, 0x47, 0])), "image/png")
    XCTAssertEqual(PhoneClipboard.imageMime(Data([0xFF, 0xD8, 0xFF, 0xE0])), "image/jpeg")
    XCTAssertEqual(PhoneClipboard.imageMime(Data("RIFF0000WEBP".utf8)), "image/webp")
    XCTAssertNil(PhoneClipboard.imageMime(Data("....ftypheic".utf8)))
    XCTAssertNil(PhoneClipboard.imageMime(Data()))
  }

  func testDuplicateDrainIsHarmless() throws {
    let item = try ShareQueue.enqueueText("note", kind: .text, container: container)
    ShareQueue.remove(item, container: container)
    ShareQueue.remove(item, container: container)
    XCTAssertTrue(ShareQueue.alreadyDrained(item.id, container: container))
  }

  // MARK: - several desktops

  private let a = String(repeating: "a", count: 64)
  private let b = String(repeating: "b", count: 64)

  private func only() throws -> ShareQueue.Item {
    try XCTUnwrap(ShareQueue.pending(container: container).first)
  }

  func testAPickIsKeptWithTheItem() throws {
    _ = try ShareQueue.enqueueText(
      "https://example.com", kind: .link, desktop: b, container: container)
    XCTAssertEqual(try only().desktop, b)
    XCTAssertEqual(ShareQueue.route(try only(), paired: [a, b]), .desktop(b))
    XCTAssertEqual(ShareQueue.route(try only(), paired: [b]), .desktop(b))
  }

  func testUnpairedMeanwhileGoesNowhere() throws {
    _ = try ShareQueue.enqueueText(
      "https://example.com", kind: .link, desktop: b, container: container)
    XCTAssertEqual(ShareQueue.route(try only(), paired: [a]), .gone)
    XCTAssertEqual(ShareQueue.route(try only(), paired: []), .gone)
    // Not an ID at all: never read as some other desktop.
    var odd = try only()
    odd.desktop = "../\(a)"
    XCTAssertEqual(ShareQueue.route(odd, paired: [a]), .gone)
  }

  func testAnItemFromTheVersionBeforeGoesOnlyWithoutAChoice() throws {
    let dir = container.appendingPathComponent("queue/old", isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    try Data(#"{"id":"old","kind":"file","name":"a.txt","size":1}"#.utf8)
      .write(to: dir.appendingPathComponent("meta.json"))
    XCTAssertNil(try only().desktop)
    XCTAssertEqual(ShareQueue.route(try only(), paired: []), .wait)
    XCTAssertEqual(ShareQueue.route(try only(), paired: [a]), .desktop(a))
    XCTAssertEqual(ShareQueue.route(try only(), paired: [a, b]), .ask)
    ShareQueue.assign(b, to: try only(), container: container)
    XCTAssertEqual(ShareQueue.route(try only(), paired: [a, b]), .desktop(b))
  }

  func testTextGoesToEveryDesktopUnasked() throws {
    _ = try ShareQueue.enqueueText("note", kind: .text, desktop: a, container: container)
    XCTAssertNil(try only().desktop)
    XCTAssertEqual(ShareQueue.route(try only(), paired: []), .wait)
    XCTAssertEqual(ShareQueue.route(try only(), paired: [a, b]), .everyDesktop)
  }

  func testAHalfWrittenItemIsNotThere() throws {
    for folder in ["staging/x", "queue/y"] {
      let dir = container.appendingPathComponent(folder, isDirectory: true)
      try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
      try Data("half".utf8).write(to: dir.appendingPathComponent("payload"))
    }
    let cut = container.appendingPathComponent("queue/y/meta.json")
    try Data(#"{"id":"y","ki"#.utf8).write(to: cut)
    XCTAssertTrue(ShareQueue.pending(container: container).isEmpty)
  }

  func testTheListFollowsThePairing() {
    let desktops = [
      ShareQueue.Desktop(id: a, name: "Desk"), ShareQueue.Desktop(id: b, name: "Laptop"),
    ]
    ShareQueue.publish(desktops, container: container)
    XCTAssertEqual(ShareQueue.published(container: container), desktops)
    ShareQueue.setLastDesktop(b, container: container)
    ShareQueue.publish([desktops[0]], container: container)
    XCTAssertEqual(ShareQueue.published(container: container), [desktops[0]])
    XCTAssertNil(ShareQueue.lastDesktop(container: container), "unpaired")
    ShareQueue.publish([], container: container)
    XCTAssertTrue(
      (try? FileManager.default.contentsOfDirectory(atPath: container.path))?.isEmpty == true)
  }

  func testChooserOrder() {
    let desktops = ["one", "two", "three", "four"].map {
      ShareQueue.Desktop(id: $0, name: $0)
    }
    let ids = { (last: String?, connected: Set<String>) in
      ShareQueue.ordered(desktops, last: last, connected: connected).map(\.id)
    }
    XCTAssertEqual(ids(nil, []), ["one", "two", "three", "four"])
    XCTAssertEqual(ids("three", []), ["three", "one", "two", "four"])
    XCTAssertEqual(ids("three", ["four", "two"]), ["two", "four", "three", "one"])
    XCTAssertEqual(ids("gone", ["four"]), ["four", "one", "two", "three"])
  }

  func testEachDesktopIsWaitedForByItself() {
    var count: [String: UInt64] = [a: 5, b: 9]
    let heard = { (id: String) in count[id] ?? 0 }
    let one = PairedDesktop(id: a, name: "Desk", connected: true)
    let two = PairedDesktop(id: b, name: "Laptop", connected: true)
    let away = PairedDesktop(id: b, name: "Laptop", connected: false)
    var answers = DesktopAnswers()
    answers.cameToFront([one, two], heard: heard)
    XCTAssertFalse(answers.readyForAll([one, two], heard: heard))
    count[a] = 6
    XCTAssertTrue(answers.answered(one, heard: heard))
    XCTAssertFalse(answers.answered(two, heard: heard), "A's answer isn't B's")
    XCTAssertFalse(answers.readyForAll([one, two], heard: heard))
    XCTAssertTrue(answers.readyForAll([one, away], heard: heard))
    count[b] = 10
    XCTAssertTrue(answers.readyForAll([one, two], heard: heard))
    XCTAssertFalse(answers.readyForAll([away], heard: heard), "nobody there")
  }

  func testBackgroundTimeOnlyForAConnectedDesktop() {
    let desktops = [
      PairedDesktop(id: a, name: "Desk", connected: true),
      PairedDesktop(id: b, name: "Laptop", connected: false),
    ]
    XCTAssertFalse(PhoneFiles.needsBackground(active: [:], desktops: desktops))
    XCTAssertFalse(PhoneFiles.needsBackground(active: ["t": b], desktops: desktops))
    XCTAssertTrue(PhoneFiles.needsBackground(active: ["t": b, "u": a], desktops: desktops))
    XCTAssertFalse(PhoneFiles.needsBackground(active: ["t": "gone"], desktops: desktops))
  }
}
