import CoreMedia
import XCTest

@testable import Runner

final class PhoneCameraTests: XCTestCase {
  func testAVCCBecomesAnnexB() {
    let avcc: [UInt8] = [0, 0, 0, 3, 0x65, 1, 2, 0, 0, 0, 2, 0x41, 9]
    let out = avcc.withUnsafeBytes { AnnexB.fromAVCC($0) }
    XCTAssertEqual(out.map { [UInt8]($0) }, [0, 0, 0, 1, 0x65, 1, 2, 0, 0, 0, 1, 0x41, 9])
  }

  func testShortLengthSizes() {
    let avcc: [UInt8] = [0, 2, 0x65, 7]
    let out = avcc.withUnsafeBytes { AnnexB.fromAVCC($0, lengthSize: 2) }
    XCTAssertEqual(out.map { [UInt8]($0) }, [0, 0, 0, 1, 0x65, 7])
  }

  func testBrokenAVCCIsRefused() {
    for avcc: [UInt8] in [[0, 0, 0, 9, 0x65], [0, 0, 0], [0, 0, 0, 0]] {
      XCTAssertNil(avcc.withUnsafeBytes { AnnexB.fromAVCC($0) }, "\(avcc)")
    }
    XCTAssertEqual(([] as [UInt8]).withUnsafeBytes { AnnexB.fromAVCC($0) }, Data())
  }

  func testConfigIsSPSThenPPS() {
    let config = AnnexB.config([Data([0x67, 1, 2]), Data([0x68, 3])])
    XCTAssertEqual([UInt8](config), [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3])
    XCTAssertEqual(AnnexB.nalTypes(config), [7, 8])
  }

  func testRotationAsAndroid() {
    let back = { CameraLogic.rotation(sensor: CameraLogic.sensorBack, front: false, device: $0) }
    let front = { CameraLogic.rotation(sensor: CameraLogic.sensorFront, front: true, device: $0) }
    XCTAssertEqual([0, 90, 180, 270].map(back), [90, 180, 270, 0])
    XCTAssertEqual([0, 90, 180, 270].map(front), [90, 0, 270, 180])
  }

  func testDeviceDegreesFromGravity() {
    XCTAssertEqual(CameraLogic.deviceDegrees(x: 0, y: -1), 0)
    // Turned clockwise: the right side down.
    XCTAssertEqual(CameraLogic.deviceDegrees(x: 1, y: 0), 90)
    XCTAssertEqual(CameraLogic.deviceDegrees(x: 0, y: 1), 180)
    XCTAssertEqual(CameraLogic.deviceDegrees(x: -1, y: 0), 270)
    // Flat on a table.
    XCTAssertNil(CameraLogic.deviceDegrees(x: 0.1, y: -0.2))
  }

  func testTurnsSnapWithSlack() {
    XCTAssertNil(CameraLogic.turned(from: 0, to: 50))
    XCTAssertEqual(CameraLogic.turned(from: 0, to: 70), 90)
    XCTAssertNil(CameraLogic.turned(from: 90, to: 40))
    XCTAssertEqual(CameraLogic.turned(from: 90, to: 350), 0)
    XCTAssertEqual(CameraLogic.turned(from: 0, to: 280), 270)
    XCTAssertNil(CameraLogic.turned(from: 270, to: 270))
  }

  func testSizeAsAndroidPicksIt() {
    let sizes = [(1920, 1080), (1440, 1080), (1280, 720), (640, 480)]
    let pick = { CameraLogic.pickSize(sizes, maxSize: $0).map { [$0.0, $0.1] } }
    XCTAssertEqual(pick(1280), [1280, 720])
    XCTAssertEqual(pick(1500), [1280, 720])
    XCTAssertEqual(pick(1920), [1920, 1080])
    XCTAssertEqual(pick(1000), [640, 480])
    XCTAssertEqual(pick(320), [640, 480])
    XCTAssertNil(CameraLogic.pickSize([], maxSize: 1280))
  }

  /// The drawn picture through the real encoder: the config (SPS, PPS)
  /// first, then a keyframe, all Annex B.
  func testEncoderSendsConfigThenKeyframe() throws {
    let units = Units()
    let got = expectation(description: "frames")
    got.assertForOverFulfill = false
    let encoder = try H264Encoder(
      width: 640, height: 360, fps: 30, bitsPerPixel: 0.1,
      send: { unit in
        if units.add(unit) >= 4 { got.fulfill() }
        return 0
      }, ended: { XCTFail("ended") })
    let camera = CameraOpened(
      width: 640, height: 360, facing: CameraFacing.back, canSwitch: true, sensorDegrees: 90)
    for frame in 0..<10 {
      let pixels = try XCTUnwrap(PatternCameraSource.draw(camera, frame: frame))
      encoder.encode(pixels, pts: CMTime(value: CMTimeValue(frame), timescale: 30))
      Thread.sleep(forTimeInterval: 0.03)
    }
    wait(for: [got], timeout: 10)
    encoder.invalidate()
    let all = units.all
    XCTAssertTrue(all[0].config)
    XCTAssertEqual(AnnexB.nalTypes(all[0].data), [7, 8])
    XCTAssertEqual([UInt8](all[0].data.prefix(4)), AnnexB.startCode)
    XCTAssertEqual([all[0].width, all[0].height], [640, 360])
    XCTAssertFalse(all[1].config)
    XCTAssertTrue(all[1].keyframe)
    XCTAssertTrue(AnnexB.nalTypes(all[1].data).contains(5))
    XCTAssertFalse(all[2].keyframe)
    XCTAssertEqual(all.filter(\.config).count, 1)
    XCTAssertEqual(all[2].ptsUs - all[1].ptsUs, 33_333)
  }

  /// The core says stop: the encoder ends once and sends nothing more.
  func testStopEndsTheEncoder() throws {
    let units = Units()
    let ended = expectation(description: "ended")
    let encoder = try H264Encoder(
      width: 640, height: 360, fps: 30, bitsPerPixel: 0.1,
      send: { unit in
        _ = units.add(unit)
        return 2
      }, ended: { ended.fulfill() })
    let camera = CameraOpened(
      width: 640, height: 360, facing: CameraFacing.front, canSwitch: true, sensorDegrees: 90)
    for frame in 0..<5 {
      let pixels = try XCTUnwrap(PatternCameraSource.draw(camera, frame: frame))
      encoder.encode(pixels, pts: CMTime(value: CMTimeValue(frame), timescale: 30))
    }
    wait(for: [ended], timeout: 10)
    Thread.sleep(forTimeInterval: 0.3)
    XCTAssertEqual(units.all.count, 1)
    XCTAssertEqual(encoder.sent, 0)
  }

  /// The core asks for a keyframe, and for half the bitrate: the next frame
  /// is a keyframe, with no new config.
  func testKeyframeWhenAsked() throws {
    let units = Units()
    let encoder = try H264Encoder(
      width: 640, height: 360, fps: 30, bitsPerPixel: 0.1,
      send: { unit in
        let count = units.add(unit)
        return count == 4 ? 1 | 50 << 8 : 0
      }, ended: { XCTFail("ended") })
    let camera = CameraOpened(
      width: 640, height: 360, facing: CameraFacing.back, canSwitch: true, sensorDegrees: 90)
    for frame in 0..<8 {
      let pixels = try XCTUnwrap(PatternCameraSource.draw(camera, frame: frame))
      encoder.encode(pixels, pts: CMTime(value: CMTimeValue(frame), timescale: 30))
      Thread.sleep(forTimeInterval: 0.1)
    }
    Thread.sleep(forTimeInterval: 0.5)
    encoder.invalidate()
    let keys = units.all.map { $0.config ? "c" : $0.keyframe ? "k" : "p" }
    XCTAssertEqual(keys.prefix(6), ["c", "k", "p", "p", "k", "p"])
  }

  /// Ended while frames are in the encoder: nothing more comes out.
  func testInvalidateWhileEncoding() throws {
    let units = Units()
    let encoder = try H264Encoder(
      width: 640, height: 360, fps: 30, bitsPerPixel: 0.1,
      send: { unit in
        _ = units.add(unit)
        return 0
      }, ended: {})
    let camera = CameraOpened(
      width: 640, height: 360, facing: CameraFacing.back, canSwitch: true, sensorDegrees: 90)
    let pixels = try XCTUnwrap(PatternCameraSource.draw(camera, frame: 0))
    encoder.encode(pixels, pts: .zero)
    encoder.invalidate()
    let after = units.all.count
    Thread.sleep(forTimeInterval: 0.3)
    XCTAssertEqual(units.all.count, after)
    encoder.encode(pixels, pts: CMTime(value: 1, timescale: 30))
    Thread.sleep(forTimeInterval: 0.3)
    XCTAssertEqual(units.all.count, after)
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
