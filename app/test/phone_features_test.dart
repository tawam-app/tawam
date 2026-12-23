import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/phone_features.dart';

void main() {
  tearDown(() => debugPhoneFeaturesReady = null);

  test('this host is not a phone, so the desktop role is current', () {
    expect(DeviceRole.current, DeviceRole.desktop);
  });

  test('phone features stay on unless the debug flag hides them', () {
    expect(phoneFeaturesReady, isTrue);
    debugPhoneFeaturesReady = false;
    expect(phoneFeaturesReady, isFalse);
  });
}
