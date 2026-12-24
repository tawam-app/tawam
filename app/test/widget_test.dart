import 'dart:async';
import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/controls_card.dart';
import 'package:tawam/src/appearance.dart';
import 'package:tawam/src/call_dialog.dart';
import 'package:tawam/src/desktop.dart';
import 'package:tawam/src/desktop_setup.dart';
import 'package:tawam/src/pair_band.dart';
import 'package:tawam/src/camera_setup.dart';
import 'package:tawam/src/camera_window.dart';
import 'package:tawam/src/connection.dart';
import 'package:tawam/src/files_card.dart';
import 'package:tawam/src/links_card.dart';
import 'package:tawam/src/media_card.dart';
import 'package:tawam/src/mirror_card.dart';
import 'package:tawam/src/mirror_health.dart';
import 'package:tawam/src/mirror_window.dart';
import 'package:tawam/src/notifications_card.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/reply_window.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/rust/frb_generated.dart';
import 'package:tawam/src/scan_screen.dart';
import 'package:tawam/src/time_ago.dart';

import 'fakes.dart';

/// On the settings list: opens the page of one group in it.
Future<void> openSettingsPage(WidgetTester tester, String page) async {
  final entry = find.byKey(Key('settings-$page'));
  await tester.scrollUntilVisible(entry, 100);
  await tester.tap(entry);
  await tester.pumpAndSettle();
}

/// Opens settings, then the page of one group in it ([page], as in its
/// `settings-…` key), if given.
Future<void> openSettings(WidgetTester tester, [String? page]) async {
  await tester.pumpAndSettle();
  await tester.tap(find.byKey(const Key('open-settings')));
  await tester.pumpAndSettle();
  if (page != null) await openSettingsPage(tester, page);
}

void main() {
  final api = FakeRustLibApi();
  final system = <String>[];
  // Android 8–9 without the storage permission when false.
  bool? canWriteDownloads;
  bool? notificationAccess;
  bool? makerSettings;
  String? startError;
  // Where Android stands on Tawam's notifications, the camera and the
  // sound's permission (Permissions.kt), and the camera after its dialog.
  var notificationState = 'granted';
  var cameraPermission = 'granted';
  var soundPermission = 'granted';
  var cameraAfterAsking = 'granted';
  // iOS: the camera refused in Settings.
  bool? iosCameraBlocked;
  final filesDir = Directory.systemTemp.createTempSync('tawam-files-');
  final setup = FakeSetup();
  setUpAll(() {
    RustLib.initMock(api: api);
    DesktopSetup.instance = setup.setup;
    // Breathing dots never settle.
    TwinDots.loop = false;
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(const MethodChannel('app.tawam/system'), (
          call,
        ) async {
          system.add(
            call.arguments == null
                ? call.method
                : '${call.method} ${call.arguments}',
          );
          return switch (call.method) {
            'isBatteryUnrestricted' => false,
            'canWriteDownloads' => canWriteDownloads,
            'hasNotificationAccess' => notificationAccess,
            'hasMakerSettings' => makerSettings,
            'filesDir' => filesDir.path,
            'startError' => startError,
            'isControlServiceOn' => false,
            'notificationState' => notificationState,
            'permissionState' =>
              call.arguments == 'camera' ? cameraPermission : soundPermission,
            'requestPermission' => cameraAfterAsking,
            'cameraBlocked' => iosCameraBlocked,
            'mayRestrictSettings' => false,
            'networkInfo' => {
              'lan': true,
              'vpn': false,
              'subnets': ['192.168.1.23/24'],
            },
            _ => null,
          };
        });
  });
  setUp(() {
    setup.reset();
    // Past the desktop's first run unless a test says otherwise.
    setup.setup.finishOnboarding();
    api.current = notStarted;
    api.onboarded = true;
    api.diagnosis = const Diagnosis(
      causes: [Cause.connected],
      port: 47120,
      tried: [],
    );
    api.calls.clear();
    system.clear();
    startError = null;
    notificationState = 'granted';
    cameraPermission = 'granted';
    soundPermission = 'granted';
    cameraAfterAsking = 'granted';
    iosCameraBlocked = null;
  });

  test('formatBytes', () {
    expect(formatBytes(1), '1 byte');
    expect(formatBytes(999), '999 bytes');
    expect(formatBytes(1500), '1.5 KB');
    expect(formatBytes(820000), '820 KB');
    expect(formatBytes(4200000000), '4.2 GB');
  });

  testWidgets('home page shows the tagline', (tester) async {
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    expect(find.text('Your phone and desktop, twinned.'), findsOneWidget);
    // No phone core running: no connection panel.
    expect(find.byKey(const Key('pair')), findsNothing);
  });

  testWidgets('says why when the phone core couldn\'t start', (tester) async {
    startError =
        'loading the device identity: the keystore that holds the device key '
        'failed: Android Keystore: KeyStoreException';
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    await tester.pumpAndSettle();
    expect(find.text('Tawam couldn\'t start'), findsOneWidget);
    expect(find.text(startError!), findsOneWidget);
    expect(find.text('Your phone and desktop, twinned.'), findsNothing);
    expect(find.byKey(const Key('pair')), findsNothing);
  });

  testWidgets('unbuilt phone features stay hidden', (tester) async {
    debugPhoneFeaturesReady = false;
    addTearDown(() => debugPhoneFeaturesReady = null);
    api.current = const PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [
        PairedDesktop(
          info: desktop,
          link: LinkState.connected,
          attempt: 0,
          power: false,
          canWake: false,
        ),
      ],
    );
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('send-clipboard')), findsNothing);
    expect(find.byKey(const Key('send-files')), findsNothing);
    await openSettings(tester);
    expect(find.byKey(const Key('settings-notifications')), findsNothing);
    expect(find.byKey(const Key('settings-clipboard')), findsNothing);
    expect(find.byKey(const Key('settings-files')), findsNothing);
  });

  testWidgets('paired, the home screen sends the clipboard and files', (
    tester,
  ) async {
    api.current = const PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [
        PairedDesktop(
          info: desktop,
          link: LinkState.connected,
          attempt: 0,
          power: false,
          canWake: false,
        ),
      ],
    );
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('send-clipboard')));
    await tester.tap(find.byKey(const Key('send-files')));
    await tester.pump();
    expect(
      system,
      containsAll(['sendClipboard', 'pickAndSendFiles {desktop: ab}']),
    );
  });

  testWidgets('follows the link from unpaired to connected', (tester) async {
    api.current = const PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [],
    );
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    expect(find.text('Not paired yet'), findsOneWidget);
    expect(find.text('This phone: WXYZ'), findsOneWidget);
    expect(find.byKey(const Key('pair')), findsOneWidget);

    api.emit(
      const PhoneState(
        started: true,
        deviceId: 'WXYZ',
        desktops: [
          PairedDesktop(
            info: desktop,
            link: LinkState.searching,
            attempt: 0,
            power: false,
            canWake: false,
          ),
        ],
      ),
    );
    await tester.pump();
    expect(find.text('Looking for Workstation…'), findsOneWidget);

    api.emit(
      const PhoneState(
        started: true,
        deviceId: 'WXYZ',
        desktops: [
          PairedDesktop(
            info: desktop,
            link: LinkState.searching,
            attempt: 5,
            power: false,
            canWake: false,
          ),
        ],
      ),
    );
    await tester.pump();
    expect(find.text('Workstation is away'), findsOneWidget);

    api.emit(
      const PhoneState(
        started: true,
        deviceId: 'WXYZ',
        desktops: [
          PairedDesktop(
            info: desktop,
            link: LinkState.connected,
            attempt: 0,
            address: '192.168.1.20:47120',
            rttMs: 4,
            power: false,
            canWake: false,
          ),
        ],
      ),
    );
    await tester.pump();
    expect(find.text('Together with Workstation'), findsOneWidget);
    expect(find.text('4 ms · 192.168.1.20:47120'), findsOneWidget);

    await openSettings(tester, 'desktop');
    expect(find.text('ABCD-EFGH-IJKL-MNOP'), findsOneWidget);
    await tester.tap(find.byKey(const Key('unpair')));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(FilledButton, 'Unpair'));
    await tester.pumpAndSettle();
    expect(api.unpairs, 1);
  });

  testWidgets('refused, the desktop stays paired until forgotten by hand', (
    tester,
  ) async {
    api.current = const PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [
        PairedDesktop(
          info: desktop,
          link: LinkState.refused,
          attempt: 0,
          power: false,
          canWake: false,
        ),
      ],
    );
    final unpairs = api.unpairs;
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    await tester.pumpAndSettle();
    expect(find.text('Workstation didn’t accept this phone'), findsOneWidget);
    expect(find.byKey(const Key('send-files')), findsOneWidget);

    await tester.tap(find.byKey(const Key('forget-desktop')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(api.unpairs, unpairs);

    await tester.tap(find.byKey(const Key('forget-desktop')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('forget-confirm')));
    await tester.pumpAndSettle();
    expect(api.unpairs, unpairs + 1);
  });

  group('desktop', () {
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

    DesktopState desktopState({
      bool running = true,
      List<PairedPhone> phones = const [],
      PairingWindow? pairing,
      List<ReplyRequest> replies = const [],
      MirrorState mirror = noMedia,
      MirrorState camera = noMedia,
    }) => DesktopState(
      running: running,
      shortId: 'DESK-TOPI-DABC-DEFG',
      name: 'Workstation',
      port: 47120,
      addresses: const ['192.168.1.20', 'fd00::5'],
      phones: phones,
      pairing: pairing,
      replies: replies,
      mirror: mirror,
      camera: camera,
    );

    const pixel = PairedPhone(
      canMirror: true,
      canWebcam: true,
      charging: false,
      id: 'aa',
      shortId: 'PHON-EIDA-BCDE-FGHI',
      name: 'Pixel',
      platform: 'android',
      confirmed: true,
      connected: true,
    );

    /// What the Linux runner sends when files are dragged onto the window.
    Future<void> drag(
      WidgetTester tester,
      String method, [
      Object? args,
    ]) async {
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/drop',
        const StandardMethodCodec().encodeMethodCall(MethodCall(method, args)),
        (_) {},
      );
      await tester.pumpAndSettle();
    }

    testWidgets('files dropped on the window go to the phone', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pump();

      await drag(tester, 'enter');
      expect(find.text('Drop to send to Pixel'), findsOneWidget);
      await drag(tester, 'leave');
      expect(find.byKey(const Key('drop-overlay')), findsNothing);

      await drag(tester, 'enter');
      await drag(tester, 'leave');
      await drag(tester, 'drop', ['/home/me/a.txt', '/home/me/Photos']);
      expect(api.calls.last, 'send aa /home/me/a.txt,/home/me/Photos');
      expect(find.text('Sending 2 items to Pixel'), findsOneWidget);
      expect(find.byKey(const Key('drop-overlay')), findsNothing);
    });

    testWidgets('with several phones, a drop asks which one', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      const tablet = PairedPhone(
        canMirror: true,
        canWebcam: true,
        charging: false,
        id: 'cc',
        shortId: 'TABL-ETID-ABCD-EFGH',
        name: 'Tablet',
        platform: 'android',
        confirmed: true,
        connected: false,
      );
      api.desktopStates.add(desktopState(phones: const [pixel, tablet]));
      await tester.pump();

      await drag(tester, 'enter');
      expect(find.text('Drop, then choose a phone'), findsOneWidget);
      await drag(tester, 'drop', ['/home/me/a.txt']);
      await tester.tap(find.byKey(const Key('drop-to-cc')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'send cc /home/me/a.txt');
      expect(find.text('Tablet gets 1 item when it connects'), findsOneWidget);
    });

    testWidgets('a drop with no phone paired says to pair one', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState());
      await tester.pump();
      await drag(tester, 'drop', ['/home/me/a.txt']);
      expect(find.text('Pair a phone to send files to it'), findsOneWidget);
      expect(api.calls.where((c) => c.startsWith('send')), isEmpty);
    });

    testWidgets('light, dark, or as the system is', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      Brightness now() =>
          Theme.of(tester.element(find.byType(DesktopPanel))).brightness;
      expect(now(), Brightness.light);
      await tester.tap(find.byKey(const Key('appearance')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('appearance-dark')));
      await tester.pumpAndSettle();
      expect(now(), Brightness.dark);
      Appearance.instance.pick(ThemeMode.system);
      await tester.pumpAndSettle();
      expect(now(), Brightness.light);
    });

    testWidgets('first run: what Tawam is and this desktop, then pairing', (
      tester,
    ) async {
      setup.reset();
      setup.tel = 'org.kde.kdeconnect.handler.desktop';
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState());
      await tester.pumpAndSettle();
      expect(
        find.byKey(const Key('desktop-onboarding-welcome')),
        findsOneWidget,
      );
      expect(api.calls, isNot(contains('start')), reason: 'not yet');

      Future<void> next() async {
        await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
        await tester.tap(find.byKey(const Key('onboarding-action')));
        await tester.pumpAndSettle();
      }

      await next();
      expect(find.byKey(const Key('desktop-onboarding-phone')), findsOneWidget);
      expect(find.bySemanticsLabel('QR code for tawam.app'), findsOneWidget);
      await next();
      expect(find.byKey(const Key('desktop-onboarding-setup')), findsOneWidget);
      expect(
        find.text(
          'KDE Connect opens them now. Turn on to ring on your phone '
          'instead',
        ),
        findsOneWidget,
      );

      Finder telSwitch() => find.descendant(
        of: find.byKey(const Key('setup-tel')),
        matching: find.byType(Switch),
      );
      expect(tester.widget<Switch>(telSwitch()).value, isFalse);
      await tester.ensureVisible(find.byKey(const Key('setup-tel')));
      await tester.tap(find.byKey(const Key('setup-tel')));
      await tester.pumpAndSettle();
      expect(
        setup.runs,
        contains(
          'xdg-mime default app.tawam.Desktop.desktop '
          'x-scheme-handler/tel',
        ),
      );
      expect(tester.widget<Switch>(telSwitch()).value, isTrue);

      // Off gives the links back to KDE Connect.
      await tester.tap(find.byKey(const Key('setup-tel')));
      await tester.pumpAndSettle();
      expect(setup.tel, 'org.kde.kdeconnect.handler.desktop');
      expect(tester.widget<Switch>(telSwitch()).value, isFalse);

      await tester.ensureVisible(find.byKey(const Key('setup-autostart')));
      await tester.tap(find.byKey(const Key('setup-autostart')));
      await tester.pumpAndSettle();
      expect(
        File(
          '${setup.home.path}/.config/autostart/'
          'app.tawam.Desktop.Daemon.desktop',
        ).existsSync(),
        isTrue,
      );

      await next();
      expect(setup.setup.onboarded, isTrue);
      expect(api.calls, contains('start'), reason: 'pairing opens');
    });

    testWidgets('no first run once a phone is paired', (tester) async {
      setup.reset();
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('desktop-onboarding-welcome')), findsNothing);
      expect(find.byKey(const Key('desktop-setup')), findsNothing);
    });

    testWidgets('pairing says where to get the app and what blocks it', (
      tester,
    ) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(
        desktopState(
          pairing: const PairingWindow(
            code: '123456',
            link: '',
            secondsLeft: 120,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('pairing-install')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('not-showing-up')));
      await tester.tap(find.byKey(const Key('not-showing-up')));
      await tester.pumpAndSettle();
      expect(
        find.text(
          Platform.isMacOS
              ? 'Both need to be on the same network, and not a guest one. If they '
                    'are, this Mac’s firewall is the usual cause: allow Tawam in System '
                    'Settings, Network, Firewall. UDP 47120 is Tawam; UDP 5353 is how '
                    'the phone finds this Mac.'
              : 'sudo ufw allow 47120/udp && sudo ufw allow mdns',
        ),
        findsOneWidget,
      );
    });

    testWidgets('says so when the daemon is away', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(running: false));
      await tester.pump();
      expect(find.text('The Tawam service isn’t running'), findsOneWidget);
    });

    testWidgets('pairing opens by itself until a phone is paired', (
      tester,
    ) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(running: false));
      await tester.pump();
      expect(api.calls, isEmpty, reason: 'no daemon to ask');
      api.desktopStates.add(desktopState());
      await tester.pump();
      expect(api.calls, ['start']);
      // Closed (or expired): it stays closed until asked.
      api.desktopStates.add(desktopState());
      await tester.pump();
      expect(api.calls, ['start']);
      await tester.tap(find.byKey(const Key('start-pairing')));
      expect(api.calls, ['start', 'start']);
    });

    testWidgets('a desktop with phones doesn’t open pairing', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pump();
      expect(api.calls, isEmpty);
    });

    testWidgets('pairing shows the code, address and countdown', (
      tester,
    ) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState());
      await tester.pump();
      expect(api.calls, ['start']);

      api.desktopStates.add(
        desktopState(
          pairing: const PairingWindow(
            code: '123456',
            link: 'tawam://pair?v=1',
            secondsLeft: 102,
          ),
        ),
      );
      await tester.pump();
      expect(find.text('123 456'), findsOneWidget);
      expect(find.byKey(const Key('pairing-qr')), findsOneWidget);
      expect(find.text('192.168.1.20'), findsOneWidget);
      expect(find.text('Closes in 1:42'), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('cancel-pairing')));
      await tester.tap(find.byKey(const Key('cancel-pairing')));
      expect(api.calls, ['start', 'cancel']);
    });

    testWidgets('a new phone waits for Allow; paired phones show status', (
      tester,
    ) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(
        desktopState(
          phones: const [
            PairedPhone(
              canMirror: true,
              canWebcam: true,
              charging: false,
              id: 'bb',
              shortId: 'NEWP-HONE-ABCD-EFGH',
              name: 'Galaxy',
              platform: 'android',
              confirmed: false,
              connected: true,
            ),
            pixel,
          ],
        ),
      );
      await tester.pump();
      expect(find.text('Galaxy wants to connect'), findsOneWidget);
      expect(find.textContaining('NEWP-HONE-ABCD-EFGH'), findsOneWidget);
      expect(find.text('Together with Pixel'), findsOneWidget);

      await tester.ensureVisible(find.byKey(const Key('reject')));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('confirm-name')),
        ' Work phone ',
      );
      await tester.tap(find.byKey(const Key('confirm')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('reject')));
      expect(api.calls, ['rename bb Work phone', 'confirm bb', 'unpair bb']);

      // Back to the top: the band's menu, under the app bar otherwise.
      await tester.drag(find.byType(Scrollable).first, const Offset(0, 2000));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-menu-aa')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('rename-aa')));
      await tester.pumpAndSettle();
      await tester.enterText(find.byKey(const Key('rename-name')), 'Mine');
      await tester.tap(find.byKey(const Key('rename-save')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'rename aa Mine');

      // Back to the top: the band's menu, under the app bar otherwise.
      await tester.drag(find.byType(Scrollable).first, const Offset(0, 2000));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-menu-aa')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('unpair-aa')));
      await tester.pumpAndSettle();
      await tester.tap(find.widgetWithText(FilledButton, 'Unpair'));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'unpair aa');
    });

    testWidgets('clipboard switches save each direction', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await openSettings(tester, 'clipboard');
      await tester.ensureVisible(find.byKey(const Key('clipboard-send')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('clipboard-send')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop clipboard send=false receive=true');
      await tester.tap(find.byKey(const Key('clipboard-receive')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop clipboard send=false receive=false');
      api.clipboard = const ClipboardSettings(
        send: true,
        receive: true,
        available: true,
      );
    });

    testWidgets('notifications switch, and where replies work', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await openSettings(tester, 'notifications');
      await tester.scrollUntilVisible(
        find.byKey(const Key('desktop-notifications-show')),
        100,
      );
      expect(find.textContaining('Reply opens a small window'), findsOneWidget);
      await tester.tap(find.byKey(const Key('desktop-notifications-show')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop notifications false');
    });

    Widget mediaCard({required bool macos}) => MaterialApp(
      home: Scaffold(
        body: SingleChildScrollView(child: DesktopMediaCard(macos: macos)),
      ),
    );

    testWidgets('music and calls switches', (tester) async {
      await tester.pumpWidget(mediaCard(macos: false));
      await tester.pumpAndSettle();
      await tester.scrollUntilVisible(
        find.byKey(const Key('desktop-media-share')),
        100,
      );
      Future<void> tap(String key) async {
        await tester.ensureVisible(find.byKey(Key(key)));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(Key(key)));
      }

      await tap('desktop-media-resume');
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop media true false false 20 true');
      await tap('desktop-media-turn-down');
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop media true false true 20 true');
      // Playing again is for pausing; the volume comes back anyway.
      expect(find.byKey(const Key('desktop-media-resume')), findsNothing);
      expect(find.text('20 %'), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('desktop-media-volume')));
      await tester.pumpAndSettle();
      await tester.drag(
        find.byKey(const Key('desktop-media-volume')),
        const Offset(-1000, 0),
      );
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop media true false true 5 true');
      await tap('desktop-media-nothing');
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop media false false true 5 true');
      expect(find.byKey(const Key('desktop-media-volume')), findsNothing);
      await tap('desktop-media-share');
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop media false false true 5 false');
      api.desktopMedia = defaultDesktopMedia;
    });

    testWidgets('turning down says when it can only pause', (tester) async {
      api.desktopMedia = const DesktopMediaSettings(
        pauseForCalls: true,
        resumeAfterCall: true,
        turnDown: true,
        callVolume: 30,
        turnDownAvailable: false,
        share: true,
      );
      await tester.pumpWidget(mediaCard(macos: false));
      await tester.pumpAndSettle();
      await tester.scrollUntilVisible(
        find.byKey(const Key('desktop-media-volume-note')),
        100,
      );
      expect(find.text('30 %'), findsOneWidget);
      expect(find.textContaining('pactl is missing'), findsOneWidget);
      api.desktopMedia = defaultDesktopMedia;
    });

    testWidgets('a Mac only turns down, and shows the phone in Now Playing', (
      tester,
    ) async {
      await tester.pumpWidget(mediaCard(macos: true));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('desktop-media-macos')), findsOneWidget);
      // Pausing does nothing there: said so, and no playing again after.
      expect(find.byKey(const Key('desktop-media-no-pause')), findsOneWidget);
      expect(find.byKey(const Key('desktop-media-resume')), findsNothing);
      final calls = api.calls.length;
      await tester.tap(find.byKey(const Key('desktop-media-pause')));
      await tester.pumpAndSettle();
      expect(api.calls.length, calls);
      await tester.tap(find.byKey(const Key('desktop-media-turn-down')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'desktop media true true true 20 true');
      await tester.ensureVisible(
        find.byKey(const Key('desktop-media-volume-note')),
      );
      expect(find.textContaining('the Mac’s whole volume'), findsOneWidget);
      // The Mac's own players can't go to the phone.
      final share = tester.widget<SwitchListTile>(
        find.byKey(const Key('desktop-media-share')),
      );
      expect(share.value, isFalse);
      expect(share.onChanged, isNull);
      expect(
        find.textContaining('Control Center’s Now Playing'),
        findsOneWidget,
      );
      api.desktopMedia = defaultDesktopMedia;
    });

    testWidgets('send files, and transfers with progress', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('send-files-aa')));
      expect(api.calls.last, 'pick aa');
      expect(find.byKey(const Key('transfers-card')), findsNothing);

      // The window opens on the list as it is: nothing yet.
      api.transfers.add(const []);
      await tester.pump();
      api.transfers.add(const [
        DesktopTransfer(
          id: 't1',
          phoneId: 'aa',
          incoming: true,
          name: 'video.mp4',
          files: 3,
          done: 1500000,
          total: 3000000,
          state: 'active',
          detail: '',
        ),
        DesktopTransfer(
          id: 't2',
          phoneId: 'aa',
          incoming: true,
          name: 'photo.jpg',
          files: 1,
          done: 1000,
          total: 1000,
          state: 'done',
          detail: '',
        ),
        DesktopTransfer(
          id: 't3',
          phoneId: 'aa',
          incoming: false,
          name: 'notes.txt',
          files: 1,
          done: 0,
          total: 10,
          state: 'refused',
          detail: 'The phone has receiving files turned off',
        ),
        DesktopTransfer(
          id: 't4',
          phoneId: 'aa',
          incoming: false,
          name: 'big.iso',
          files: 1,
          done: 5000,
          total: 10000,
          state: 'active',
          detail: 'Waiting for the phone to come back',
        ),
      ]);
      // Not pumpAndSettle: a finished row's ring runs down for seconds.
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('video.mp4 and 2 more'), findsOneWidget);
      expect(find.text('1.5 MB of 3.0 MB'), findsOneWidget);
      expect(find.text('Received from Pixel'), findsOneWidget);
      expect(
        find.text('5.0 KB of 10 KB · Waiting for the phone to come back'),
        findsOneWidget,
      );
      expect(
        find.text('The phone has receiving files turned off'),
        findsOneWidget,
      );
      await tester.ensureVisible(find.byKey(const Key('cancel-t1')));
      await tester.pump(const Duration(milliseconds: 500));
      await tester.tap(find.byKey(const Key('cancel-t1')));
      await tester.ensureVisible(find.byKey(const Key('show-t2')));
      await tester.pump(const Duration(milliseconds: 500));
      await tester.tap(find.byKey(const Key('show-t2')));
      await tester.pump(const Duration(milliseconds: 500));
      // Done: a check in a ring that runs down.
      expect(find.byKey(const Key('finished-t2')), findsOneWidget);
      expect(find.byKey(const Key('finished-t1')), findsNothing);
      expect(api.calls.sublist(api.calls.length - 2), [
        'cancel transfer t1',
        'show transfer t2',
      ]);
      expect(
        find.byKey(const Key('show-t3')),
        findsNothing,
        reason: 'nothing saved',
      );

      // Finished ones leave the list: done soon, failed a little later.
      await tester.pump(const Duration(seconds: 8));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('Received from Pixel'), findsNothing);
      expect(
        find.text('The phone has receiving files turned off'),
        findsOneWidget,
      );
      await tester.pump(const Duration(seconds: 30));
      await tester.pumpAndSettle();
      expect(
        find.text('The phone has receiving files turned off'),
        findsNothing,
      );
      expect(find.text('video.mp4 and 2 more'), findsOneWidget);

      await openSettings(tester, 'files');
      await tester.scrollUntilVisible(
        find.byKey(const Key('files-receive')),
        100,
      );
      expect(find.text('/home/me/Downloads/Tawam'), findsOneWidget);
      expect(find.byKey(const Key('files-dir-reset')), findsNothing);
      await tester.tap(find.byKey(const Key('files-receive')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'receive files false');
      api.filesReceive = true;

      // Another folder, then back to the default.
      await tester.tap(find.byKey(const Key('files-dir-change')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'pick files dir');
      expect(find.text('/data/Phone'), findsOneWidget);
      await tester.tap(find.byKey(const Key('files-dir-reset')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'reset files dir');
      expect(find.text('/home/me/Downloads/Tawam'), findsOneWidget);
      expect(find.byKey(const Key('files-dir-reset')), findsNothing);
    });

    testWidgets('clipboard explains a desktop without background access', (
      tester,
    ) async {
      api.clipboard = const ClipboardSettings(
        send: true,
        receive: true,
        available: false,
      );
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await openSettings(tester, 'clipboard');
      expect(find.textContaining('in the background'), findsOneWidget);
      expect(find.byKey(const Key('clipboard-send')), findsNothing);
      api.clipboard = const ClipboardSettings(
        send: true,
        receive: true,
        available: true,
      );
    });

    testWidgets('links: ask first by default, or open, or off', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await openSettings(tester, 'links');
      await tester.scrollUntilVisible(find.byKey(const Key('links-off')), 100);
      // The page's bar names it; the card's own title stays out.
      expect(find.text('Links from your phone'), findsNothing);
      await tester.ensureVisible(find.byKey(const Key('links-open')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('links-open')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'links open');
      await tester.ensureVisible(find.byKey(const Key('links-off')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('links-off')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'links off');
      api.desktopLinkChoice = LinkChoice.ask;
    });

    testWidgets('send the clipboard to a connected phone', (tester) async {
      // The window's own width: the tiles in one row.
      tester.view.physicalSize = const Size(1280, 800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(
        desktopState(
          phones: const [
            pixel,
            PairedPhone(
              canMirror: true,
              canWebcam: true,
              charging: false,
              id: 'bb',
              shortId: 'GALA-XYAB-CDEF-GHIJ',
              name: 'Galaxy',
              platform: 'android',
              confirmed: true,
              connected: false,
            ),
          ],
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('send-clipboard-aa')));
      await tester.pumpAndSettle();
      expect(api.calls, contains('send clipboard aa'));
      expect(find.text('Sent your clipboard to Pixel'), findsOneWidget);
      // Away: nothing to send it to.
      await tester.tap(find.byKey(const Key('pick-bb')));
      await tester.pumpAndSettle();
      expect(find.text('Galaxy is away'), findsOneWidget);
      await tester.tap(find.byKey(const Key('send-clipboard-bb')));
      await tester.pumpAndSettle();
      expect(api.calls, isNot(contains('send clipboard bb')));
      await tester.tap(find.byKey(const Key('pick-aa')));
      await tester.pumpAndSettle();

      api.clipboardError = 'there’s nothing to send on the clipboard';
      await tester.tap(find.byKey(const Key('send-clipboard-aa')));
      await tester.pumpAndSettle();
      expect(
        find.text('there’s nothing to send on the clipboard'),
        findsOneWidget,
      );
      api.clipboardError = null;
    });

    testWidgets('the tray’s link window sends, then closes', (tester) async {
      var closed = false;
      await tester.pumpWidget(
        MaterialApp(
          home: SendLinkWindow(id: 'aa', close: () => closed = true),
        ),
      );
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      expect(find.text('Send a link to Pixel'), findsOneWidget);
      await tester.enterText(
        find.byKey(const Key('send-link-url')),
        'example.com/a',
      );
      await tester.tap(find.byKey(const Key('send-link-submit')));
      await tester.pumpAndSettle();
      expect(api.calls, contains('send link aa https://example.com/a'));
      expect(closed, isTrue);
    });

    testWidgets('send a link to a phone', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('send-link-aa')));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('send-link-url')),
        'javascript:alert(1)',
      );
      await tester.tap(find.byKey(const Key('send-link-submit')));
      await tester.pumpAndSettle();
      expect(find.textContaining('only web and email'), findsOneWidget);
      // A bare name means the website.
      await tester.enterText(
        find.byKey(const Key('send-link-url')),
        'example.com/page',
      );
      await tester.tap(find.byKey(const Key('send-link-submit')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'send link aa https://example.com/page');
      expect(find.byKey(const Key('send-link-url')), findsNothing);
    });

    testWidgets('send a number to call from a phone', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('call-aa')));
      await tester.pumpAndSettle();
      expect(find.text('Call on Pixel'), findsOneWidget);
      expect(find.byKey(const Key('call-phone')), findsNothing);
      await tester.enterText(find.byKey(const Key('call-number')), '*#06#');
      await tester.tap(find.byKey(const Key('call-submit')));
      await tester.pumpAndSettle();
      expect(find.text('That isn’t a number to call'), findsOneWidget);
      await tester.enterText(
        find.byKey(const Key('call-number')),
        '+1 555 010 0199',
      );
      await tester.tap(find.byKey(const Key('call-submit')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'send link aa tel:+1 555 010 0199');
      expect(find.text('Sent to Pixel: tap Call there'), findsOneWidget);
    });

    testWidgets('a clicked tel: link asks which phone, then sends', (
      tester,
    ) async {
      const tablet = PairedPhone(
        canMirror: true,
        canWebcam: true,
        charging: false,
        id: 'cc',
        shortId: 'TABL-ETID-ABCD-EFGH',
        name: 'Tablet',
        platform: 'android',
        confirmed: true,
        connected: false,
      );
      var closed = false;
      await tester.pumpWidget(
        MaterialApp(
          home: CallWindow(
            number: 'tel:+44%2020%207946%200958',
            close: () => closed = true,
          ),
        ),
      );
      api.desktopStates.add(desktopState(phones: const [tablet, pixel]));
      await tester.pumpAndSettle();
      expect(find.text('Call on your phone'), findsOneWidget);
      expect(find.text('+44 20 7946 0958'), findsOneWidget);
      // The connected one first; the other is a pick away.
      expect(find.text('Pixel'), findsOneWidget);
      await tester.tap(find.byKey(const Key('call-phone')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Tablet').last);
      await tester.pumpAndSettle();
      expect(find.text('Tablet gets it when it connects.'), findsOneWidget);
      await tester.tap(find.byKey(const Key('call-submit')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'send link cc tel:+44 20 7946 0958');
      expect(closed, isTrue);
    });

    testWidgets('a call window with no phone says to pair one', (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          home: CallWindow(number: 'tel:112', close: () {}),
        ),
      );
      api.desktopStates.add(desktopState(phones: const []));
      await tester.pumpAndSettle();
      expect(find.text('Pair a phone with Tawam first.'), findsOneWidget);
      expect(find.byKey(const Key('call-submit')), findsNothing);
    });

    testWidgets('a reply window shows the message, sends, then closes', (
      tester,
    ) async {
      const request = ReplyRequest(
        id: '7',
        phone: 'Pixel',
        app: 'Signal',
        title: 'Sam',
        text: 'Lunch?',
      );
      var closed = 0;
      await tester.pumpWidget(
        MaterialApp(
          home: ReplyWindow(id: '7', close: () => closed++),
        ),
      );
      api.desktopStates.add(
        desktopState(phones: const [pixel], replies: const [request]),
      );
      await tester.pumpAndSettle();
      expect(find.text('Sam'), findsOneWidget);
      expect(find.text('Signal on Pixel'), findsOneWidget);
      expect(find.text('Lunch?'), findsOneWidget);
      // The main window's panels aren't in it.
      expect(find.byKey(const Key('start-pairing')), findsNothing);
      await tester.enterText(find.byKey(const Key('reply-text')), 'Sure ');
      await tester.tap(find.byKey(const Key('reply-send')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'reply 7 Sure');
      expect(closed, 1);
    });

    testWidgets('a reply window: cancel, or one no longer waiting', (
      tester,
    ) async {
      const request = ReplyRequest(
        id: '8',
        phone: 'Pixel',
        app: 'Signal',
        title: 'Alex',
        text: 'Hi',
      );
      var closed = 0;
      await tester.pumpWidget(
        MaterialApp(
          home: ReplyWindow(id: '8', close: () => closed++),
        ),
      );
      api.desktopStates.add(desktopState(replies: const [request]));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'cancel reply 8');
      expect(closed, 1);

      await tester.pumpWidget(
        MaterialApp(
          home: ReplyWindow(
            key: const Key('9'),
            id: '9',
            close: () => closed++,
          ),
        ),
      );
      api.desktopStates.add(desktopState(replies: const [request]));
      await tester.pumpAndSettle();
      expect(find.text('This reply is no longer waiting.'), findsOneWidget);
    });

    MirrorState mirror(
      String state, [
      String detail = '',
      String control = '',
      bool dimmed = false,
      String sound = '',
    ]) => MirrorState(
      recording: false,
      phoneId: 'aa',
      state: state,
      detail: detail,
      width: 864,
      height: 1920,
      control: control,
      dimmed: dimmed,
      sound: sound,
      facing: '',
      canSwitch: false,
      rotation: 0,
    );

    testWidgets('"Show its screen" opens the mirror window', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('mirror-aa')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'mirror aa');
    });

    testWidgets('the mirror window’s badge says how the video does', (
      tester,
    ) async {
      var stats = const MirrorStats(fps: 118, kbps: 14240, lateMs: 5);
      var away = false;
      await tester.pumpWidget(
        MaterialApp(
          home: Center(
            child: MirrorHealth(
              stats: () async => away ? throw StateError('away') : stats,
            ),
          ),
        ),
      );
      expect(find.byKey(const Key('mirror-health')), findsNothing);
      Future<void> second() async {
        await tester.pump(const Duration(seconds: 1));
        await tester.pump();
      }

      await second();
      expect(find.text('118 fps · 14.2 Mb/s'), findsOneWidget);
      expect(find.bySemanticsLabel(RegExp('Network good')), findsOneWidget);
      // Falling behind.
      stats = const MirrorStats(fps: 70, kbps: 4000, lateMs: 140);
      await second();
      expect(find.bySemanticsLabel(RegExp('Network poor')), findsOneWidget);
      expect(find.byTooltip(RegExp('140 ms behind')), findsOneWidget);
      // Small, and back.
      await tester.tap(find.byKey(const Key('mirror-health')));
      await tester.pump();
      expect(find.textContaining('fps'), findsNothing);
      await tester.tap(find.byKey(const Key('mirror-health')));
      await tester.pump();
      expect(find.textContaining('70 fps'), findsOneWidget);
      // tawamd went away.
      away = true;
      await second();
      expect(find.byKey(const Key('mirror-health')), findsNothing);
    });

    testWidgets('"Use its camera" opens the camera window', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('camera-aa')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'camera aa');
    });

    MirrorState camera(
      String state, {
      String facing = 'back',
      bool canSwitch = true,
      int rotation = 0,
      String detail = '',
    }) => MirrorState(
      recording: false,
      phoneId: 'aa',
      state: state,
      detail: detail,
      width: 1280,
      height: 720,
      control: '',
      dimmed: false,
      sound: '',
      facing: facing,
      canSwitch: canSwitch,
      rotation: rotation,
    );

    testWidgets('a camera window without the Tawam camera installs it', (
      tester,
    ) async {
      String? device;
      var starts = 0;
      var installing = Completer<CameraInstall>();
      const channel = MethodChannel('tawam/mirror');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        (call) async => call.method == 'start' ? 6 : null,
      );
      await tester.pumpWidget(
        MaterialApp(
          home: CameraWindow(
            id: 'aa',
            states: const Stream.empty(),
            start: (id) async => 40 + starts++,
            stop: () async {},
            findDevice: () async => device,
            osRelease: () async => 'ID=fedora\n',
            macos: false,
            install: (osRelease) {
              expect(osRelease, 'ID=fedora\n');
              return installing.future;
            },
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('camera-setup')), findsOneWidget);
      // No commands to paste.
      expect(find.textContaining('sudo'), findsNothing);
      expect(find.text('Do it by hand'), findsNothing);
      await tester.tap(find.byKey(const Key('camera-install')));
      await tester.pump();
      expect(find.byKey(const Key('camera-installing')), findsOneWidget);
      expect(find.byKey(const Key('camera-install')), findsNothing);
      // It didn't work: why, and only then the way by hand.
      installing.complete(
        const CameraInstall.failed('No package.', log: 'E: no such package'),
      );
      installing = Completer();
      await tester.pumpAndSettle();
      expect(find.text('No package.'), findsOneWidget);
      await tester.tap(find.text('Do it by hand'));
      await tester.pumpAndSettle();
      expect(find.textContaining('akmod-v4l2loopback'), findsOneWidget);
      expect(starts, 0);
      // Made: it starts by itself.
      await tester.tap(find.byKey(const Key('camera-install')));
      await tester.pump();
      device = '/dev/video42';
      installing.complete(const CameraInstall.done());
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('camera-setup')), findsNothing);
      expect(starts, 1);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
    });

    testWidgets('on Windows the setup is registering the camera', (
      tester,
    ) async {
      await tester.pumpWidget(
        MaterialApp(
          home: CameraWindow(
            id: 'aa',
            states: const Stream.empty(),
            start: (id) async => 40,
            stop: () async {},
            findDevice: () async => null,
            osRelease: () async => 'ID=fedora\n',
            windows: true,
            macos: false,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('camera-setup')), findsOneWidget);
      expect(find.textContaining('install for all users'), findsOneWidget);
      expect(find.textContaining('v4l2loopback'), findsNothing);
    });

    testWidgets('a camera window feeds the device, turned upright', (
      tester,
    ) async {
      const channel = MethodChannel('tawam/mirror');
      final runner = <String>[];
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
        call,
      ) async {
        runner.add('${call.method} ${call.arguments}');
        return call.method == 'start' ? 6 : null;
      });
      final states = StreamController<DesktopState>();
      final switches = <String>[];
      await tester.pumpWidget(
        MaterialApp(
          home: CameraWindow(
            id: 'aa',
            states: states.stream,
            start: (id) async => 41,
            stop: () async {},
            switchTo: (facing) async => switches.add(facing),
            findDevice: () async => '/dev/video42',
            macos: false,
          ),
        ),
      );
      states.add(desktopState(phones: const [pixel], camera: camera('asking')));
      await tester.pumpAndSettle();
      expect(find.text('Accept on Pixel'), findsOneWidget);
      expect(runner, [
        'start {fd: 41, device: /dev/video42, width: 1280, height: 720}',
        'direction identity',
      ]);
      states.add(
        desktopState(
          phones: const [pixel],
          camera: camera('running', rotation: 90),
        ),
      );
      await tester.pumpAndSettle();
      expect(runner.last, 'direction 90r');
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [720, 1280]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('camera-picture')), findsOneWidget);
      await tester.tap(find.byKey(const Key('camera-mirror')));
      await tester.pumpAndSettle();
      expect(runner.last, 'direction ul-lr');
      await tester.tap(find.byKey(const Key('camera-switch')));
      await tester.pumpAndSettle();
      expect(switches, ['front']);
      states.add(
        desktopState(
          phones: const [pixel],
          camera: camera('stopped', detail: 'Stopped on the phone'),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('The camera stopped'), findsOneWidget);
      expect(find.text('Stopped on the phone'), findsOneWidget);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
      await states.close();
    });

    testWidgets('on a Mac the camera shows in its window only', (tester) async {
      const channel = MethodChannel('tawam/mirror');
      final runner = <String>[];
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
        call,
      ) async {
        runner.add('${call.method} ${call.arguments}');
        return call.method == 'start' ? 6 : null;
      });
      final states = StreamController<DesktopState>();
      var looked = false;
      await tester.pumpWidget(
        MaterialApp(
          home: CameraWindow(
            id: 'aa',
            states: states.stream,
            start: (id) async => 41,
            stop: () async {},
            findDevice: () async {
              looked = true;
              return null;
            },
            macos: true,
          ),
        ),
      );
      states.add(
        desktopState(
          phones: const [pixel],
          camera: camera('running', rotation: 270),
        ),
      );
      await tester.pumpAndSettle();
      // No device to look for or set up: it starts, and turns the picture.
      expect(looked, isFalse);
      expect(find.byKey(const Key('camera-setup')), findsNothing);
      expect(runner, ['start {fd: 41}', 'direction identity', 'direction 90l']);
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [720, 1280]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('camera-picture')), findsOneWidget);
      expect(
        find.text(
          'Only this window shows it: other apps on a Mac can’t use it as a '
          'camera yet',
        ),
        findsOneWidget,
      );
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
      await states.close();
    });

    test('camera setup commands follow the distro', () {
      expect(
        cameraSetupCommands('ID=debian\n').first,
        'sudo apt install v4l2loopback-dkms',
      );
      expect(
        cameraSetupCommands('ID=ubuntu\nID_LIKE=debian\n').first,
        'sudo apt install v4l2loopback-dkms',
      );
      expect(
        cameraSetupCommands('ID=manjaro\nID_LIKE="arch"\n').first,
        contains('pacman'),
      );
      expect(
        cameraSetupCommands('').skip(1).first,
        contains('card_label="Tawam camera" exclusive_caps=1'),
      );
    });

    testWidgets('a mirror window asks, shows the screen, then says why it '
        'stopped', (tester) async {
      const channel = MethodChannel('tawam/mirror');
      final runner = <String>[];
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
        call,
      ) async {
        runner.add('${call.method} ${call.arguments}');
        return call.method == 'start' ? 5 : null;
      });
      final states = StreamController<DesktopState>();
      var starts = 0;
      await tester.pumpWidget(
        MaterialApp(
          home: MirrorWindow(
            id: 'aa',
            states: states.stream,
            start: (id) async => 40 + starts++,
            stop: () async {},
          ),
        ),
      );
      states.add(desktopState(phones: const [pixel], mirror: mirror('asking')));
      await tester.pumpAndSettle();
      expect(find.text('Accept on Pixel'), findsOneWidget);
      expect(runner, ['start 40', 'startSound 8']);

      states.add(
        desktopState(phones: const [pixel], mirror: mirror('running')),
      );
      await tester.pumpAndSettle();
      expect(find.text('Waiting for the picture…'), findsOneWidget);
      // The first decoded frame.
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [864, 1920]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(find.byType(Texture), findsOneWidget);
      // The window takes the picture's shape, and again when the phone turns.
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [1920, 864]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(runner.where((c) => c.startsWith('fit')), [
        'fit [864, 1920, 0]',
        'fit [1920, 864, 0]',
      ]);
      runner.removeWhere((c) => c.startsWith('fit'));

      states.add(
        desktopState(
          phones: const [pixel],
          mirror: mirror('stopped', 'Stopped on the phone'),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('Screen sharing stopped'), findsOneWidget);
      expect(find.text('Stopped on the phone'), findsOneWidget);
      await tester.tap(find.byKey(const Key('mirror-again')));
      await tester.pumpAndSettle();
      expect(runner, ['start 40', 'startSound 8', 'start 41', 'startSound 8']);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
      await states.close();
    });

    testWidgets('an iPhone\'s mirror window only shows its screen', (
      tester,
    ) async {
      const channel = MethodChannel('tawam/mirror');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        (call) async => call.method == 'start' ? 5 : null,
      );
      const iphone = PairedPhone(
        canMirror: true,
        canWebcam: true,
        charging: false,
        id: 'aa',
        shortId: 'PHON-EIDA-BCDE-FGHI',
        name: 'iPhone',
        platform: 'ios',
        confirmed: true,
        connected: true,
      );
      final states = StreamController<DesktopState>();
      await tester.pumpWidget(
        MaterialApp(
          home: MirrorWindow(
            id: 'aa',
            states: states.stream,
            start: (id) async => 40,
            stop: () async {},
          ),
        ),
      );
      states.add(
        desktopState(phones: const [iphone], mirror: mirror('asking')),
      );
      await tester.pumpAndSettle();
      expect(find.text('Accept on iPhone'), findsOneWidget);
      expect(find.textContaining('“Start Broadcast”'), findsOneWidget);
      expect(find.textContaining('notification'), findsNothing);

      states.add(
        desktopState(phones: const [iphone], mirror: mirror('running')),
      );
      await tester.pumpAndSettle();
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [880, 1920]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(find.byType(Texture), findsOneWidget);
      // No bar, no hint about tapping or typing.
      expect(find.byKey(const Key('mirror-control-hint')), findsNothing);
      expect(find.byKey(const Key('mirror-dim')), findsNothing);
      expect(find.byType(IconButton), findsNothing);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
      await states.close();
    });

    testWidgets('a mirror window plays the sound, or says why it can\'t', (
      tester,
    ) async {
      const channel = MethodChannel('tawam/mirror');
      final runner = <String>[];
      var soundWorks = true;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(channel, (
        call,
      ) async {
        if (call.method == 'startSound' && !soundWorks) {
          throw PlatformException(code: 'gstreamer', message: 'no decoder');
        }
        runner.add('${call.method} ${call.arguments}');
        return call.method == 'start' ? 5 : null;
      });
      final states = StreamController<DesktopState>();
      await tester.pumpWidget(
        MaterialApp(
          home: MirrorWindow(
            id: 'aa',
            states: states.stream,
            start: (id) async => 40,
            startSound: () async => 41,
            stop: () async {},
          ),
        ),
      );
      Future<void> sound(String sound) async {
        states.add(
          desktopState(
            phones: const [pixel],
            mirror: mirror('running', '', 'off', false, sound),
          ),
        );
        await tester.pumpAndSettle();
      }

      await sound('on');
      expect(runner, ['start 40', 'startSound 41']);
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [864, 1920]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(find.byType(Texture), findsOneWidget);
      runner.clear();
      // Silenced here, and back.
      await tester.tap(find.byKey(const Key('mirror-mute')));
      await tester.pumpAndSettle();
      expect(runner, ['soundMuted true']);
      await tester.tap(find.byKey(const Key('mirror-mute')));
      await tester.pumpAndSettle();
      expect(runner, ['soundMuted true', 'soundMuted false']);

      // The phone can't, each with its reason.
      expect(find.byKey(const Key('mirror-no-sound')), findsNothing);
      for (final (state, reason) in [
        ('off', 'is off in Tawam on Pixel'),
        ('not-allowed', 'under Microphone'),
        ('unsupported', 'Android 10'),
        ('failed', 'couldn’t capture'),
      ]) {
        await sound(state);
        expect(find.byKey(const Key('mirror-mute')), findsNothing);
        expect(
          tester
              .widget<Tooltip>(
                find.ancestor(
                  of: find.byKey(const Key('mirror-no-sound')),
                  matching: find.byType(Tooltip),
                ),
              )
              .message,
          contains(reason),
        );
      }

      // Not said yet: nothing either way.
      await sound('');
      expect(find.byKey(const Key('mirror-mute')), findsNothing);
      expect(find.byKey(const Key('mirror-no-sound')), findsNothing);

      // The window can't play it: said, and the picture goes on.
      await sound('on');
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('soundError', 'no output'),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      expect(find.byType(Texture), findsOneWidget);
      expect(find.byKey(const Key('mirror-no-sound')), findsOneWidget);

      // Nor does starting it failing stop the picture.
      soundWorks = false;
      states.add(
        desktopState(phones: const [pixel], mirror: mirror('stopped')),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('mirror-again')));
      await tester.pumpAndSettle();
      await sound('on');
      expect(find.text('Can’t show the screen'), findsNothing);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
      await states.close();
    });

    testWidgets('a mirror window controls the phone once it allows it', (
      tester,
    ) async {
      const channel = MethodChannel('tawam/mirror');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        (call) async => call.method == 'start' ? 5 : null,
      );
      final states = StreamController<DesktopState>();
      await tester.pumpWidget(
        MaterialApp(
          home: MirrorWindow(
            id: 'aa',
            states: states.stream,
            start: (id) async => 40,
            stop: () async {},
            macos: false,
          ),
        ),
      );
      Future<void> control(String control) async {
        states.add(
          desktopState(
            phones: const [pixel],
            mirror: mirror('running', '', control),
          ),
        );
        await tester.pumpAndSettle();
      }

      await control('');
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [864, 1920]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      // A phone that doesn't say: no bar, and clicks do nothing.
      expect(find.byKey(const Key('mirror-control-hint')), findsNothing);
      expect(find.byKey(const Key('mirror-back')), findsNothing);
      final picture = find.byKey(const Key('mirror-picture'));
      await tester.tap(picture);
      await tester.pumpAndSettle();
      expect(api.calls, isEmpty);

      await control('not-enabled');
      expect(find.textContaining('accessibility settings'), findsOneWidget);
      await control('off');
      expect(find.textContaining('Let your desktop control'), findsOneWidget);
      // Cut short in a narrow window, so all of it is there on hover.
      expect(
        find.ancestor(
          of: find.byKey(const Key('mirror-control-hint')),
          matching: find.byWidgetPredicate(
            (w) =>
                w is Tooltip &&
                (w.message?.contains('Let your desktop control') ?? false),
          ),
        ),
        findsOneWidget,
      );

      await control('ready');
      await tester.tap(find.byKey(const Key('mirror-back')));
      await tester.tap(find.byKey(const Key('mirror-home')));
      await tester.pumpAndSettle();
      expect(api.calls, ['button back', 'button home']);
      api.calls.clear();

      // A drag from the middle to the top left corner, past the picture.
      final box = tester.getRect(picture);
      final drag = await tester.startGesture(box.center);
      await drag.moveTo(box.center.translate(0, -box.height / 4));
      await drag.moveTo(box.topLeft.translate(-20, -20));
      await drag.up();
      await tester.pumpAndSettle();
      expect(api.calls.first, 'pointer down 0.50 0.50');
      expect(api.calls.last, 'pointer up 0.00 0.00');
      expect(api.calls, contains('pointer move 0.50 0.25'));
      api.calls.clear();

      // Right click is Back.
      await tester.tapAt(box.center, buttons: kSecondaryMouseButton);
      await tester.pumpAndSettle();
      expect(api.calls, ['button back']);
      api.calls.clear();

      // Typing.
      await tester.sendKeyEvent(LogicalKeyboardKey.keyA);
      await tester.sendKeyEvent(LogicalKeyboardKey.backspace);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(api.calls, ['text a', 'key backspace', 'key enter']);
      api.calls.clear();

      // A wheel notch is a step.
      tester.binding.handlePointerEvent(
        PointerScrollEvent(
          position: box.center,
          scrollDelta: const Offset(0, 53),
        ),
      );
      await tester.pumpAndSettle();
      expect(api.calls, ['scroll 1.00']);
      api.calls.clear();

      // Dimming, off by default; the phone says when it's done.
      await tester.tap(find.byKey(const Key('mirror-dim')));
      await tester.pumpAndSettle();
      expect(api.calls, ['dim true']);
      states.add(
        desktopState(
          phones: const [pixel],
          mirror: mirror('running', '', 'ready', true),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('mirror-dim')));
      await tester.pumpAndSettle();
      expect(api.calls, ['dim true', 'dim false']);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
      await states.close();
    });

    testWidgets('on a Mac ⌘V pastes and a wheel line is a step', (
      tester,
    ) async {
      const channel = MethodChannel('tawam/mirror');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        (call) async => call.method == 'start' ? 5 : null,
      );
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async =>
            call.method == 'Clipboard.getData' ? {'text': 'pasted'} : null,
      );
      final states = StreamController<DesktopState>();
      await tester.pumpWidget(
        MaterialApp(
          home: MirrorWindow(
            id: 'aa',
            states: states.stream,
            start: (id) async => 40,
            stop: () async {},
            macos: true,
          ),
        ),
      );
      states.add(
        desktopState(
          phones: const [pixel],
          mirror: mirror('running', '', 'ready'),
        ),
      );
      await tester.pumpAndSettle();
      await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'tawam/mirror',
        const StandardMethodCodec().encodeMethodCall(
          const MethodCall('size', [864, 1920]),
        ),
        (_) {},
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('mirror-picture')));
      await tester.pumpAndSettle();
      api.calls.clear();

      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
      await tester.pumpAndSettle();
      expect(api.calls, ['text pasted']);
      api.calls.clear();

      final box = tester.getRect(find.byKey(const Key('mirror-picture')));
      tester.binding.handlePointerEvent(
        PointerScrollEvent(
          position: box.center,
          scrollDelta: const Offset(0, -40),
        ),
      );
      await tester.pumpAndSettle();
      expect(api.calls, ['scroll -1.00']);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      );
      await states.close();
    });

    testWidgets('a mirror window says when it can\'t start', (tester) async {
      const channel = MethodChannel('tawam/mirror');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        (call) async => throw PlatformException(code: 'unavailable'),
      );
      await tester.pumpWidget(
        MaterialApp(
          home: MirrorWindow(
            id: 'aa',
            states: const Stream.empty(),
            start: (id) async => 40,
            stop: () async {},
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('Can’t show the screen'), findsOneWidget);
      expect(find.textContaining('without GStreamer'), findsOneWidget);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        channel,
        null,
      );
    });

    testWidgets('settings: about, log and licenses', (tester) async {
      await tester.pumpWidget(const TawamApp(role: DeviceRole.desktop));
      api.desktopStates.add(desktopState(phones: const [pixel]));
      await openSettings(tester, 'about');
      await tester.scrollUntilVisible(find.byKey(const Key('licenses')), 100);
      expect(find.text('Workstation · DESK-TOPI-DABC-DEFG'), findsOneWidget);
      expect(find.byKey(const Key('copy-log')), findsOneWidget);
      expect(find.text('Core 9.9.9 · protocol v42'), findsOneWidget);
      await tester.tap(find.byKey(const Key('licenses')));
      await tester.pumpAndSettle();
      expect(find.text('Tawam'), findsWidgets);
    });
  });

  group('phone first run', () {
    const unpaired = PhoneState(started: true, deviceId: 'WXYZ', desktops: []);
    const paired = PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [
        PairedDesktop(
          info: desktop,
          link: LinkState.searching,
          attempt: 0,
          power: false,
          canWake: false,
        ),
      ],
    );

    testWidgets('pair, then only the steps Android still needs', (
      tester,
    ) async {
      api.onboarded = false;
      api.current = unpaired;
      await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-welcome')), findsOneWidget);
      expect(find.bySemanticsLabel('Step 1 of 7'), findsOneWidget);
      expect(find.byKey(const Key('open-settings')), findsNothing);
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-pair')), findsOneWidget);

      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));

      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pump();
      expect(find.text('Choose your desktop'), findsOneWidget);
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(
        system,
        isNot(contains('requestNotificationPermission')),
        reason: 'asked in its own step',
      );

      // Paired: the notification steps are skipped (the fake Android says
      // nothing about them), the battery one isn't allowed yet.
      api.emit(paired);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-battery')), findsOneWidget);
      expect(find.bySemanticsLabel('Step 5 of 7'), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pumpAndSettle();
      expect(system, contains('requestBatteryExemption'));
      await tester.ensureVisible(find.byKey(const Key('onboarding-skip')));
      await tester.tap(find.byKey(const Key('onboarding-skip')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-features')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('onboarding-camera')));
      await tester.tap(find.byKey(const Key('onboarding-camera')));
      await tester.pumpAndSettle();
      expect(api.calls, contains('camera false'));
      api.camera = true;
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-done')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(api.calls, contains('onboarded'));
      expect(find.text('Looking for Workstation…'), findsOneWidget);
      expect(find.byKey(const Key('open-settings')), findsOneWidget);
    });

    testWidgets('not now to notification access turns the feature off', (
      tester,
    ) async {
      notificationAccess = false;
      addTearDown(() {
        notificationAccess = null;
        api.notificationsOn = true;
      });
      api.onboarded = false;
      api.current = paired;
      await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-access')), findsOneWidget);
      expect(find.text('App info'), findsNothing, reason: 'not restricted');
      await tester.ensureVisible(find.byKey(const Key('onboarding-skip')));
      await tester.tap(find.byKey(const Key('onboarding-skip')));
      await tester.pumpAndSettle();
      expect(api.calls, contains('notifications false'));
      expect(find.byKey(const Key('onboarding-battery')), findsOneWidget);
    });

    testWidgets('a phone maker\'s own battery saver gets a step', (
      tester,
    ) async {
      makerSettings = true;
      addTearDown(() {
        makerSettings = null;
        for (final f in filesDir.listSync()) {
          f.deleteSync();
        }
      });
      api.onboarded = false;
      api.current = paired;
      await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pumpAndSettle();
      // Battery: not allowed in the fake, so put off first.
      await tester.ensureVisible(find.byKey(const Key('onboarding-skip')));
      await tester.tap(find.byKey(const Key('onboarding-skip')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-maker')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pumpAndSettle();
      expect(system, contains('openMakerSettings'));
      await tester.ensureVisible(
        find.byKey(const Key('onboarding-maker-done')),
      );
      await tester.tap(find.byKey(const Key('onboarding-maker-done')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-features')), findsOneWidget);
      expect(File('${filesDir.path}/maker-settings-done').existsSync(), isTrue);
    });

    testWidgets('pairing can wait, and the rest still shows', (tester) async {
      api.onboarded = false;
      api.current = unpaired;
      await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('onboarding-skip')));
      await tester.tap(find.byKey(const Key('onboarding-skip')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('onboarding-battery')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('onboarding-skip')));
      await tester.tap(find.byKey(const Key('onboarding-skip')));
      await tester.pumpAndSettle();
      // No desktop, so no feature switches to show.
      expect(find.byKey(const Key('onboarding-done')), findsOneWidget);
      await tester.ensureVisible(find.byKey(const Key('onboarding-action')));
      await tester.tap(find.byKey(const Key('onboarding-action')));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(api.calls, ['onboarded']);
      expect(find.text('Not paired yet'), findsOneWidget);
    });
  });

  testWidgets('phone settings hold the features and about', (tester) async {
    api.current = const PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [
        PairedDesktop(
          info: desktop,
          link: LinkState.connected,
          attempt: 0,
          power: false,
          canWake: false,
        ),
      ],
    );
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    expect(find.byKey(const Key('clipboard-card')), findsNothing);
    await openSettings(tester);
    expect(find.byKey(const Key('settings-desktop')), findsOneWidget);
    // Each group opens a page of its own.
    for (final page in [
      'notifications',
      'clipboard',
      'files',
      'links',
      'media',
      'mirror',
      'controls',
    ]) {
      expect(find.byKey(Key('settings-$page')), findsOneWidget);
    }
    await openSettingsPage(tester, 'clipboard');
    expect(find.byKey(const Key('clipboard-card')), findsOneWidget);
    expect(find.text('Send copies automatically'), findsOneWidget);
    await tester.pageBack();
    await tester.pumpAndSettle();
    await openSettingsPage(tester, 'background');
    expect(find.textContaining('may pause Tawam'), findsOneWidget);
    await tester.pageBack();
    await tester.pumpAndSettle();
    await openSettingsPage(tester, 'about');
    await tester.tap(find.byKey(const Key('share-log')));
    await tester.pumpAndSettle();
    expect(system.last, startsWith('shareText'));
  });

  group('phone screen', () {
    testWidgets('control is explained, then sends to Android\'s settings', (
      tester,
    ) async {
      api.screenMirror = true;
      api.screenControl = false;
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(body: PhoneMirrorCard(desktopId: 'ab')),
        ),
      );
      await tester.pumpAndSettle();
      // Cancelled: stays off.
      await tester.tap(find.byKey(const Key('phone-control')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(api.calls, isEmpty);
      // Agreed: on, then Android's settings (the service is off).
      await tester.tap(find.byKey(const Key('phone-control')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-control-agree')));
      await tester.pumpAndSettle();
      expect(api.calls, ['screen control true']);
      expect(system.last, 'openAccessibilitySettings');
      expect(find.byKey(const Key('phone-control-service')), findsOneWidget);
      // No mirroring, no control.
      await tester.tap(find.byKey(const Key('phone-mirror')));
      await tester.pumpAndSettle();
      final control = tester.widget<SwitchListTile>(
        find.byKey(const Key('phone-control')),
      );
      expect(control.value, isFalse);
      expect(control.onChanged, isNull);
      api.screenMirror = true;
    });

    testWidgets('the sound switch, which needs mirroring on', (tester) async {
      api.screenMirror = true;
      api.screenSound = true;
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(
            body: SingleChildScrollView(
              child: PhoneMirrorCard(desktopId: 'ab'),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-sound')));
      await tester.pumpAndSettle();
      expect(api.calls, ['screen sound false']);
      await tester.tap(find.byKey(const Key('phone-sound')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-mirror')));
      await tester.pumpAndSettle();
      final sound = tester.widget<SwitchListTile>(
        find.byKey(const Key('phone-sound')),
      );
      expect(sound.value, isFalse);
      expect(sound.onChanged, isNull);
      api.screenMirror = true;
      api.screenSound = true;
    });

    testWidgets('the camera switch', (tester) async {
      api.camera = true;
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(body: PhoneMirrorCard(desktopId: 'ab')),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-camera')));
      await tester.pumpAndSettle();
      expect(api.calls, ['camera false']);
      api.camera = true;
    });

    testWidgets('a permission refused for good shows off, with Allow', (
      tester,
    ) async {
      api.camera = true;
      api.screenMirror = true;
      api.screenSound = true;
      cameraPermission = 'blocked';
      soundPermission = 'blocked';
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(
            body: SingleChildScrollView(
              child: PhoneMirrorCard(desktopId: 'ab'),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      for (final key in ['phone-camera', 'phone-sound']) {
        final tile = tester.widget<SwitchListTile>(find.byKey(Key(key)));
        expect(tile.value, isFalse, reason: key);
        expect(tile.onChanged, isNull, reason: key);
        expect(find.byKey(Key('$key-blocked')), findsOneWidget);
      }
      final allow = find.descendant(
        of: find.byKey(const Key('phone-camera-blocked')),
        matching: find.text('Allow'),
      );
      await tester.ensureVisible(allow);
      await tester.pumpAndSettle();
      await tester.tap(allow);
      expect(system, contains('openAppInfo'));
      // Allowed in App info and back: the switch is on again.
      cameraPermission = 'granted';
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<SwitchListTile>(find.byKey(const Key('phone-camera')))
            .value,
        isTrue,
      );
      expect(find.byKey(const Key('phone-camera-blocked')), findsNothing);
    });

    testWidgets('an iPhone has its screen and camera, never control', (
      tester,
    ) async {
      debugPhoneOnIos = true;
      addTearDown(() => debugPhoneOnIos = null);
      api.camera = true;
      api.screenMirror = true;
      api.screenSound = true;
      iosCameraBlocked = true;
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(
            body: SingleChildScrollView(
              child: PhoneMirrorCard(desktopId: 'ab'),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('Screen and camera'), findsOneWidget);
      expect(find.byKey(const Key('phone-mirror')), findsOneWidget);
      expect(find.byKey(const Key('phone-sound')), findsOneWidget);
      expect(find.byKey(const Key('phone-control')), findsNothing);
      expect(
        find.textContaining('asks first, and you say yes'),
        findsOneWidget,
      );
      expect(find.textContaining('Never the microphone'), findsOneWidget);
      expect(find.textContaining('Android'), findsNothing);
      final tile = tester.widget<SwitchListTile>(
        find.byKey(const Key('phone-camera')),
      );
      expect(tile.value, isFalse);
      expect(find.textContaining('Settings, under Tawam'), findsOneWidget);
      // Allowed in Settings and back.
      iosCameraBlocked = false;
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-camera')));
      await tester.pumpAndSettle();
      expect(api.calls, ['camera false']);
      api.camera = true;
    });
  });

  group('phone notifications', () {
    Future<void> pumpCard(WidgetTester tester, bool access) =>
        tester.pumpWidget(
          MaterialApp(
            home: Scaffold(
              body: SingleChildScrollView(
                child: PhoneNotificationsCard(
                  desktopId: 'ab',
                  hasAccess: () async => access,
                ),
              ),
            ),
          ),
        );

    testWidgets('asks for Android access first', (tester) async {
      api.current = phoneWith(const [
        PairedDesktop(
          info: desktop,
          link: LinkState.connected,
          attempt: 0,
          power: false,
          canWake: false,
        ),
      ]);
      await pumpCard(tester, false);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('notifications-send')), findsNothing);
      await tester.tap(find.byKey(const Key('notifications-allow')));
      await tester.pumpAndSettle();
      // The first run's disclosure, then Android's page.
      expect(find.text('Your notifications on your desktop'), findsOneWidget);
      expect(find.textContaining('Tawam keeps none of them'), findsOneWidget);
      await tester.tap(find.byKey(const Key('explain-go')));
      await tester.pumpAndSettle();
      expect(system.last, 'requestNotificationAccess');
      expect(api.calls, isNot(contains('notifications false')));
      // Not now turns it off, as in the first run.
      await tester.tap(find.byKey(const Key('notifications-allow')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('explain-not-now')));
      await tester.pumpAndSettle();
      expect(api.calls, contains('notifications false'));
      await tester.tap(find.text('App info'));
      expect(system.last, 'openAppInfo');
      api.notificationsOn = true;
    });

    testWidgets('main switch and per-app switches', (tester) async {
      await pumpCard(tester, true);
      await tester.pumpAndSettle();
      expect(find.text('1 of 3 apps send notifications'), findsOneWidget);
      await tester.tap(find.byKey(const Key('notifications-hide-codes')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'hide codes false');
      await tester.tap(find.byKey(const Key('notifications-dnd')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'dnd mirror false');
      api.dndMirror = true;
      await tester.tap(find.text('Choose apps'));
      await tester.pumpAndSettle();
      expect(
        find.text('Off by default: may show passwords or money'),
        findsOneWidget,
      );
      await tester.tap(find.byKey(const Key('notification-app-com.game')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'app com.game true');
      expect(find.text('2 of 3 apps send notifications'), findsOneWidget);

      await tester.tap(find.byKey(const Key('notifications-send')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'notifications false');
      expect(find.byKey(const Key('notification-apps')), findsNothing);
      api.notificationsOn = true;
    });

    testWidgets('media: show what plays on the desktop', (tester) async {
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(body: PhoneMediaCard(desktopId: 'ab')),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('phone-media-share')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'media share false');
      api.mediaShare = true;
    });

    testWidgets('files: receive switch and how to send', (tester) async {
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(body: PhoneFilesCard(desktopId: 'ab')),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Send to desktop'), findsOneWidget);
      await tester.tap(find.byKey(const Key('phone-files-receive')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'phone receive files false');
      api.phoneFilesReceive = true;
      expect(
        find.byKey(const Key('phone-files-allow-downloads')),
        findsNothing,
        reason: 'Android 10+ needs no permission',
      );
    });

    testWidgets('files: Android 8–9 asks to save to Download', (tester) async {
      canWriteDownloads = false;
      addTearDown(() => canWriteDownloads = null);
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(body: PhoneFilesCard(desktopId: 'ab')),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('Allow saving to Download'), findsOneWidget);
      await tester.tap(find.text('Allow'));
      await tester.pumpAndSettle();
      expect(system, contains('requestWriteDownloads'));
      // Granted in Android's dialog; the card looks again on coming back.
      canWriteDownloads = true;
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pumpAndSettle();
      expect(find.text('Allow saving to Download'), findsNothing);
    });

    testWidgets('links: receive switch and how to send', (tester) async {
      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(body: PhoneLinksCard(desktopId: 'ab')),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Send to desktop'), findsOneWidget);
      await tester.tap(find.byKey(const Key('phone-links-receive')));
      await tester.pumpAndSettle();
      expect(api.calls.last, 'phone links false');
      api.phoneLinks = true;
    });

    testWidgets('hidden off Android', (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: PhoneNotificationsCard(
              desktopId: 'ab',
              hasAccess: () async => null,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('notifications-card')), findsNothing);
    });
  });

  testWidgets('pairing lists desktops found nearby, then asks for the code', (
    tester,
  ) async {
    api.current = const PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [],
    );
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    await tester.tap(find.byKey(const Key('pair')));
    await tester.pump();
    expect(find.text('Choose your desktop'), findsOneWidget);
    expect(find.text('Looking on this network…'), findsOneWidget);

    api.nearby.add(const [
      NearbyDesktop(
        shortId: 'DESK-TOPI-DABC-DEFG',
        name: 'Workstation',
        addresses: ['192.168.1.20:47120', '[fd00::5]:47120'],
      ),
    ]);
    await tester.pump();
    await tester.tap(find.text('Workstation'));
    await tester.pump();
    expect(find.text('Enter the code'), findsOneWidget);
    await tester.enterText(find.byKey(const Key('pair-code')), '123456');
    await tester.tap(find.byKey(const Key('pair-submit')));
    await tester.pumpAndSettle();
    expect(api.calls, ['pair 192.168.1.20:47120,[fd00::5]:47120 123456']);
    expect(find.text('Enter the code'), findsNothing, reason: 'dialog closed');
    expect(system, [
      'holdMulticast true',
      'requestNotificationPermission',
      'holdMulticast false',
    ]);
  });

  testWidgets('pairing by scanning the desktop’s QR code', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: PairDialog(scan: (_) async => 'tawam://pair?v=1&s=x'),
        ),
      ),
    );
    await tester.tap(find.byKey(const Key('scan-qr')));
    await tester.pump();
    await tester.pump();
    expect(api.calls, ['pair link tawam://pair?v=1&s=x']);
    expect(system, contains('requestNotificationPermission'));
  });

  testWidgets('backing out of the scanner pairs nothing', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(body: PairDialog(scan: (_) async => null)),
      ),
    );
    await tester.tap(find.byKey(const Key('scan-qr')));
    await tester.pump();
    expect(api.calls, isEmpty);
  });

  testWidgets('a typed address works when nothing is found', (tester) async {
    api.current = const PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [],
    );
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    await tester.tap(find.byKey(const Key('pair')));
    await tester.pump();
    await tester.tap(find.byKey(const Key('type-address')));
    await tester.pump();
    await tester.enterText(find.byKey(const Key('pair-address')), ' 10.0.0.7 ');
    await tester.enterText(find.byKey(const Key('pair-code')), '654321');
    await tester.tap(find.byKey(const Key('pair-submit')));
    await tester.pumpAndSettle();
    expect(api.calls, ['pair 10.0.0.7 654321']);
  });

  testWidgets('offline shows when it was last connected', (tester) async {
    api.current = PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [
        PairedDesktop(
          info: desktop,
          link: LinkState.searching,
          attempt: 7,
          lastConnectedMs: DateTime.now()
              .subtract(const Duration(minutes: 5, seconds: 3))
              .millisecondsSinceEpoch,
          power: false,
          canWake: false,
        ),
      ],
    );
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    expect(find.text('Workstation is away'), findsOneWidget);
    expect(find.textContaining('Last together 5 min ago.'), findsOneWidget);
    // Paired and not exempt from battery optimization: ask.
    await tester.pump();
    expect(find.byKey(const Key('battery-card')), findsOneWidget);
    await tester.ensureVisible(find.byKey(const Key('battery-allow')));
    await tester.tap(find.byKey(const Key('battery-allow')));
    await tester.pumpAndSettle();
    // The first run's words first, then Android's dialog.
    expect(find.text('Keep the connection open'), findsOneWidget);
    expect(system, isNot(contains('requestBatteryExemption')));
    await tester.tap(find.byKey(const Key('explain-go')));
    await tester.pumpAndSettle();
    expect(system, contains('requestBatteryExemption'));
  });

  group('notifications off', () {
    Future<void> pumpCard(WidgetTester tester) async {
      await tester.pumpWidget(
        const MaterialApp(home: Scaffold(body: NotificationsOffCard())),
      );
      await tester.pumpAndSettle();
    }

    testWidgets('nothing while they show', (tester) async {
      await pumpCard(tester);
      expect(find.byKey(const Key('notifications-off-card')), findsNothing);
    });

    testWidgets('Android 13+ asks after the explanation', (tester) async {
      notificationState = 'ask';
      await pumpCard(tester);
      await tester.tap(find.byKey(const Key('notifications-off-allow')));
      await tester.pumpAndSettle();
      expect(find.text('Show that Tawam is connected'), findsOneWidget);
      await tester.tap(find.byKey(const Key('explain-go')));
      await tester.pumpAndSettle();
      expect(system, contains('requestNotificationPermission'));
    });

    testWidgets('turned off for good: Android\'s settings', (tester) async {
      notificationState = 'blocked';
      await pumpCard(tester);
      expect(find.byKey(const Key('notifications-off-card')), findsOneWidget);
      // Not now: nothing opens.
      await tester.tap(find.byKey(const Key('notifications-off-allow')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('explain-not-now')));
      await tester.pumpAndSettle();
      expect(system, isNot(contains('openNotificationSettings')));
      await tester.tap(find.byKey(const Key('notifications-off-allow')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('explain-go')));
      await tester.pumpAndSettle();
      expect(system, contains('openNotificationSettings'));
      expect(system, isNot(contains('requestNotificationPermission')));
    });
  });

  group('scanning the QR code', () {
    String? scanned = 'nothing yet';
    Future<void> openScan(WidgetTester tester) async {
      scanned = 'nothing yet';
      await tester.pumpWidget(
        MaterialApp(
          home: Builder(
            builder: (context) => TextButton(
              onPressed: () async => scanned = await scanPairingCode(context),
              child: const Text('scan'),
            ),
          ),
        ),
      );
      await tester.tap(find.text('scan'));
      await tester.pumpAndSettle();
    }

    testWidgets('says why before Android asks', (tester) async {
      cameraPermission = 'ask';
      cameraAfterAsking = 'ask';
      await openScan(tester);
      expect(find.byKey(const Key('scan-explain')), findsOneWidget);
      expect(find.text('Scan with the camera'), findsOneWidget);
      await tester.tap(find.byKey(const Key('scan-allow')));
      await tester.pumpAndSettle();
      expect(system, contains('requestPermission camera'));
      // Refused once: still explained, and pairing by code goes back.
      expect(find.byKey(const Key('scan-explain')), findsOneWidget);
      await tester.tap(find.byKey(const Key('scan-by-code')));
      await tester.pumpAndSettle();
      expect(scanned, isNull);
    });

    testWidgets('refused for good: App info', (tester) async {
      cameraPermission = 'blocked';
      await openScan(tester);
      expect(find.text('The camera is off for Tawam'), findsOneWidget);
      await tester.tap(find.byKey(const Key('scan-allow')));
      await tester.pumpAndSettle();
      expect(system, contains('openAppInfo'));
      expect(system, isNot(contains('requestPermission camera')));
    });
  });

  group('connection check', () {
    const offline = PhoneState(
      started: true,
      deviceId: 'WXYZ',
      desktops: [
        PairedDesktop(
          info: desktop,
          link: LinkState.searching,
          attempt: 7,
          power: false,
          canWake: false,
        ),
      ],
    );

    testWidgets('offline links to it; not found asks for the address', (
      tester,
    ) async {
      api.current = offline;
      api.diagnosis = const Diagnosis(
        causes: [Cause.notFound],
        port: 47120,
        lastAddress: '192.168.1.10:47120',
        tried: ['192.168.1.10:47120'],
      );
      await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
      await tester.tap(find.byKey(const Key('open-diagnostics')));
      await tester.pumpAndSettle();
      expect(api.calls, ['diagnose lan=true vpn=false [192.168.1.23/24]']);
      expect(find.text('Can’t see Workstation'), findsOneWidget);
      expect(find.text('Tried 192.168.1.10:47120'), findsOneWidget);
      // Battery saving is reported too, whatever else is wrong.
      expect(find.byKey(const Key('battery-card')), findsOneWidget);

      await tester.enterText(find.byKey(const Key('diag-address')), 'nope');
      await tester.tap(find.byKey(const Key('diag-try')));
      await tester.pumpAndSettle();
      expect(find.text('That’s not an IP address'), findsOneWidget);
      expect(api.calls, hasLength(1));

      api.diagnosis = const Diagnosis(
        causes: [Cause.connected],
        port: 47120,
        tried: [],
      );
      await tester.enterText(
        find.byKey(const Key('diag-address')),
        '192.168.1.20',
      );
      await tester.tap(find.byKey(const Key('diag-try')));
      await tester.pumpAndSettle();
      expect(api.calls.skip(1), [
        'address 192.168.1.20',
        'diagnose lan=true vpn=false [192.168.1.23/24]',
      ]);
      expect(find.text('Connected to Workstation'), findsOneWidget);
      expect(find.byKey(const Key('diag-address')), findsNothing);
    });

    testWidgets('a firewall gets the commands to open its port', (
      tester,
    ) async {
      api.current = offline;
      api.diagnosis = const Diagnosis(
        causes: [Cause.vpn, Cause.firewall],
        port: 47121,
        tried: [],
      );
      await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
      await tester.tap(find.byKey(const Key('open-diagnostics')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('cause-vpn')), findsOneWidget);
      expect(find.text('Workstation’s firewall blocks Tawam'), findsOneWidget);
      expect(find.text('sudo ufw allow 47121/udp'), findsOneWidget);
      expect(find.textContaining('--add-port=47121/udp'), findsOneWidget);
      expect(find.byKey(const Key('diag-windows-firewall')), findsOneWidget);
      expect(find.byKey(const Key('diag-address')), findsNothing);

      await tester.ensureVisible(find.byKey(const Key('diag-again')));
      await tester.tap(find.byKey(const Key('diag-again')));
      await tester.pumpAndSettle();
      expect(api.calls, hasLength(2));
      await tester.ensureVisible(find.byKey(const Key('diag-share-log')));
      await tester.tap(find.byKey(const Key('diag-share-log')));
      await tester.pumpAndSettle();
      expect(system.last, startsWith('shareText'));
    });

    testWidgets('in settings while paired', (tester) async {
      api.current = const PhoneState(
        started: true,
        deviceId: 'WXYZ',
        desktops: [
          PairedDesktop(
            info: desktop,
            link: LinkState.connected,
            attempt: 0,
            power: false,
            canWake: false,
          ),
        ],
      );
      await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
      // Connected: no reason to ask on the home screen.
      expect(find.byKey(const Key('open-diagnostics')), findsNothing);
      await openSettings(tester, 'desktop');
      await tester.tap(find.byKey(const Key('settings-diagnostics')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('cause-connected')), findsOneWidget);
    });
  });

  test('timeAgo', () {
    final now = DateTime(2026, 10, 24, 12);
    String ago(Duration d) => timeAgo(now.subtract(d), now: now);
    expect(ago(const Duration(seconds: 20)), 'just now');
    expect(ago(const Duration(minutes: 12)), '12 min ago');
    expect(ago(const Duration(hours: 3)), '3 h ago');
    expect(ago(const Duration(hours: 30)), 'yesterday');
    expect(ago(const Duration(days: 4)), '4 days ago');
  });

  group('phone controls', () {
    const controls = PhoneControlsState(
      ringer: 'vibrate',
      mediaVolume: 40,
      torchAvailable: true,
      torch: false,
      brightness: 70,
      ringing: false,
    );

    Future<void> pump(WidgetTester tester, Widget child) => tester.pumpWidget(
      MaterialApp(
        home: Scaffold(body: SingleChildScrollView(child: child)),
      ),
    );

    testWidgets('find my phone rings, then stops', (tester) async {
      await pump(
        tester,
        const DesktopPhoneControls(id: 'aa', controls: controls),
      );
      await tester.tap(find.byKey(const Key('ring-aa')));
      await tester.pump();
      expect(api.calls, contains('control aa ring 1'));

      await pump(
        tester,
        const DesktopPhoneControls(
          id: 'aa',
          controls: PhoneControlsState(
            ringer: 'vibrate',
            mediaVolume: 40,
            torchAvailable: true,
            torch: false,
            ringing: true,
          ),
        ),
      );
      expect(find.text('Ringing…'), findsOneWidget);
      await tester.tap(find.byKey(const Key('ring-aa')));
      await tester.pump();
      expect(api.calls, contains('control aa ring 0'));
    });

    testWidgets('sets the ringer and the flashlight', (tester) async {
      await pump(
        tester,
        const DesktopPhoneControls(id: 'aa', controls: controls),
      );
      await tester.tap(find.text('Silent'));
      await tester.pump();
      expect(api.calls, contains('control aa ringer 3'));
      await tester.tap(find.byKey(const Key('torch-aa')));
      await tester.pump();
      expect(api.calls, contains('control aa torch 1'));
    });

    testWidgets('only offers what the phone has', (tester) async {
      await pump(
        tester,
        const DesktopPhoneControls(
          id: 'aa',
          controls: PhoneControlsState(
            ringer: 'normal',
            mediaVolume: 40,
            torchAvailable: false,
            torch: false,
            ringing: false,
          ),
        ),
      );
      expect(find.byKey(const Key('torch-aa')), findsNothing);
      expect(find.byKey(const Key('brightness-aa')), findsNothing);
      expect(find.byKey(const Key('media-volume-aa')), findsOneWidget);
    });

    testWidgets('an iPhone has no ringer or volume to set', (tester) async {
      await pump(
        tester,
        const DesktopPhoneControls(
          id: 'aa',
          controls: PhoneControlsState(
            torchAvailable: true,
            torch: false,
            brightness: 70,
            ringing: false,
          ),
        ),
      );
      expect(find.byKey(const Key('ringer-aa')), findsNothing);
      expect(find.byKey(const Key('media-volume-aa')), findsNothing);
      expect(find.byKey(const Key('brightness-aa')), findsOneWidget);
      expect(find.byKey(const Key('ring-aa')), findsOneWidget);
      expect(find.textContaining('even on silent'), findsNothing);
    });

    testWidgets('the ringer and flashlight say how they are', (tester) async {
      final semantics = tester.ensureSemantics();
      await pump(
        tester,
        const DesktopPhoneControls(id: 'aa', controls: controls),
      );
      expect(
        tester.getSemantics(find.text('Vibrate')),
        isSemantics(isSelected: true, isButton: true),
      );
      expect(
        tester.getSemantics(find.text('Silent')),
        isSemantics(isSelected: false, isButton: true),
      );
      expect(
        tester.getSemantics(find.text('Flashlight')),
        isSemantics(isToggled: false, isButton: true, hasTapAction: true),
      );
      semantics.dispose();
    });

    // An overflow fails the test by itself.
    testWidgets('fits a small screen with large text', (tester) async {
      tester.view.physicalSize = const Size(360, 1600);
      tester.view.devicePixelRatio = 1;
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.view.reset);
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      await pump(
        tester,
        const Column(
          children: [
            DesktopPhoneControls(id: 'aa', controls: controls),
            DesktopPowerActions(
              desktopId: 'ab',
              desktop: 'A desktop with a long name',
              canControl: true,
              canWake: false,
            ),
            DesktopPowerActions(
              desktopId: 'ab',
              desktop: 'A desktop with a long name',
              canControl: false,
              canWake: true,
            ),
          ],
        ),
      );
      expect(find.byKey(const Key('ring-aa')), findsOneWidget);
      expect(find.byKey(const Key('wake-desktop')), findsOneWidget);
    });

    testWidgets('the phone locks and sleeps the desktop', (tester) async {
      await pump(
        tester,
        const DesktopPowerActions(
          desktopId: 'ab',
          desktop: 'Workstation',
          canControl: true,
          canWake: false,
        ),
      );
      expect(find.byKey(const Key('wake-desktop')), findsNothing);
      await tester.tap(find.byKey(const Key('lock-desktop')));
      await tester.pump();
      await tester.tap(find.byKey(const Key('sleep-desktop')));
      await tester.pump();
      expect(api.calls, containsAll(['lock desktop', 'sleep desktop']));
    });

    testWidgets('the phone wakes a desktop that is away', (tester) async {
      await pump(
        tester,
        const DesktopPowerActions(
          desktopId: 'ab',
          desktop: 'Workstation',
          canControl: false,
          canWake: true,
        ),
      );
      expect(find.byKey(const Key('lock-desktop')), findsNothing);
      await tester.tap(find.byKey(const Key('wake-desktop')));
      await tester.pump();
      expect(api.calls, contains('wake desktop'));
    });

    testWidgets('power from a phone is off until allowed', (tester) async {
      await pump(tester, const DesktopPowerCard());
      await tester.pump();
      final power = find.byKey(const Key('desktop-power'));
      expect(tester.widget<SwitchListTile>(power).value, isFalse);
      await tester.tap(power);
      await tester.pump();
      expect(api.calls, contains('power control true'));
    });
  });
}
