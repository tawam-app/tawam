import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/rust/api/phone.dart';

/// Pairs the iOS simulator with `just dev-desktop --code --auto-confirm`.
/// Pass `--dart-define=TAWAM_CODE=123456`. It finds the desktop over Bonjour;
/// `--dart-define=TAWAM_HOST=IP` skips that (`TAWAM_PORT`, default 47120).
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(initRustLib);

  testWidgets('iOS core starts, pairs with the desktop, and stays paired', (
    tester,
  ) async {
    expect(Platform.isIOS, isTrue);
    await tester.pumpWidget(const TawamApp());
    await tester.pump();

    final start = DateTime.now();
    while (!phoneState().started &&
        DateTime.now().difference(start) < const Duration(seconds: 15)) {
      await tester.pump(const Duration(milliseconds: 200));
    }
    expect(
      phoneState().started,
      isTrue,
      reason: 'Swift should have started the core',
    );
    expect(phoneState().deviceId, isNotEmpty);

    const host = String.fromEnvironment('TAWAM_HOST');
    const port = int.fromEnvironment('TAWAM_PORT', defaultValue: 47120);
    const code = String.fromEnvironment('TAWAM_CODE');
    expect(code, isNotEmpty, reason: 'TAWAM_CODE');

    if (phoneState().desktops.isEmpty) {
      var addresses = ['$host:$port'];
      if (host.isEmpty) {
        // Late, as a user would be: Bonjour has long said what it found.
        await tester.pump(const Duration(seconds: 3));
        final nearby = await tester.runAsync(
          () => watchNearbyDesktops()
              .firstWhere((found) => found.isNotEmpty)
              .timeout(const Duration(seconds: 10)),
        );
        addresses = nearby!.first.addresses;
      }
      await pairWithCode(addresses: addresses, code: code);
    }
    expect(phoneState().desktops, isNotEmpty);

    final connected = DateTime.now();
    while (phoneState().desktops.firstOrNull?.link != LinkState.connected &&
        DateTime.now().difference(connected) < const Duration(seconds: 20)) {
      await tester.pump(const Duration(milliseconds: 200));
    }
    expect(phoneState().desktops.firstOrNull?.link, LinkState.connected);

    // Unmount so the test binding doesn't keep a semantics handle.
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
