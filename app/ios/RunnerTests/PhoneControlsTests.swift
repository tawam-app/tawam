import UIKit
import XCTest

@testable import Runner

final class PhoneControlsTests: XCTestCase {
  func testBatteryPercentFromDeviceLevel() {
    XCTAssertNil(PhoneControlsLogic.batteryPercent(-1))
    XCTAssertEqual(PhoneControlsLogic.batteryPercent(0), 0)
    XCTAssertEqual(PhoneControlsLogic.batteryPercent(0.5), 50)
    XCTAssertEqual(PhoneControlsLogic.batteryPercent(1), 100)
    XCTAssertEqual(PhoneControlsLogic.batteryPercent(1.2), 100)
  }

  func testChargingStates() {
    XCTAssertTrue(PhoneControlsLogic.isCharging(.charging))
    XCTAssertTrue(PhoneControlsLogic.isCharging(.full))
    XCTAssertFalse(PhoneControlsLogic.isCharging(.unplugged))
    XCTAssertFalse(PhoneControlsLogic.isCharging(.unknown))
  }

  func testBrightnessRoundTrip() {
    XCTAssertEqual(PhoneControlsLogic.brightnessPercent(0), 0)
    XCTAssertEqual(PhoneControlsLogic.brightnessPercent(0.5), 50)
    XCTAssertEqual(PhoneControlsLogic.brightnessPercent(1), 100)
    XCTAssertEqual(PhoneControlsLogic.brightnessValue(0), 0)
    XCTAssertEqual(PhoneControlsLogic.brightnessValue(50), 0.5)
    XCTAssertEqual(PhoneControlsLogic.brightnessValue(100), 1)
    XCTAssertEqual(PhoneControlsLogic.brightnessValue(140), 1)
  }

  func testDiallerURLAcceptsTelOnly() {
    XCTAssertEqual(
      PhoneControlsLogic.diallerURL("tel:+15550100")?.absoluteString, "tel:+15550100")
    XCTAssertNil(PhoneControlsLogic.diallerURL("https://example.com"))
    XCTAssertNil(PhoneControlsLogic.diallerURL("javascript:alert(1)"))
  }
}
