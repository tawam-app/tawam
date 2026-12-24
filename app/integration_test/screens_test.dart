// Renders each screen with made-up data, light and dark, to PNGs in
// build/screens/, for looking at the design: `just screens`. Runs as a real
// Linux app so text uses real fonts (widget tests draw boxes). Not a test of
// behavior; widget_test.dart does that.

import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/desktop_setup.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/call_dialog.dart';
import 'package:tawam/src/camera_window.dart';
import 'package:tawam/src/links_card.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/rust/frb_generated.dart';

import '../test/fakes.dart';

const phoneSize = Size(393, 852);
const desktopSize = Size(960, 720);

const noMedia = MirrorState(
  recording: false,
  phoneId: '',
  state: '',
  detail: '',
  width: 0,
  height: 0,
  control: '',
  dimmed: false,
  sound: '',
  facing: '',
  canSwitch: false,
  rotation: 0,
);

const pixel = PairedPhone(
  canMirror: true,
  canWebcam: true,
  charging: false,
  id: 'aa',
  shortId: 'PHON-EIDA-BCDE-FGHI',
  name: 'Pixel 8',
  platform: 'android',
  confirmed: true,
  connected: true,
);

final galaxy = PairedPhone(
  canMirror: true,
  canWebcam: true,
  charging: false,
  id: 'bb',
  shortId: 'GALA-XYAB-CDEF-GHIJ',
  name: 'Galaxy A54',
  platform: 'android',
  confirmed: true,
  connected: false,
  lastSeenMs: DateTime.now()
      .subtract(const Duration(minutes: 42))
      .millisecondsSinceEpoch,
);

const newPhone = PairedPhone(
  canMirror: true,
  canWebcam: true,
  charging: false,
  id: 'cc',
  shortId: 'NEWP-HONE-ABCD-EFGH',
  name: 'Redmi Note 13',
  platform: 'android',
  confirmed: false,
  connected: true,
);

DesktopState desktopState({
  List<PairedPhone> phones = const [],
  PairingWindow? pairing,
  MirrorState mirror = noMedia,
  MirrorState camera = noMedia,
}) => DesktopState(
  running: true,
  shortId: 'DESK-TOPI-DABC-DEFG',
  name: 'Workstation',
  port: 47120,
  addresses: const ['192.168.1.20'],
  phones: phones,
  pairing: pairing,
  replies: const [],
  mirror: mirror,
  camera: camera,
);

/// [pixel], with its controls: ringing to be found, or not.
PairedPhone pixelWithControls({bool ringing = false}) => PairedPhone(
  canMirror: true,
  canWebcam: true,
  charging: false,
  id: 'aa',
  shortId: 'PHON-EIDA-BCDE-FGHI',
  name: 'Pixel 8',
  platform: 'android',
  confirmed: true,
  connected: true,
  controls: PhoneControlsState(
    ringer: 'vibrate',
    mediaVolume: 40,
    torchAvailable: true,
    torch: ringing,
    brightness: 70,
    ringing: ringing,
  ),
);

PhoneState phone(
  LinkState link, {
  int attempt = 0,
  bool paired = true,
  bool power = false,
  bool wake = false,
}) => PhoneState(
  started: true,
  deviceId: 'PHON-EIDA-BCDE-FGHI',
  desktops: [
    if (paired)
      PairedDesktop(
        info: desktop,
        link: link,
        attempt: attempt,
        address: link == LinkState.connected ? '192.168.1.20' : null,
        rttMs: link == LinkState.connected ? 4 : null,
        lastConnectedMs: DateTime.now()
            .subtract(const Duration(minutes: 7))
            .millisecondsSinceEpoch,
        power: power,
        canWake: wake,
      ),
  ],
);

/// Three desktops, with made-up names: one together, one away, one that
/// doesn't answer this phone.
PhoneState severalDesktops() => phoneWith([
  pairedDesktop(0, name: 'Workstation', power: true),
  pairedDesktop(1, name: 'Studio Mac', link: LinkState.searching, attempt: 5),
  pairedDesktop(2, name: 'Living room PC', link: LinkState.refused),
]);

void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  final api = FakeRustLibApi();
  final out = Directory('build/screens')..createSync(recursive: true);
  var batteryUnrestricted = false;

  setUpAll(() {
    // No DEBUG ribbon: these shots also go on the website.
    WidgetsApp.debugAllowBannerOverride = false;
    RustLib.initMock(api: api);
    DesktopSetup.instance = FakeSetup().setup;
    binding.defaultBinaryMessenger.setMockMethodCallHandler(
      const MethodChannel('app.tawam/system'),
      (call) async => switch (call.method) {
        'isBatteryUnrestricted' => batteryUnrestricted,
        'canWriteDownloads' => true,
        'isControlServiceOn' => false,
        'notificationAccess' => true,
        'networkInfo' => {
          'lan': true,
          'vpn': false,
          'subnets': ['192.168.1.23/24'],
        },
        _ => null,
      },
    );
  });

  /// Pumps [app] at [size], lets [act] drive it, then saves it as [name].png.
  Future<void> shoot(
    WidgetTester tester,
    String name,
    Size size,
    Widget Function() app, {
    Future<void> Function(WidgetTester)? act,
  }) async {
    for (final brightness in Brightness.values) {
      final key = GlobalKey();
      tester.view.physicalSize = size * 2;
      tester.view.devicePixelRatio = 2;
      tester.platformDispatcher.platformBrightnessTestValue = brightness;
      await tester.pumpWidget(RepaintBoundary(key: key, child: app()));
      // Let streams, futures and the mark's intro settle.
      for (var i = 0; i < 20; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
      if (act != null) {
        await act(tester);
        for (var i = 0; i < 10; i++) {
          await tester.pump(const Duration(milliseconds: 100));
        }
      }
      final boundary =
          key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
      final image = await boundary.toImage(pixelRatio: 2);
      final png = await image.toByteData(format: ui.ImageByteFormat.png);
      File('${out.path}/$name-${brightness.name}.png')
          .writeAsBytesSync(png!.buffer.asUint8List());
      await tester.pumpWidget(const SizedBox());
    }
    tester.view.reset();
    tester.platformDispatcher.clearPlatformBrightnessTestValue();
  }

  Widget themed(Widget home) => MaterialApp(
    debugShowCheckedModeBanner: false,
    theme: tawamTheme(Brightness.light),
    darkTheme: tawamTheme(Brightness.dark),
    home: home,
  );

  Widget phoneApp() => const TawamApp(role: DeviceRole.phone);

  Widget desktopApp() => const TawamApp(role: DeviceRole.desktop);

  /// The desktop app showing [state] (its stream is broadcast, so it's sent
  /// once the app listens).
  Future<void> Function(WidgetTester) desktopShows(DesktopState state) =>
      (tester) async => api.desktopStates.add(state);

  Future<void> openSettings(WidgetTester tester) async {
    await tester.tap(find.byKey(const Key('open-settings')));
  }

  /// Settings, then the page of one group in it.
  Future<void> Function(WidgetTester) openSettingsPage(String page) =>
      (tester) async {
        await tester.tap(find.byKey(const Key('open-settings')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(Key('settings-$page')));
      };

  testWidgets('phone', (tester) async {
    api.onboarded = true;
    api.current = phone(LinkState.idle, paired: false);
    await shoot(tester, 'phone-unpaired', phoneSize, phoneApp);
    api.current = phone(LinkState.connected);
    await shoot(tester, 'phone-connected', phoneSize, phoneApp);
    batteryUnrestricted = true;
    await shoot(tester, 'phone-connected-battery-ok', phoneSize, phoneApp);
    batteryUnrestricted = false;
    api.current = phone(LinkState.connected, power: true);
    await shoot(tester, 'phone-desktop-power', phoneSize, phoneApp);
    api.current = phone(LinkState.searching, attempt: 5, wake: true);
    await shoot(tester, 'phone-wake-desktop', phoneSize, phoneApp);
    api.current = phone(LinkState.searching, attempt: 1);
    await shoot(tester, 'phone-searching', phoneSize, phoneApp);
    api.current = phone(LinkState.searching, attempt: 5);
    await shoot(tester, 'phone-offline', phoneSize, phoneApp);
    api.current = phone(LinkState.connected);
    await shoot(
      tester,
      'phone-settings',
      const Size(393, 1100),
      phoneApp,
      act: openSettings,
    );
    await shoot(
      tester,
      'phone-settings-clipboard',
      phoneSize,
      phoneApp,
      act: openSettingsPage('clipboard'),
    );
    api.current = phone(LinkState.idle, paired: false);
    await shoot(
      tester,
      'phone-pair-dialog',
      phoneSize,
      phoneApp,
      act: (tester) async => tester.tap(find.byKey(const Key('pair'))),
    );
    api.onboarded = false;
    await shoot(tester, 'phone-onboarding', phoneSize, phoneApp);
    api.onboarded = true;
  });

  testWidgets('phone with several desktops', (tester) async {
    api.onboarded = true;
    api.current = severalDesktops();
    // Not pumpAndSettle: the dots behind never come to rest.
    Future<void> Function(WidgetTester) tap(String key) =>
        (tester) => tester.tap(find.byKey(Key(key)));

    await shoot(tester, 'phone-several', phoneSize, phoneApp);
    await shoot(
      tester,
      'phone-desktop-page',
      const Size(393, 1100),
      phoneApp,
      act: tap('desktop-card-d0'),
    );
    await shoot(
      tester,
      'phone-choose-desktop',
      phoneSize,
      phoneApp,
      act: tap('send-files'),
    );
    await shoot(
      tester,
      'phone-settings-several',
      phoneSize,
      phoneApp,
      act: openSettings,
    );
  });

  testWidgets('desktop', (tester) async {
    await shoot(
      tester,
      'desktop-first-run',
      desktopSize,
      desktopApp,
      act: desktopShows(
        desktopState(
          pairing: const PairingWindow(
            code: '482913',
            link: 'tawam://pair?x',
            secondsLeft: 104,
          ),
        ),
      ),
    );
    await shoot(
      tester,
      'desktop-phones',
      desktopSize,
      desktopApp,
      act: (tester) async {
        api.desktopStates.add(
          desktopState(
            phones: [pixel, galaxy],
            camera: const MirrorState(
              recording: false,
              phoneId: 'aa',
              state: 'running',
              detail: '',
              width: 1280,
              height: 720,
              control: '',
              dimmed: false,
              sound: '',
              facing: 'back',
              canSwitch: true,
              rotation: 0,
            ),
          ),
        );
        await tester.pump(const Duration(milliseconds: 200));
        // As a window opening sees it: nothing yet, then these.
        api.transfers.add(const []);
        await tester.pump(const Duration(milliseconds: 100));
        api.transfers.add([
          const DesktopTransfer(
            id: 't1',
            phoneId: 'aa',
            incoming: true,
            name: 'IMG_2041.jpg',
            files: 12,
            done: 31000000,
            total: 52000000,
            state: 'active',
            detail: '',
          ),
          const DesktopTransfer(
            id: 't2',
            phoneId: 'aa',
            incoming: false,
            name: 'report.pdf',
            files: 1,
            done: 820000,
            total: 820000,
            state: 'done',
            detail: '',
          ),
        ]);
      },
    );
    for (final ringing in [false, true]) {
      await shoot(
        tester,
        ringing ? 'desktop-controls-ringing' : 'desktop-controls',
        const Size(960, 900),
        desktopApp,
        act: desktopShows(
          desktopState(phones: [pixelWithControls(ringing: ringing)]),
        ),
      );
    }
    await shoot(
      tester,
      'desktop-controls-narrow',
      const Size(420, 1000),
      desktopApp,
      act: desktopShows(desktopState(phones: [pixelWithControls()])),
    );
    await shoot(
      tester,
      'desktop-away',
      desktopSize,
      desktopApp,
      act: desktopShows(desktopState(phones: [galaxy])),
    );
    await shoot(
      tester,
      'desktop-not-running',
      desktopSize,
      desktopApp,
      act: (tester) async => api.desktopStates.add(
        DesktopState(
          running: false,
          shortId: '',
          name: '',
          port: 0,
          addresses: const [],
          phones: const [],
          replies: const [],
          mirror: noMedia,
          camera: noMedia,
        ),
      ),
    );
    await shoot(
      tester,
      'desktop-confirm',
      desktopSize,
      desktopApp,
      act: desktopShows(desktopState(phones: [pixel, newPhone])),
    );
    await shoot(
      tester,
      'desktop-settings',
      const Size(960, 900),
      desktopApp,
      act: (tester) async {
        api.desktopStates.add(desktopState(phones: [pixel]));
        await tester.pump(const Duration(milliseconds: 200));
        await openSettings(tester);
      },
    );
    await shoot(
      tester,
      'desktop-settings-clipboard',
      const Size(960, 720),
      desktopApp,
      act: (tester) async {
        api.desktopStates.add(desktopState(phones: [pixel]));
        await tester.pump(const Duration(milliseconds: 200));
        await openSettingsPage('clipboard')(tester);
      },
    );
    await shoot(
      tester,
      'desktop-send-link',
      const Size(460, 260),
      () => themed(SendLinkWindow(id: 'aa', close: () {})),
      act: desktopShows(desktopState(phones: [pixel])),
    );
    await shoot(
      tester,
      'desktop-call',
      const Size(460, 330),
      () => themed(CallWindow(number: 'tel:+15550100199', close: () {})),
      act: desktopShows(desktopState(phones: [pixel])),
    );
    await shoot(
      tester,
      'desktop-camera-setup',
      const Size(640, 480),
      () => themed(
        CameraWindow(
          id: 'aa',
          findDevice: () async => null,
          osRelease: () async => 'ID=fedora\n',
        ),
      ),
    );
  });
}
