import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/rust/api/phone.dart';

/// After a relaunch, the phone should still be paired and reconnect.
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(initRustLib);

  testWidgets('iOS reconnects to the paired desktop after a relaunch', (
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
    expect(phoneState().started, isTrue);
    expect(
      phoneState().desktops.firstOrNull,
      isNotNull,
      reason: 'pairing should survive relaunch',
    );

    final connected = DateTime.now();
    while (phoneState().desktops.firstOrNull?.link != LinkState.connected &&
        DateTime.now().difference(connected) < const Duration(seconds: 25)) {
      nudge();
      await tester.pump(const Duration(milliseconds: 300));
    }
    expect(phoneState().desktops.firstOrNull?.link, LinkState.connected);

    await tester.pumpWidget(const SizedBox.shrink());
  });
}
