import AudioToolbox
import CoreMedia
import CoreVideo
import ImageIO
import Security
import XCTest

@testable import Runner

final class ScreenShareTests: XCTestCase {
  /// A service of the tests' own, in the real shared group, wiped after.
  private let keychain = ScreenKeychain(
    group: ScreenKeychain.shared.group, service: "app.tawam.mobile.screen.test", account: "record")

  override func tearDown() {
    keychain.wipe()
    super.tearDown()
  }

  private func recordJSON(expiresAtMs: Int64 = ScreenRecord.nowMs() + 60_000) -> Data {
    let json = """
      {"v":1,"session_id":"\(String(repeating: "ab", count: 16))",\
      "desktop_id":"\(String(repeating: "cd", count: 32))","address":"192.168.1.20:47931",\
      "cert":"3082","key":"3041","expires_at_ms":\(expiresAtMs),"max_size":1920,"sound":true}
      """
    return Data(json.utf8)
  }

  // The record.

  func testRecordParsesTheCoresJSON() throws {
    let record = try XCTUnwrap(ScreenRecord.parse(recordJSON(expiresAtMs: 5)))
    XCTAssertEqual(record.address, "192.168.1.20:47931")
    XCTAssertEqual(ScreenRecord.bytes(record.sessionId)?.count, 16)
    XCTAssertEqual(ScreenRecord.bytes(record.cert), Data([0x30, 0x82]))
    XCTAssertEqual(record.maxSize, 1920)
    XCTAssertTrue(record.sound)
    XCTAssertTrue(record.expired(nowMs: 5))
    XCTAssertFalse(record.expired(nowMs: 4))
  }

  func testBrokenRecordsAreRefused() {
    let good = String(decoding: recordJSON(), as: UTF8.self)
    for broken in [
      good.replacingOccurrences(of: "\"v\":1", with: "\"v\":2"),
      good.replacingOccurrences(of: "\"cert\":\"3082\"", with: "\"cert\":\"30x2\""),
      good.replacingOccurrences(of: "\"max_size\":1920", with: "\"max_size\":0"),
      good.replacingOccurrences(of: String(repeating: "ab", count: 16), with: "abab"),
      "{}", "",
    ] {
      XCTAssertNil(ScreenRecord.parse(Data(broken.utf8)), broken)
    }
  }

  func testRecordIsReadOnceAndDeleted() throws {
    try keychain.save(recordJSON())
    XCTAssertTrue(keychain.waiting)
    guard case .record(let record) = keychain.take() else { return XCTFail("no record") }
    XCTAssertEqual(record.maxSize, 1920)
    XCTAssertFalse(keychain.waiting)
    XCTAssertEqual(keychain.take(), .none)
  }

  func testExpiredRecordIsDeletedToo() throws {
    try keychain.save(recordJSON(expiresAtMs: 1000))
    XCTAssertEqual(keychain.take(nowMs: 1000), .expired)
    XCTAssertFalse(keychain.waiting)
  }

  func testBrokenRecordIsDeleted() throws {
    try keychain.save(Data("not json".utf8))
    XCTAssertEqual(keychain.take(), .broken)
    XCTAssertFalse(keychain.waiting)
  }

  func testSaveReplacesAndWipeClears() throws {
    try keychain.save(recordJSON(expiresAtMs: 1))
    try keychain.save(recordJSON())
    guard case .record = keychain.take() else { return XCTFail("the old one was kept") }
    try keychain.save(recordJSON())
    keychain.wipe()
    XCTAssertFalse(keychain.waiting)
  }

  /// In the shared group only, this device only, while unlocked, not synced.
  func testRecordStaysInTheScreenGroup() throws {
    let group = try XCTUnwrap(keychain.group)
    try keychain.save(recordJSON())
    let attributes = try XCTUnwrap(attributesOf(service: keychain.service, account: "record"))
    XCTAssertEqual(attributes[kSecAttrAccessGroup as String] as? String, group)
    XCTAssertEqual(
      attributes[kSecAttrAccessible as String] as? String,
      kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
    XCTAssertNotEqual(attributes[kSecAttrSynchronizable as String] as? Bool, true)
  }

  func testNoGroupSavesNothing() {
    let nowhere = ScreenKeychain(group: nil, service: keychain.service, account: "record")
    XCTAssertThrowsError(try nowhere.save(recordJSON()))
    XCTAssertFalse(keychain.waiting)
    XCTAssertEqual(nowhere.take(), .none)
  }

  /// A broadcast started with no record (from Control Center, or a second
  /// time) ends at once with words that say why.
  func testBroadcastWithNoRecordEnds() throws {
    XCTAssertEqual(
      BroadcastStart.begin(keychain), .failure(BroadcastStart.Refusal(BroadcastStart.noRecord)))
    try keychain.save(recordJSON(expiresAtMs: 1))
    XCTAssertEqual(
      BroadcastStart.begin(keychain), .failure(BroadcastStart.Refusal(BroadcastStart.expired)))
    try keychain.save(recordJSON())
    guard case .success = BroadcastStart.begin(keychain) else { return XCTFail("refused") }
    XCTAssertEqual(
      BroadcastStart.begin(keychain), .failure(BroadcastStart.Refusal(BroadcastStart.noRecord)))
  }

  /// A record that can't be used makes no sender, so nothing connects.
  func testUnusableRecordMakesNoSender() throws {
    let good = try XCTUnwrap(ScreenRecord.parse(recordJSON()))
    let noAddress = ScreenRecord(
      v: 1, sessionId: good.sessionId, desktopId: good.desktopId, address: "nowhere",
      cert: good.cert, key: good.key, expiresAtMs: good.expiresAtMs, maxSize: 1920, sound: false)
    XCTAssertNil(ScreenSender(record: noAddress, startSize: (1179, 2556)) { _ in })
  }

  /// The link ends on a thread of its own, where the sender's last reference
  /// may go too: freeing it there must not wait for itself.
  func testSendersThatEndAtOnceAreFreed() throws {
    let record = try XCTUnwrap(ScreenRecord.parse(recordJSON()))
    let screen = try XCTUnwrap(makeYUV(width: 64, height: 128))
    for i in 0..<200 {
      let ended = expectation(description: "ended \(i)")
      weak var gone: ScreenSender?
      var sender = ScreenSender(record: record, startSize: (64, 128)) { _ in ended.fulfill() }
      gone = sender
      sender?.video(screen, orientation: .up, pts: .zero)
      if i % 2 == 0 { sender?.close() }
      wait(for: [ended], timeout: 5)
      sender = nil
      let deadline = Date().addingTimeInterval(2)
      while gone != nil, Date() < deadline { usleep(200) }
      XCTAssertNil(gone)
    }
  }

  // The device key.

  /// The device key goes in the app's own group, named, never the one the
  /// broadcast extension shares; and it is found again as before.
  func testDeviceKeyStaysInTheAppsGroup() throws {
    let account = "tawam-device-key-test"
    defer { deleteItem(service: DeviceKey.service, account: account) }
    let appGroup = try XCTUnwrap(
      Bundle.main.object(forInfoDictionaryKey: "TawamKeychainGroup") as? String)
    let screenGroup = try XCTUnwrap(keychain.group)
    XCTAssertNotEqual(appGroup, screenGroup)
    let key = DeviceKey(service: DeviceKey.service, account: account)
    let sealed = try key.seal(Data("secret".utf8))
    let attributes = try XCTUnwrap(attributesOf(service: DeviceKey.service, account: account))
    XCTAssertEqual(attributes[kSecAttrAccessGroup as String] as? String, appGroup)
    XCTAssertEqual(
      attributes[kSecAttrAccessible as String] as? String,
      kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String)
    XCTAssertNil(itemIn(group: screenGroup, service: DeviceKey.service, account: account))
    XCTAssertEqual(try DeviceKey(account: account).unseal(sealed), Data("secret".utf8))
  }

  /// A key an older build kept with no group named (the default, the
  /// app's) is still found, and not copied anywhere.
  func testDeviceKeyFromBeforeIsFound() throws {
    let account = "tawam-device-key-old-test"
    defer { deleteItem(service: DeviceKey.service, account: account) }
    let old = DeviceKey(service: DeviceKey.service, account: account, group: nil)
    let sealed = try old.seal(Data("before".utf8))
    let attributes = try XCTUnwrap(attributesOf(service: DeviceKey.service, account: account))
    XCTAssertEqual(
      attributes[kSecAttrAccessGroup as String] as? String,
      Bundle.main.object(forInfoDictionaryKey: "TawamKeychainGroup") as? String)
    XCTAssertEqual(try DeviceKey(account: account).unseal(sealed), Data("before".utf8))
  }

  // Sizes, turns and sound.

  func testFitAsTheCore() {
    XCTAssertTrue(ScreenLogic.fit(width: 1179, height: 2556, maxSize: 1920) == (880, 1920))
    XCTAssertTrue(ScreenLogic.fit(width: 2556, height: 1179, maxSize: 1920) == (1920, 880))
    XCTAssertTrue(ScreenLogic.fit(width: 750, height: 1334, maxSize: 1920) == (744, 1328))
    XCTAssertTrue(ScreenLogic.fit(width: 1179, height: 2556, maxSize: 0) == (1176, 2552))
  }

  func testTurnsFromReplayKitsOrientation() {
    let cases: [(CGImagePropertyOrientation, Int)] = [
      (.up, 0), (.right, 1), (.down, 2), (.left, 3), (.upMirrored, 0),
    ]
    for (orientation, turns) in cases {
      XCTAssertEqual(ScreenLogic.quarterTurns(orientation), turns, "\(orientation.rawValue)")
    }
    XCTAssertTrue(ScreenLogic.turned(width: 10, height: 20, turns: 1) == (20, 10))
    XCTAssertTrue(ScreenLogic.turned(width: 10, height: 20, turns: 2) == (10, 20))
  }

  func testFrameRateFollowsTheDesktop() {
    XCTAssertEqual(ScreenLogic.interval(maxFps: 0), 33_333)
    XCTAssertEqual(ScreenLogic.interval(maxFps: 10), 100_000)
    XCTAssertEqual(ScreenLogic.interval(maxFps: 60), 33_333)
  }

  func testAudioSpecificConfigAsTheCoreReadsIt() {
    XCTAssertEqual(ScreenLogic.audioSpecificConfig(rate: 48_000, channels: 2), Data([0x11, 0x90]))
    XCTAssertEqual(ScreenLogic.audioSpecificConfig(rate: 44_100, channels: 2), Data([0x12, 0x10]))
    XCTAssertEqual(ScreenLogic.audioSpecificConfig(rate: 44_100, channels: 1), Data([0x12, 0x08]))
    XCTAssertNil(ScreenLogic.audioSpecificConfig(rate: 44_000, channels: 2))
    XCTAssertNil(ScreenLogic.audioSpecificConfig(rate: 48_000, channels: 6))
  }

  /// A quarter turn clockwise: the bottom-left pixel ends top-left, and
  /// each Cb, Cr pair stays a pair.
  func testTurnerTurnsBothPlanes() throws {
    let (w, h) = (8, 4)
    let source = try XCTUnwrap(makeYUV(width: w, height: h))
    CVPixelBufferLockBaseAddress(source, [])
    let y = CVPixelBufferGetBaseAddressOfPlane(source, 0)!.assumingMemoryBound(to: UInt8.self)
    let yRow = CVPixelBufferGetBytesPerRowOfPlane(source, 0)
    for row in 0..<h { for col in 0..<w { y[row * yRow + col] = UInt8(row * 16 + col) } }
    let c = CVPixelBufferGetBaseAddressOfPlane(source, 1)!.assumingMemoryBound(to: UInt8.self)
    let cRow = CVPixelBufferGetBytesPerRowOfPlane(source, 1)
    for row in 0..<h / 2 {
      for col in 0..<w / 2 {
        c[row * cRow + col * 2] = UInt8(100 + row * 10 + col)
        c[row * cRow + col * 2 + 1] = UInt8(200 + row * 10 + col)
      }
    }
    CVPixelBufferUnlockBaseAddress(source, [])

    var turner = Turner()
    let turned = try XCTUnwrap(turner.turn(source, turns: 1))
    XCTAssertEqual([CVPixelBufferGetWidth(turned), CVPixelBufferGetHeight(turned)], [h, w])
    CVPixelBufferLockBaseAddress(turned, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(turned, .readOnly) }
    let ty = CVPixelBufferGetBaseAddressOfPlane(turned, 0)!.assumingMemoryBound(to: UInt8.self)
    let tyRow = CVPixelBufferGetBytesPerRowOfPlane(turned, 0)
    // Turned clockwise: the new (row r, col k) is the old (row h-1-k, col r).
    for r in 0..<w {
      for k in 0..<h {
        XCTAssertEqual(ty[r * tyRow + k], UInt8((h - 1 - k) * 16 + r), "y \(r),\(k)")
      }
    }
    let tc = CVPixelBufferGetBaseAddressOfPlane(turned, 1)!.assumingMemoryBound(to: UInt8.self)
    let tcRow = CVPixelBufferGetBytesPerRowOfPlane(turned, 1)
    let (cw, ch) = (w / 2, h / 2)
    for r in 0..<cw {
      for k in 0..<ch {
        let old = (row: ch - 1 - k, col: r)
        XCTAssertEqual(tc[r * tcRow + k * 2], UInt8(100 + old.row * 10 + old.col), "cb \(r),\(k)")
        XCTAssertEqual(tc[r * tcRow + k * 2 + 1], UInt8(200 + old.row * 10 + old.col), "cr")
      }
    }
  }

  func testTurnerRefusesOtherFormats() throws {
    var made: CVPixelBuffer?
    CVPixelBufferCreate(nil, 8, 8, kCVPixelFormatType_32BGRA, nil, &made)
    var turner = Turner()
    XCTAssertNil(turner.turn(try XCTUnwrap(made), turns: 1))
  }

  /// The screen encoder as the sender sets it up: a full-size phone screen
  /// comes out at the size asked for, config first, then a keyframe.
  func testEncoderScalesTheScreen() throws {
    let units = Units()
    let got = expectation(description: "frames")
    got.assertForOverFulfill = false
    let (w, h) = ScreenLogic.fit(width: 1179, height: 2556, maxSize: 1920)
    let encoder = try H264Encoder(
      width: Int32(w), height: Int32(h), fps: Int32(ScreenLogic.fps),
      bitsPerPixel: ScreenLogic.bitsPerPixel,
      send: { unit in
        if units.add(unit) >= 3 { got.fulfill() }
        return 0
      }, ended: { XCTFail("ended") })
    let screen = try XCTUnwrap(makeYUV(width: 1179, height: 2556))
    for frame in 0..<5 {
      encoder.encode(screen, pts: CMTime(value: CMTimeValue(frame), timescale: 30))
      Thread.sleep(forTimeInterval: 0.05)
    }
    wait(for: [got], timeout: 10)
    encoder.invalidate()
    let all = units.all
    XCTAssertTrue(all[0].config)
    XCTAssertEqual(AnnexB.nalTypes(all[0].data), [7, 8])
    XCTAssertEqual([all[0].width, all[0].height], [880, 1920])
    XCTAssertTrue(all[1].keyframe)
  }

  /// What apps play, through the AAC encoder: one packet per 1024 frames.
  func testAACEncoderMakesPackets() throws {
    var format = AudioStreamBasicDescription(
      mSampleRate: 44_100, mFormatID: kAudioFormatLinearPCM,
      mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked
        | kAudioFormatFlagIsBigEndian,
      mBytesPerPacket: 4, mFramesPerPacket: 1, mBytesPerFrame: 4, mChannelsPerFrame: 2,
      mBitsPerChannel: 16, mReserved: 0)
    let encoder = try XCTUnwrap(AACEncoder(input: format))
    XCTAssertEqual(encoder.config, Data([0x12, 0x10]))
    let frames = 44_100
    var pcm = [UInt8](repeating: 0, count: frames * 4)
    for i in 0..<frames {
      let sample = Int16(sin(Double(i) * 2 * .pi * 440 / 44_100) * 8000)
      let bytes = UInt16(bitPattern: sample)
      for channel in 0..<2 {
        pcm[i * 4 + channel * 2] = UInt8(bytes >> 8)
        pcm[i * 4 + channel * 2 + 1] = UInt8(bytes & 0xff)
      }
    }
    var packets: [(Data, Int64)] = []
    for start in stride(from: 0, to: frames, by: 1000) {
      let count = min(1000, frames - start)
      let got = pcm.withUnsafeBytes { raw in
        encoder.append(
          UnsafeRawBufferPointer(rebasing: raw[start * 4..<(start + count) * 4]), frames: count,
          ptsUs: Int64(start) * 1_000_000 / 44_100)
      }
      packets += try XCTUnwrap(got)
    }
    // The encoder holds a packet or two back (priming).
    XCTAssertGreaterThan(packets.count, 38)
    XCTAssertLessThanOrEqual(packets.count, 43)
    XCTAssertTrue(packets.allSatisfy { !$0.0.isEmpty && $0.0.count < 2048 })
    XCTAssertEqual(packets.map(\.1), packets.map(\.1).sorted())
    format.mFormatFlags |= kAudioFormatFlagIsNonInterleaved
    XCTAssertNil(AACEncoder(input: format))
  }

  // Helpers.

  private func makeYUV(width: Int, height: Int) -> CVPixelBuffer? {
    var made: CVPixelBuffer?
    let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary
    CVPixelBufferCreate(
      nil, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, attributes, &made)
    guard let made else { return nil }
    CVPixelBufferLockBaseAddress(made, [])
    for plane in 0..<2 {
      memset(
        CVPixelBufferGetBaseAddressOfPlane(made, plane), plane == 0 ? 90 : 128,
        CVPixelBufferGetBytesPerRowOfPlane(made, plane) * CVPixelBufferGetHeightOfPlane(made, plane))
    }
    CVPixelBufferUnlockBaseAddress(made, [])
    return made
  }

  private func attributesOf(service: String, account: String) -> [String: Any]? {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: account,
      kSecReturnAttributes as String: true,
      kSecMatchLimit as String: kSecMatchLimitOne,
    ]
    var item: CFTypeRef?
    guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess else { return nil }
    return item as? [String: Any]
  }

  private func itemIn(group: String, service: String, account: String) -> Data? {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: account,
      kSecAttrAccessGroup as String: group,
      kSecReturnData as String: true,
      kSecMatchLimit as String: kSecMatchLimitOne,
    ]
    var item: CFTypeRef?
    guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess else { return nil }
    return item as? Data
  }

  private func deleteItem(service: String, account: String) {
    SecItemDelete(
      [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: service,
        kSecAttrAccount as String: account,
      ] as CFDictionary)
  }
}

private final class Units {
  private let lock = NSLock()
  private var units: [EncodedUnit] = []

  func add(_ unit: EncodedUnit) -> Int {
    lock.lock()
    defer { lock.unlock() }
    units.append(unit)
    return units.count
  }

  var all: [EncodedUnit] {
    lock.lock()
    defer { lock.unlock() }
    return units
  }
}
