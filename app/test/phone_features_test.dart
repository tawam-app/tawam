import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/phone_features.dart';

void main() {
  tearDown(() {
    debugPhoneFeaturesReady = null;
    debugPhoneControlsReady = null;
    debugPhoneDesktopPowerReady = null;
  });

  test('this host is not a phone, so the desktop role is current', () {
    expect(DeviceRole.current, DeviceRole.desktop);
  });

  test('phone features stay on unless the debug flag hides them', () {
    expect(phoneFeaturesReady, isTrue);
    debugPhoneFeaturesReady = false;
    expect(phoneFeaturesReady, isFalse);
  });

  test('controls and desktop power can be switched on their own', () {
    expect(phoneControlsReady, isTrue);
    expect(phoneDesktopPowerReady, isTrue);
    expect(phoneWakeDesktopReady, isTrue);
    debugPhoneFeaturesReady = false;
    expect(phoneControlsReady, isFalse);
    expect(phoneDesktopPowerReady, isFalse);
    debugPhoneControlsReady = true;
    debugPhoneDesktopPowerReady = true;
    expect(phoneControlsReady, isTrue);
    expect(phoneDesktopPowerReady, isTrue);
    expect(phoneWakeDesktopReady, isTrue);
  });
}
