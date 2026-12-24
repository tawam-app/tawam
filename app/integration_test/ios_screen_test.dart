import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/rust/api/phone.dart';

/// The iPhone's screen on the desktop. The simulator runs no broadcast, so a
/// debug-only sender in the app takes the one-use record and sends a drawn
/// screen through the broadcast extension's own code (ScreenSender and the
/// app/broadcast Rust), upright, then turned, then upright again. Pairs with
/// the `desktop` example (`--code --auto-confirm`; pass
/// `--dart-define=TAWAM_CODE=`, `TAWAM_HOST` and `TAWAM_PORT`), then prints
/// `TAWAM_SCREEN step` at each step for a driver (scripts/ios-screen-e2e.py)
/// to type the desktop's side:
///
/// - `off` (mirroring off): `screen`, refused without asking.
/// - `ready`: `screen`, which the phone's user declines.
/// - `yes`: `screen`, accepted. `running`: `key`, then `stop`.
/// - `desktop-stop`: `screen`. The user stops it in Tawam, then
///   `phone-stop`: `screen`, accepted, but no broadcast starts:
///   `picker` (a screenshot), then it's cancelled: `cancelled`.
/// - `ask`: `screen`, and the real question shows. `leave` (a screenshot of
///   it): the app goes to the background and, a few seconds later, back:
///   refused. `away` (still in the background): `screen`, refused without
///   asking.
/// - `again`: `screen`, accepted. `kill`: the desktop is killed. Then
///   `link-lost`.
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(initRustLib);
  const channel = MethodChannel('app.tawam/system');

  testWidgets('iPhone screen on the desktop', (tester) async {
    expect(Platform.isIOS, isTrue);
    await tester.pumpWidget(const TawamApp());
    await tester.pump();

    Future<Map<String, Object?>> screen([Map<String, Object?>? args]) async =>
        (await tester.runAsync(
          () => channel.invokeMapMethod<String, Object?>(
            'debugScreen',
            args ?? const {},
          ),
        ))!;

    /// Sizes the sender used, as seen while polling.
    final sizes = <String>{};

    Future<Map<String, Object?>> until(
      String what,
      bool Function(Map<String, Object?> state) done, {
      int seconds = 30,
    }) async {
      final start = DateTime.now();
      var state = await screen();
      while (!done(state)) {
        if (DateTime.now().difference(start) > Duration(seconds: seconds)) {
          fail('$what: $state');
        }
        await tester.pump(const Duration(milliseconds: 200));
        state = await screen();
        if (state['width'] != 0) {
          sizes.add('${state['width']}x${state['height']}');
        }
      }
      return state;
    }

    Future<void> wait(int seconds) async {
      for (var i = 0; i < seconds * 5; i++) {
        await tester.pump(const Duration(milliseconds: 200));
      }
    }

    void step(String name, [Map<String, Object?>? state]) {
      // ignore: avoid_print
      print('TAWAM_SCREEN $name ${state ?? ''}');
    }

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
    Future<void> connected() async {
      final since = DateTime.now();
      while (phoneState().desktops.firstOrNull?.link != LinkState.connected &&
          DateTime.now().difference(since) < const Duration(seconds: 30)) {
        await tester.pump(const Duration(milliseconds: 200));
      }
      expect(phoneState().desktops.firstOrNull?.link, LinkState.connected);
    }

    await connected();
    await tester.runAsync(
      () => setScreenSoundEnabled(
        desktopId: phoneState().desktops.first.info.id,
        enabled: true,
      ),
    );

    // Mirroring off: refused, nobody asked.
    await tester.runAsync(
      () => setScreenMirrorEnabled(
        desktopId: phoneState().desktops.first.info.id,
        enabled: false,
      ),
    );
    await screen({'pattern': true, 'answer': false});
    step('off');
    await wait(4);
    var state = await screen();
    expect(state['asks'], 0);
    expect(state['state'], 'idle');

    // The user says no.
    await tester.runAsync(
      () => setScreenMirrorEnabled(
        desktopId: phoneState().desktops.first.info.id,
        enabled: true,
      ),
    );
    step('ready');
    state = await until(
      'declined',
      (s) => s['asks'] == 1 && s['lastStop'] == 2,
    );
    expect(state['grants'], 0);
    expect(state['recordWaiting'], false);
    step('declined', state);

    // Yes: the record, the grant, the screen upright, turned, upright.
    await screen({'answer': true});
    step('yes');
    state = await until(
      'running',
      (s) => s['state'] == 'sharing' && (s['frames'] as int) >= 140,
      seconds: 60,
    );
    expect(state['grants'], 1);
    expect(state['recordWaiting'], false, reason: 'taken once, deleted');
    expect(sizes, containsAll(['880x1920', '1920x880']));
    // ignore: avoid_print
    print('TAWAM_SCREEN_MEMORY ${state['senderMemoryKB']} KB');
    step('running', state);
    state = await until('desktop stop', (s) => s['state'] == 'idle');
    expect(state['lastStop'], 2, reason: 'stopped there, not here');
    step('desktop-stop', state);

    // Stopped here, as the user stopping the broadcast does.
    await until(
      'running again',
      (s) => s['state'] == 'sharing' && (s['frames'] as int) >= 30,
    );
    state = await screen({'stop': true});
    expect(state['state'], 'idle');
    expect(state['lastStop'], 1);
    expect(state['recordWaiting'], false);

    // Accepted, but the broadcast isn't started: the picker waits.
    await screen({'pattern': false});
    step('phone-stop', state);
    state = await until(
      'picker',
      (s) => s['state'] == 'picking' && s['recordWaiting'] == true,
    );
    step('picker', state);
    await wait(3);
    state = await screen({'stop': true});
    expect(state['recordWaiting'], false, reason: 'wiped when cancelled');
    step('cancelled', state);

    // The real question shows; the app leaves the screen while it does:
    // refused.
    await screen({'pattern': true, 'ask': true});
    step('ask');
    state = await until('asking', (s) => s['state'] == 'asking');
    step('leave', state);
    state = await until(
      'refused in the background',
      (s) => s['lastStop'] == 5 && s['state'] == 'idle',
      seconds: 60,
    );
    expect(state['grants'], 3);
    expect(state['recordWaiting'], false);
    // Asked while still away: refused without asking.
    await screen({'answer': true});
    final asks = state['asks'];
    step('away', state);
    state = await until('back', (s) => s['inFront'] == true, seconds: 60);
    expect(state['asks'], asks);

    // The desktop goes away mid-session.
    await connected();
    step('again', state);
    await until(
      'running before the desktop goes',
      (s) => s['state'] == 'sharing' && (s['frames'] as int) >= 30,
      seconds: 60,
    );
    step('kill');
    state = await until(
      'desktop gone',
      (s) => s['state'] == 'idle',
      seconds: 120,
    );
    expect(state['recordWaiting'], false);
    step('link-lost', state);

    await tester.pumpWidget(const SizedBox.shrink());
  });
}
