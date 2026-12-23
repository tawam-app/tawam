import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/src/system.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test(
    'system channel methods return null when the platform answers null',
    () async {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(const MethodChannel('app.tawam/system'), (
            call,
          ) async {
            return null;
          });
      expect(await AndroidSystem.filesDir(), isNull);
      expect(await AndroidSystem.startError(), isNull);
      expect(await AndroidSystem.isBatteryUnrestricted(), isNull);
      expect(await AndroidSystem.networkInfo(), isNull);
      await AndroidSystem.holdMulticast(true);
      await AndroidSystem.sendClipboard();
    },
  );
}
