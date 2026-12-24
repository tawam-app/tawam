import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/system.dart';

/// Pairs with the `desktop` example (`--code --auto-confirm`), sends a link,
/// then waits for a file from the desktop. Pass `--dart-define=TAWAM_CODE=`,
/// `TAWAM_HOST` and `TAWAM_PORT`. Once this prints `TAWAM_E2E_READY`, type
/// `send PATH` into the desktop example. Meanwhile a driver may fill the
/// share queue and bring the app back to the front to drain it.
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(initRustLib);

  testWidgets('iPhone sends a link and receives a file', (tester) async {
    expect(Platform.isIOS, isTrue);
    await tester.pumpWidget(const TawamApp());
    await tester.pump();

    final start = DateTime.now();
    while (!phoneState().started &&
        DateTime.now().difference(start) < const Duration(seconds: 15)) {
      await tester.pump(const Duration(milliseconds: 200));
    }
    if (phoneState().desktops.isEmpty) {
      const host = String.fromEnvironment('TAWAM_HOST');
      const port = int.fromEnvironment('TAWAM_PORT', defaultValue: 47120);
      const code = String.fromEnvironment('TAWAM_CODE');
      await pairWithCode(addresses: ['$host:$port'], code: code);
    }

    final connecting = DateTime.now();
    while (phoneState().desktops.firstOrNull?.link != LinkState.connected &&
        DateTime.now().difference(connecting) < const Duration(seconds: 30)) {
      await tester.pump(const Duration(milliseconds: 200));
    }
    expect(phoneState().desktops.firstOrNull?.link, LinkState.connected);

    final sent = await tester.runAsync(
      () => AndroidSystem.sendLink(
        phoneState().desktops.first.info.id,
        'https://example.com/tawam-e2e',
      ),
    );
    expect(sent, 0, reason: 'LinkSend.Sent');

    final before = (await tester.runAsync(AndroidSystem.receivedFiles))!.length;
    // ignore: avoid_print
    print('TAWAM_E2E_READY');
    final waiting = DateTime.now();
    var received = before;
    while (received == before &&
        DateTime.now().difference(waiting) < const Duration(seconds: 120)) {
      await tester.pump(const Duration(milliseconds: 500));
      received = (await tester.runAsync(AndroidSystem.receivedFiles))!.length;
    }
    expect(received, greaterThan(before), reason: 'a file in Documents/Tawam');

    // Room for the drained share queue to finish sending.
    await tester.pump(const Duration(seconds: 10));
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
