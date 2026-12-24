// The phone paired with several desktops: the home screen, each desktop's
// page, choosing where to send, and unpairing under an open page.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/connection.dart';
import 'package:tawam/src/desktop_chooser.dart';
import 'package:tawam/src/pair_band.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/rust/frb_generated.dart';

import 'fakes.dart';

const _long =
    'The extraordinarily long name of the workstation under the stairs';

void main() {
  final api = FakeRustLibApi();
  final system = <String>[];
  String? lastDesktop;
  bool? notificationAccess;
  // Whether the home screen's two "something's off" cards show.
  var restricted = false;

  setUpAll(() {
    RustLib.initMock(api: api);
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
            'lastDesktop' => lastDesktop,
            'hasNotificationAccess' => notificationAccess,
            'isBatteryUnrestricted' => !restricted,
            'notificationState' => restricted ? 'ask' : null,
            'sendLink' => 0,
            _ => null,
          };
        });
  });

  setUp(() {
    api.calls.clear();
    api.addressed.clear();
    api.clipboards.clear();
    api.clipboard = const ClipboardSettings(
      send: true,
      receive: true,
      available: true,
    );
    api.clipboardChanges.clear();
    api.onboarded = true;
    system.clear();
    lastDesktop = null;
    notificationAccess = null;
    restricted = false;
    debugPhoneOnIos = null;
  });

  List<PairedDesktop> three() => [
    pairedDesktop(0, link: LinkState.searching, attempt: 5),
    pairedDesktop(1, power: true),
    pairedDesktop(2),
  ];

  Future<void> pumpPhone(
    WidgetTester tester,
    List<PairedDesktop> desktops,
  ) async {
    api.current = phoneWith(desktops);
    await tester.pumpWidget(const TawamApp(role: DeviceRole.phone));
    await tester.pumpAndSettle();
  }

  Future<void> tap(WidgetTester tester, String key) async {
    final finder = find.byKey(Key(key));
    await tester.ensureVisible(finder);
    await tester.pumpAndSettle();
    await tester.tap(finder);
    await tester.pumpAndSettle();
  }

  /// The nearby list's spinner never settles.
  Future<void> frames(WidgetTester tester) async {
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
  }

  Future<void> back(WidgetTester tester) async {
    await tester.pageBack();
    await tester.pumpAndSettle();
  }

  String title(WidgetTester tester) =>
      tester.widget<Text>(find.byKey(const Key('link-title'))).data!;

  testWidgets('one paired: no cards, and another can be paired', (
    tester,
  ) async {
    await pumpPhone(tester, [pairedDesktop(0)]);
    expect(title(tester), 'Together with Desktop 0');
    expect(find.byKey(const Key('desktop-card-d0')), findsNothing);
    await tester.tap(find.byKey(const Key('pair-another')));
    await frames(tester);
    expect(find.text('Choose your desktop'), findsOneWidget);
  });

  testWidgets('several: the band sums up, with a card each in order', (
    tester,
  ) async {
    await pumpPhone(tester, [
      ...three(),
      pairedDesktop(3, link: LinkState.refused),
    ]);
    expect(title(tester), 'Together with 2 of 4 desktops');
    final tops = [
      for (var i = 0; i < 4; i++)
        tester.getTopLeft(find.byKey(Key('desktop-card-d$i'))).dy,
    ];
    expect(tops, [...tops]..sort());
    Finder on(int i, String text) => find.descendant(
      of: find.byKey(Key('desktop-card-d$i')),
      matching: find.textContaining(text),
    );
    expect(on(0, 'Away'), findsOneWidget);
    expect(on(1, 'Connected'), findsOneWidget);
    expect(on(3, 'Didn’t accept this phone'), findsOneWidget);
    expect(find.byKey(const Key('send-clipboard')), findsOneWidget);
    expect(find.byKey(const Key('send-files')), findsOneWidget);
    // Lock and sleep are on each desktop's page.
    expect(find.byKey(const Key('lock-desktop')), findsNothing);
    expect(
      tester.getSemantics(find.byKey(const Key('desktop-card-d0'))),
      isSemantics(isButton: true, label: 'Desktop 0\nAway'),
    );
  });

  testWidgets('the band for all, none and looking', (tester) async {
    await pumpPhone(tester, [pairedDesktop(0), pairedDesktop(1)]);
    expect(title(tester), 'Together with both desktops');
    Future<void> show(List<PairedDesktop> desktops) async {
      api.emit(phoneWith(desktops));
      await tester.pumpAndSettle();
    }

    await show([for (var i = 0; i < 3; i++) pairedDesktop(i)]);
    expect(title(tester), 'Together with all 3 desktops');
    await show([
      for (var i = 0; i < 2; i++)
        pairedDesktop(i, link: LinkState.searching, attempt: 1),
    ]);
    expect(title(tester), 'Looking for your desktops…');
    await show([
      for (var i = 0; i < 2; i++)
        pairedDesktop(i, link: LinkState.searching, attempt: 5),
    ]);
    expect(title(tester), 'Your desktops are away');
    await show([
      for (var i = 0; i < 2; i++) pairedDesktop(i, link: LinkState.refused),
    ]);
    expect(title(tester), 'Your desktops didn’t accept this phone');
  });

  testWidgets('at eight, pairing is explained instead', (tester) async {
    await pumpPhone(tester, [for (var i = 0; i < 8; i++) pairedDesktop(i)]);
    expect(find.byKey(const Key('pair-another')), findsNothing);
    expect(find.byKey(const Key('pair-limit')), findsOneWidget);
  });

  testWidgets('a desktop’s page: every switch is about that desktop', (
    tester,
  ) async {
    notificationAccess = true;
    await pumpPhone(tester, three());
    await tap(tester, 'desktop-card-d1');
    expect(title(tester), 'Together with Desktop 1');
    await tap(tester, 'lock-desktop');
    expect(api.addressed, ['d1 lockDesktop']);
    api.addressed.clear();

    Future<void> flip(String page, List<String> switches) async {
      await tap(tester, 'settings-$page');
      // Which desktop, in the bar.
      expect(find.text('Desktop 1'), findsOneWidget);
      for (final s in switches) {
        await tap(tester, s);
      }
      await back(tester);
    }

    await flip('notifications', ['notifications-send', 'notifications-dnd']);
    await flip('clipboard', ['clipboard-send']);
    await flip('files', ['phone-files-receive']);
    await flip('links', ['phone-links-receive']);
    await flip('media', ['phone-media-share']);
    await flip('mirror', ['phone-mirror', 'phone-camera']);
    await flip('controls', ['phone-controls']);
    expect(api.addressed.where((c) => !c.startsWith('d1 ')), isEmpty);
    for (final method in [
      'setNotificationsEnabled',
      'setDndMirrorEnabled',
      'setClipboardSettings',
      'setFilesReceiveEnabled',
      'setLinksEnabled',
      'setMediaShareEnabled',
      'setScreenMirrorEnabled',
      'setCameraEnabled',
      'setPhoneControlsEnabled',
    ]) {
      expect(api.addressed, contains('d1 $method'), reason: method);
    }
    api
      ..notificationsOn = true
      ..screenMirror = true
      ..camera = true;

    await tap(tester, 'settings-diagnostics');
    expect(api.addressed, contains('d1 diagnose'));
  });

  testWidgets('the notifications page leaves the app list to Settings', (
    tester,
  ) async {
    notificationAccess = true;
    await pumpPhone(tester, three());
    await tap(tester, 'desktop-card-d1');
    await tap(tester, 'settings-notifications');
    expect(find.byKey(const Key('notifications-send')), findsOneWidget);
    expect(find.byKey(const Key('notification-apps')), findsNothing);
    expect(find.byKey(const Key('notifications-hide-codes')), findsNothing);
    await back(tester);
    await back(tester);

    await tap(tester, 'open-settings');
    for (var i = 0; i < 3; i++) {
      expect(find.byKey(Key('settings-desktop-d$i')), findsOneWidget);
    }
    expect(find.byKey(const Key('settings-clipboard')), findsNothing);
    await tap(tester, 'settings-notifications');
    expect(find.byKey(const Key('notification-apps')), findsOneWidget);
    expect(find.byKey(const Key('notifications-hide-codes')), findsOneWidget);
    expect(find.byKey(const Key('notifications-send')), findsNothing);
    expect(find.byKey(const Key('notifications-dnd')), findsNothing);
  });

  testWidgets('a switch changed on the desktop updates live', (tester) async {
    await pumpPhone(tester, three());
    await tap(tester, 'desktop-card-d1');
    await tap(tester, 'settings-clipboard');
    bool sends() => tester
        .widget<SwitchListTile>(find.byKey(const Key('clipboard-send')))
        .value;
    const off = ClipboardSettings(send: false, receive: true, available: true);
    expect(sends(), isTrue);
    api.desktopSets('d2', off);
    await tester.pumpAndSettle();
    expect(sends(), isTrue);
    api.desktopSets('d1', off);
    await tester.pumpAndSettle();
    expect(sends(), isFalse);
  });

  testWidgets('unpairing from a desktop’s page forgets only that one', (
    tester,
  ) async {
    await pumpPhone(tester, three());
    await tap(tester, 'desktop-card-d1');
    await tap(tester, 'unpair');
    expect(find.text('Unpair Desktop 1?'), findsOneWidget);
    await tester.tap(find.widgetWithText(FilledButton, 'Unpair'));
    await tester.pumpAndSettle();
    expect(api.addressed, contains('d1 unpair'));
    expect(find.byKey(const Key('desktop-page-d1')), findsNothing);
    expect(find.byKey(const Key('desktop-card-d0')), findsOneWidget);
    expect(find.byKey(const Key('desktop-card-d1')), findsNothing);
  });

  testWidgets('a refused desktop is forgotten from its page', (tester) async {
    await pumpPhone(tester, [
      pairedDesktop(0),
      pairedDesktop(1, link: LinkState.refused),
    ]);
    await tap(tester, 'desktop-card-d1');
    await tap(tester, 'unpair');
    await tap(tester, 'forget-confirm');
    expect(api.addressed, contains('d1 unpair'));
    // One left: the home screen is the one-desktop one again.
    expect(title(tester), 'Together with Desktop 0');
  });

  for (final open in ['the page', 'a switch page', 'a dialog']) {
    testWidgets('unpaired from the desktop with $open open', (tester) async {
      await pumpPhone(tester, three());
      await tap(tester, 'desktop-card-d1');
      if (open == 'a switch page') await tap(tester, 'settings-files');
      if (open == 'a dialog') await tap(tester, 'unpair');
      api.addressed.clear();
      api.drop('d1');
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      expect(find.byKey(const Key('desktop-page-d1')), findsNothing);
      expect(find.byType(AlertDialog), findsNothing);
      expect(find.byType(SwitchListTile), findsNothing);
      expect(find.byKey(const Key('desktop-card-d0')), findsOneWidget);
      expect(find.text('Desktop 1 is no longer paired'), findsOneWidget);
      expect(api.addressed, isEmpty);
    });
  }

  testWidgets('unpaired while its Settings switch page is open', (
    tester,
  ) async {
    await pumpPhone(tester, [pairedDesktop(0)]);
    await tap(tester, 'open-settings');
    await tap(tester, 'settings-links');
    api.drop('d0');
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('phone-links-card')), findsNothing);
    expect(find.text('Not paired yet'), findsOneWidget);
  });

  test('connected first, the last used on top of its group', () {
    final desktops = [
      pairedDesktop(0, link: LinkState.searching),
      pairedDesktop(1),
      pairedDesktop(2, link: LinkState.refused),
      pairedDesktop(3),
    ];
    expect(chooserOrder(desktops, null), ['d1', 'd3', 'd0', 'd2']);
    expect(chooserOrder(desktops, 'd3'), ['d3', 'd1', 'd0', 'd2']);
    expect(chooserOrder(desktops, 'd2'), ['d1', 'd3', 'd2', 'd0']);
    expect(chooserOrder(desktops, 'gone'), ['d1', 'd3', 'd0', 'd2']);
  });

  testWidgets('one paired sends files without asking', (tester) async {
    await pumpPhone(tester, [pairedDesktop(0)]);
    await tap(tester, 'send-files');
    expect(find.byKey(const Key('desktop-chooser')), findsNothing);
    expect(system, contains('pickAndSendFiles {desktop: d0}'));
  });

  testWidgets('several: sending files asks where', (tester) async {
    lastDesktop = 'd2';
    await pumpPhone(tester, three());
    await tap(tester, 'send-files');
    double top(int i) => tester.getTopLeft(find.byKey(Key('choose-d$i'))).dy;
    expect(top(2), lessThan(top(1)));
    expect(top(1), lessThan(top(0)));
    expect(find.text('Away · goes when it’s back'), findsOneWidget);
    await tap(tester, 'choose-d0');
    expect(system, contains('pickAndSendFiles {desktop: d0}'));
  });

  testWidgets('a desktop unpaired while choosing drops off the list', (
    tester,
  ) async {
    await pumpPhone(tester, three());
    await tap(tester, 'send-files');
    api.drop('d1');
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('choose-d1')), findsNothing);
    api.drop('d0');
    api.drop('d2');
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('desktop-chooser')), findsNothing);
    expect(system.where((c) => c.startsWith('pickAndSendFiles')), isEmpty);
  });

  testWidgets('backing out of the chooser sends nothing', (tester) async {
    await pumpPhone(tester, three());
    await tap(tester, 'send-files');
    await tester.tapAt(const Offset(10, 10));
    await tester.pumpAndSettle();
    expect(system.where((c) => c.startsWith('pickAndSendFiles')), isEmpty);
  });

  for (final unpaired in [false, true]) {
    testWidgets('iPhone: a link goes to the chosen desktop'
        '${unpaired ? ', unless it’s unpaired meanwhile' : ''}', (
      tester,
    ) async {
      debugPhoneOnIos = true;
      await pumpPhone(tester, three());
      await tap(tester, 'send-link');
      await tap(tester, 'choose-d2');
      expect(find.text('Send a link to Desktop 2'), findsOneWidget);
      await tester.enterText(
        find.byKey(const Key('send-link-url')),
        'example.com',
      );
      if (unpaired) api.drop('d2');
      await tap(tester, 'send-link-submit');
      final sent = system.where((c) => c.startsWith('sendLink'));
      if (unpaired) {
        expect(sent, isEmpty);
        expect(find.text('Desktop 2 is no longer paired'), findsOneWidget);
      } else {
        expect(sent, ['sendLink {desktop: d2, text: https://example.com}']);
      }
      debugPhoneOnIos = null;
    });
  }

  testWidgets('iPhone: a transfer says which desktop, with several', (
    tester,
  ) async {
    debugPhoneOnIos = true;
    const channel = EventChannel('app.tawam/transfers');
    late MockStreamHandlerEventSink transfers;
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockStreamHandler(
      channel,
      MockStreamHandler.inline(
        onListen: (_, sink) {
          transfers = sink;
        },
      ),
    );
    addTearDown(() => messenger.setMockStreamHandler(channel, null));
    await pumpPhone(tester, three());
    transfers.success({
      'id': 'd1.7',
      'name': 'photo.jpg',
      'state': 'active',
      'incoming': false,
      'done': 1,
      'total': 2,
      'desktopId': 'd1',
      'desktop': 'Desktop 1',
    });
    await tester.pumpAndSettle();
    expect(find.text('To Desktop 1'), findsOneWidget);
    await tap(tester, 'phone-cancel-d1.7');
    expect(system, contains('cancelTransfer d1.7'));
    debugPhoneOnIos = null;
  });

  testWidgets('pairing: a paired desktop can’t be picked', (tester) async {
    await pumpPhone(tester, [pairedDesktop(0), pairedDesktop(1)]);
    await tester.tap(find.byKey(const Key('pair-another')));
    await frames(tester);
    api.nearby.add(const [
      NearbyDesktop(
        shortId: 'DESK-0001-ABCD-EFGH',
        name: 'Desktop 1',
        addresses: ['10.0.0.1:1'],
      ),
      NearbyDesktop(
        shortId: 'NEWD-ESKT-ABCD-EFGH',
        name: 'Laptop',
        addresses: ['10.0.0.2:1'],
      ),
    ]);
    await frames(tester);
    expect(find.textContaining('· Paired'), findsOneWidget);
    await tester.tap(find.byKey(const Key('nearby-DESK-0001-ABCD-EFGH')));
    await frames(tester);
    expect(find.text('Choose your desktop'), findsOneWidget);
    await tester.tap(find.byKey(const Key('nearby-NEWD-ESKT-ABCD-EFGH')));
    await frames(tester);
    expect(find.text('Enter the code'), findsOneWidget);
  });

  testWidgets('pairing: a desktop that refuses can be paired again', (
    tester,
  ) async {
    await pumpPhone(tester, [
      pairedDesktop(0),
      pairedDesktop(1, link: LinkState.refused),
    ]);
    await tester.tap(find.byKey(const Key('pair-another')));
    await frames(tester);
    api.nearby.add(const [
      NearbyDesktop(
        shortId: 'DESK-0001-ABCD-EFGH',
        name: 'Desktop 1',
        addresses: ['10.0.0.1:1'],
      ),
    ]);
    await frames(tester);
    expect(find.textContaining('· Paired'), findsNothing);
    await tester.tap(find.byKey(const Key('nearby-DESK-0001-ABCD-EFGH')));
    await frames(tester);
    expect(find.text('Enter the code'), findsOneWidget);
  });

  for (final (error, shown) in [
    (
      'this phone is already paired with Laptop',
      'This phone is already paired with Laptop.',
    ),
    (
      'already paired with 8 desktops; unpair one first',
      'This phone is paired with 8 desktops, the most it can have. Unpair '
          'one first.',
    ),
  ]) {
    testWidgets('pairing says plainly: $error', (tester) async {
      api.pairError = error;
      addTearDown(() => api.pairError = null);
      api.current = phoneWith([pairedDesktop(0)]);
      await tester.pumpWidget(
        MaterialApp(home: PairDialog(scan: (_) async => 'tawam://pair?x')),
      );
      await tester.tap(find.byKey(const Key('scan-qr')));
      await frames(tester);
      expect(find.text(shown), findsOneWidget);
    });
  }

  testWidgets('first run: the switches are for the desktop just paired', (
    tester,
  ) async {
    api.onboarded = false;
    await pumpPhone(tester, []);
    await tap(tester, 'onboarding-action');
    api.emit(phoneWith([pairedDesktop(4)]));
    await tester.pumpAndSettle();
    // Android's steps say nothing in this fake, or are allowed.
    expect(find.byKey(const Key('onboarding-features')), findsOneWidget);
    await tap(tester, 'onboarding-links');
    expect(api.addressed, contains('d4 setLinksEnabled'));
    expect(api.addressed.where((c) => !c.startsWith('d4 ')), isEmpty);
    api.desktopSets(
      'd4',
      const ClipboardSettings(send: false, receive: true, available: true),
    );
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<SwitchListTile>(
            find.byKey(const Key('onboarding-clipboard-send')),
          )
          .value,
      isFalse,
    );
    // Unpaired from its side: nothing left for this step.
    api.drop('d4');
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('onboarding-done')), findsOneWidget);
    api.phoneLinks = true;
  });

  testWidgets(
    'first run without pairing: “Not now” asks nothing of a desktop',
    (tester) async {
      notificationAccess = false;
      api.onboarded = false;
      await pumpPhone(tester, []);
      await tap(tester, 'onboarding-action');
      await tap(tester, 'onboarding-skip');
      expect(find.byKey(const Key('onboarding-access')), findsOneWidget);
      await tap(tester, 'onboarding-skip');
      expect(tester.takeException(), isNull);
      expect(find.byKey(const Key('onboarding-done')), findsOneWidget);
      expect(api.addressed, isEmpty);
    },
  );

  for (final direction in TextDirection.values) {
    testWidgets('eight long names fit a small phone, large text, '
        '${direction.name}', (tester) async {
      tester.view.physicalSize = const Size(320, 568);
      tester.view.devicePixelRatio = 1;
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.view.reset);
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      notificationAccess = true;
      restricted = true;
      api.current = phoneWith([
        for (var i = 0; i < 8; i++)
          pairedDesktop(
            i,
            name: '$_long $i',
            link: i.isEven ? LinkState.connected : LinkState.refused,
            power: true,
          ),
      ]);
      await tester.pumpWidget(
        Directionality(
          textDirection: direction,
          child: MaterialApp(
            theme: tawamTheme(Brightness.light),
            builder: (context, child) =>
                Directionality(textDirection: direction, child: child!),
            home: const HomePage(role: DeviceRole.phone),
          ),
        ),
      );
      await tester.pumpAndSettle();
      // A RenderFlex overflow fails the test as it's laid out.
      await tap(tester, 'send-files');
      await tester.drag(
        find.byKey(const Key('desktop-chooser')),
        const Offset(0, -2000),
      );
      await tester.pumpAndSettle();
      await tester.tapAt(const Offset(160, 5));
      await tester.pumpAndSettle();
      await tap(tester, 'desktop-card-d0');
      for (final page in [
        'notifications',
        'clipboard',
        'files',
        'links',
        'media',
        'mirror',
        'controls',
      ]) {
        await tap(tester, 'settings-$page');
        await back(tester);
      }
      await tap(tester, 'unpair');
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      await back(tester);
      await tap(tester, 'open-settings');
      await tap(tester, 'settings-desktop-d7');
      await back(tester);
      await back(tester);
      expect(find.byType(ConnectionPanel), findsOneWidget);
    });
  }
  testWidgets('dialogs and the first run fit a small phone, large text', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(320, 568);
    tester.view.devicePixelRatio = 1;
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.view.reset);
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    debugPhoneOnIos = true;
    await pumpPhone(tester, [
      pairedDesktop(0, name: _long, link: LinkState.refused),
      pairedDesktop(1, name: '$_long too'),
    ]);
    await tap(tester, 'send-link');
    await tap(tester, 'choose-d0');
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    await tap(tester, 'desktop-card-d0');
    await tap(tester, 'unpair');
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    await back(tester);

    await tester.ensureVisible(find.byKey(const Key('pair-another')));
    await tester.tap(find.byKey(const Key('pair-another')));
    await frames(tester);
    api.nearby.add(const [
      NearbyDesktop(
        shortId: 'DESK-0001-ABCD-EFGH',
        name: _long,
        addresses: ['10.0.0.1:1'],
      ),
    ]);
    await frames(tester);
    expect(tester.takeException(), isNull);
    debugPhoneOnIos = null;

    api.onboarded = false;
    await tester.pumpWidget(const SizedBox());
    await pumpPhone(tester, []);
    await tap(tester, 'onboarding-action');
    api.emit(phoneWith([pairedDesktop(0, name: _long)]));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('onboarding-features')), findsOneWidget);
  });
}
