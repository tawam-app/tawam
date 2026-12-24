import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/system.dart';

/// Files and links with two desktops, run by `scripts/ios-transfer-e2e.py`:
/// it pairs with both, sends a link to the second, then prints
/// `TAWAM_E2E_READY` for the script to fill the share queue as the extension
/// would, bring the app back to the front, and send a file from the first.
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(initRustLib);

  testWidgets('each thing reaches the desktop chosen for it', (tester) async {
    expect(Platform.isIOS, isTrue);
    await tester.pumpWidget(const TawamApp());
    await tester.pump();

    Future<void> until(bool Function() done, String what) async {
      final start = DateTime.now();
      while (!done() &&
          DateTime.now().difference(start) < const Duration(seconds: 90)) {
        await tester.pump(const Duration(milliseconds: 200));
      }
      expect(done(), isTrue, reason: what);
    }

    await until(() => phoneState().started, 'the core');
    // Left by an earlier run.
    for (final old in phoneState().desktops) {
      await unpair(desktopId: old.info.id);
    }
    await until(() => phoneState().desktops.isEmpty, 'no desktop');

    const codes = String.fromEnvironment('TAWAM_CODES');
    const ports = String.fromEnvironment('TAWAM_PORTS');
    for (final (i, code) in codes.split(',').indexed) {
      await pairWithCode(
        addresses: ['127.0.0.1:${ports.split(',')[i]}'],
        code: code,
      );
    }
    await until(
      () =>
          phoneState().desktops.length == 2 &&
          phoneState().desktops.every((d) => d.link == LinkState.connected),
      'both connected',
    );
    final a = phoneState().desktops[0].info.id;
    final b = phoneState().desktops[1].info.id;

    const channel = MethodChannel('app.tawam/system');
    Future<Object?> call(String method, [Object? arguments]) =>
        tester.runAsync<Object?>(
          () => channel.invokeMethod<Object>(method, arguments),
        );
    Future<Object?> sendLink(String desktop) => call('sendLink', {
      'desktop': desktop,
      'text': 'https://example.com/tawam-e2e',
    });
    expect(await sendLink(b), 0, reason: 'LinkSend.Sent');
    expect(await sendLink('0' * 64), 3, reason: 'LinkSend.NotPaired');
    expect(await call('lastDesktop'), b);

    final transfers = <Map<Object?, Object?>>[];
    final watching = AndroidSystem.watchTransfers().listen(transfers.add);
    // ignore: avoid_print
    print('TAWAM_E2E_READY');

    bool moved(String desktop, {required bool incoming}) => transfers.any(
      (t) =>
          t['state'] == 'done' &&
          t['incoming'] == incoming &&
          t['desktopId'] == desktop &&
          t['desktop'] != null,
    );
    await until(() => moved(b, incoming: false), 'the queued file sent to B');
    await until(() => moved(a, incoming: true), 'a file from A');

    var received = <Map<Object?, Object?>>[];
    await tester.runAsync(() async {
      received = (await AndroidSystem.receivedFiles())!;
    });
    final fromA = received.firstWhere(
      (f) => (f['name'] as String).startsWith('from-a'),
    );
    expect(fromA['desktopId'], a);
    expect(fromA['desktop'], phoneState().desktops[0].info.name);

    // Room for the rest of the queue to go.
    await tester.pump(const Duration(seconds: 15));
    await watching.cancel();
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
