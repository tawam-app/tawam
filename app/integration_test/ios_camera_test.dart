import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/rust/api/phone.dart';

/// The iPhone as the desktop's webcam, with a drawn picture: the simulator
/// has no camera. Pairs with the `desktop` example (`--code --auto-confirm`;
/// pass `--dart-define=TAWAM_CODE=`, `TAWAM_HOST` and `TAWAM_PORT`), then
/// prints `TAWAM_CAM step` at each step for a driver (scripts/ios-camera-e2e.py)
/// to type the desktop's side:
///
/// - `ready`: `camera`, which the phone's user declines.
/// - `yes`: `camera back`, accepted. `running`: `facing front`.
///   `switched`: `key`, `camera front` (a second request), then `stop`.
/// - `desktop-stop`: `camera`. The phone stops it itself, then `phone-stop`.
/// - `phone-stop`: `camera`. `leave`: send the app to the background and,
///   a few seconds later, back. `away` (still in the background): `camera`,
///   which the phone refuses. `back`: `camera`. `kill`: kill the desktop.
///   Then `link-lost`.
void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(initRustLib);
  const channel = MethodChannel('app.tawam/system');

  testWidgets('iPhone camera as the desktop webcam', (tester) async {
    expect(Platform.isIOS, isTrue);
    await tester.pumpWidget(const TawamApp());
    await tester.pump();

    Future<Map<String, Object?>> camera([Map<String, Object?>? args]) async =>
        (await tester.runAsync(
          () => channel.invokeMapMethod<String, Object?>(
            'debugCamera',
            args ?? const {},
          ),
        ))!;

    Future<Map<String, Object?>> until(
      String what,
      bool Function(Map<String, Object?> state) done, {
      int seconds = 30,
    }) async {
      final start = DateTime.now();
      var state = await camera();
      while (!done(state)) {
        if (DateTime.now().difference(start) > Duration(seconds: seconds)) {
          fail('$what: $state');
        }
        await tester.pump(const Duration(milliseconds: 200));
        state = await camera();
      }
      return state;
    }

    void step(String name, [Map<String, Object?>? state]) {
      // ignore: avoid_print
      print('TAWAM_CAM $name ${state ?? ''}');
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
      () => setCameraEnabled(
        desktopId: phoneState().desktops.first.info.id,
        enabled: true,
      ),
    );

    // The user says no.
    await camera({'pattern': true, 'answer': false});
    step('ready');
    var state = await until(
      'declined',
      (s) => s['asks'] == 1 && s['lastStop'] == 2,
    );
    step('declined', state);

    // Yes; switch; a keyframe; a second request; stopped on the desktop.
    await camera({'answer': true});
    step('yes');
    state = await until(
      'running',
      (s) => s['running'] == true && (s['frames'] as int) >= 90,
    );
    step('running', state);
    state = await until(
      'switched',
      (s) => s['facing'] == 2 && (s['frames'] as int) >= 60,
    );
    step('switched', state);
    state = await until(
      'desktop stop',
      (s) => s['running'] == false,
      seconds: 60,
    );
    expect(state['asks'], 2, reason: 'a second request takes over');
    step('desktop-stop', state);

    // Stopped on the phone, as its Stop button does.
    await until(
      'running again',
      (s) => s['running'] == true && (s['frames'] as int) >= 30,
    );
    state = await camera({'stop': true});
    expect(state['running'], false);
    expect(state['lastStop'], 1);
    step('phone-stop', state);

    // The app leaves the screen.
    await until(
      'running before leaving',
      (s) => s['running'] == true && (s['frames'] as int) >= 30,
    );
    step('leave');
    state = await until(
      'stopped by leaving',
      (s) => s['running'] == false && s['lastStop'] == 5,
      seconds: 60,
    );
    // Asked while away: refused without asking the user.
    step('away', state);
    state = await until('back', (s) => s['inFront'] == true, seconds: 60);
    expect(state['asks'], 4);
    step('back', state);

    // The link is lost mid-session.
    await connected();
    await until(
      'running before the link is lost',
      (s) => s['running'] == true && (s['frames'] as int) >= 30,
      seconds: 60,
    );
    step('kill');
    state = await until(
      'link lost',
      (s) => s['running'] == false,
      seconds: 120,
    );
    step('link-lost', state);

    await tester.pumpWidget(const SizedBox.shrink());
  });
}
