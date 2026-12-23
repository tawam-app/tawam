import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/phone_features.dart';

void main() {
  tearDown(() {
    debugPhoneFeaturesReady = null;
    debugPhoneOnIos = null;
  });

  test('this host is not a phone, so the desktop role is current', () {
    expect(DeviceRole.current, DeviceRole.desktop);
  });

  test('phone features stay on unless the debug flag hides them', () {
    expect(phoneFeaturesReady, isTrue);
    debugPhoneFeaturesReady = false;
    expect(phoneFeaturesReady, isFalse);
    expect(phoneHas(PhoneFeature.files), isFalse);
  });

  test('an iPhone shows only what works there', () {
    debugPhoneOnIos = true;
    expect(phoneHas(PhoneFeature.files), isTrue);
    expect(phoneHas(PhoneFeature.links), isTrue);
    expect(phoneHas(PhoneFeature.clipboard), isTrue);
    expect(phoneHas(PhoneFeature.notifications), isFalse);
    expect(phoneHas(PhoneFeature.media), isFalse);
    expect(phoneHas(PhoneFeature.mirror), isFalse);
    expect(phoneHas(PhoneFeature.webcam), isTrue);
    expect(phoneHas(PhoneFeature.controls), isTrue);
    expect(phoneHas(PhoneFeature.ringer), isFalse);
    expect(phoneHas(PhoneFeature.desktopPower), isTrue);
    expect(phoneHas(PhoneFeature.wakeDesktop), isFalse);
    expect(phoneFeaturesReady, isTrue);
  });
}
