/// Fakes shared by the widget tests and the screenshot run
/// (integration_test/screens_test.dart).
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/desktop_setup.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/rust/api/qr.dart';
import 'package:tawam/src/rust/frb_generated.dart';

const notStarted = PhoneState(started: false, deviceId: '', desktops: []);

const desktop = DesktopInfo(
  id: 'ab',
  shortId: 'ABCD-EFGH-IJKL-MNOP',
  name: 'Workstation',
);

/// The desktop `i` of several: ID "d0", "d1"…
PairedDesktop pairedDesktop(
  int i, {
  LinkState link = LinkState.connected,
  String? name,
  int attempt = 0,
  bool power = false,
}) => PairedDesktop(
  info: DesktopInfo(
    id: 'd$i',
    shortId: 'DESK-000$i-ABCD-EFGH',
    name: name ?? 'Desktop $i',
  ),
  link: link,
  attempt: attempt,
  power: power,
  canWake: false,
);

PhoneState phoneWith(List<PairedDesktop> desktops) =>
    PhoneState(started: true, deviceId: 'WXYZ', desktops: desktops);

/// Stands in for the native Rust library so widget tests run without it.
class FakeRustLibApi implements RustLibApi {
  final states = StreamController<PhoneState>.broadcast();
  PhoneState current = notStarted;
  int unpairs = 0;

  final desktopStates = StreamController<DesktopState>.broadcast();
  final nearby = StreamController<List<NearbyDesktop>>.broadcast();
  final calls = <String>[];

  /// "ID method" for every call made about one desktop.
  final addressed = <String>[];

  /// Changes a desktop made to its own clipboard switches.
  final clipboardChanges = <String, StreamController<ClipboardSettings>>{};
  final clipboards = <String, ClipboardSettings>{};

  void emit(PhoneState state) {
    current = state;
    states.add(state);
  }

  @override
  String crateApiInfoCoreVersion() => '9.9.9';

  @override
  int crateApiInfoProtocolVersion() => 42;

  @override
  Future<void> crateApiInfoInitApp() async {}

  @override
  PhoneState crateApiPhonePhoneState() => current;

  @override
  Stream<PhoneState> crateApiPhoneWatchPhoneState() => states.stream;

  @override
  void crateApiPhoneNudge() {}

  @override
  Future<void> crateApiPhoneUnpair({required String desktopId}) async {
    addressed.add('$desktopId unpair');
    unpairs++;
    drop(desktopId);
  }

  /// As the core does when either side unpairs.
  void drop(String desktopId) => emit(
    PhoneState(
      started: current.started,
      deviceId: current.deviceId,
      desktops: [
        for (final d in current.desktops)
          if (d.info.id != desktopId) d,
      ],
    ),
  );

  /// The desktop changes its own switches.
  void desktopSets(String desktopId, ClipboardSettings settings) {
    clipboards[desktopId] = settings;
    clipboardChanges[desktopId]?.add(settings);
  }

  @override
  Stream<List<NearbyDesktop>> crateApiPhoneWatchNearbyDesktops() =>
      nearby.stream;

  @override
  Future<DesktopInfo> crateApiPhonePairWithCode({
    required List<String> addresses,
    required String code,
  }) async {
    calls.add('pair ${addresses.join(',')} $code');
    return desktop;
  }

  @override
  Future<String> crateApiPhoneExportLog() async => 'log';

  /// Why the core refuses to pair, if it does.
  String? pairError;

  Diagnosis diagnosis = const Diagnosis(
    causes: [Cause.connected],
    port: 47120,
    tried: [],
  );

  @override
  Future<Diagnosis> crateApiPhoneDiagnose({
    required String desktopId,
    required NetworkInfo network,
  }) async {
    addressed.add('$desktopId diagnose');
    calls.add(
      'diagnose lan=${network.onLan} vpn=${network.vpn} ${network.subnets}',
    );
    return diagnosis;
  }

  @override
  Future<void> crateApiPhoneSetDesktopAddress({
    required String desktopId,
    required String address,
  }) async {
    addressed.add('$desktopId setDesktopAddress');
    if (!address.contains('.')) throw AnyhowException('not an IP address');
    calls.add('address $address');
  }

  @override
  Future<DesktopInfo> crateApiPhonePairWithLink({required String link}) async {
    if (pairError != null) throw AnyhowException(pairError!);
    calls.add('pair link $link');
    return desktop;
  }

  @override
  QrModules crateApiQrQrModules({required String text}) =>
      const QrModules(size: 2, dark: [true, false, false, true]);

  var onboarded = true;

  @override
  bool crateApiPhoneOnboarded() => onboarded;

  @override
  Future<void> crateApiPhoneFinishOnboarding() async {
    calls.add('onboarded');
    onboarded = true;
  }

  String filesDir = '/home/me/Downloads/Tawam';

  @override
  Future<String> crateApiDesktopDesktopFilesDir() async => filesDir;

  @override
  Future<bool> crateApiDesktopDesktopFilesDirIsDefault() async =>
      filesDir == '/home/me/Downloads/Tawam';

  @override
  Future<void> crateApiDesktopPickDesktopFilesDir() async {
    calls.add('pick files dir');
    filesDir = '/data/Phone';
  }

  @override
  Future<void> crateApiDesktopResetDesktopFilesDir() async {
    calls.add('reset files dir');
    filesDir = '/home/me/Downloads/Tawam';
  }

  @override
  Stream<DesktopState> crateApiDesktopWatchDesktopState() =>
      desktopStates.stream;

  @override
  Future<PairingWindow> crateApiDesktopStartPairing() async {
    calls.add('start');
    return const PairingWindow(code: '123456', link: '', secondsLeft: 120);
  }

  @override
  Future<void> crateApiDesktopCancelPairing() async => calls.add('cancel');

  @override
  Future<void> crateApiDesktopOpenMirror({required String id}) async =>
      calls.add('mirror $id');

  @override
  Future<void> crateApiDesktopOpenCamera({required String id}) async =>
      calls.add('camera $id');

  var camera = true;

  @override
  Future<bool> crateApiPhoneCameraEnabled({required String desktopId}) async {
    addressed.add('$desktopId cameraEnabled');
    return camera;
  }

  @override
  Future<void> crateApiPhoneSetCameraEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setCameraEnabled');
    calls.add('camera $enabled');
    camera = enabled;
  }

  var screenMirror = true;

  bool phoneControls = true;
  bool batteryAlerts = true;
  bool powerControl = false;

  @override
  Future<bool> crateApiPhonePhoneControlsEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId phoneControlsEnabled');
    return phoneControls;
  }

  @override
  Future<void> crateApiPhoneSetPhoneControlsEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setPhoneControlsEnabled');
    calls.add('phone controls $enabled');
  }

  @override
  Future<bool> crateApiDesktopDesktopBatteryAlerts() async => batteryAlerts;

  @override
  Future<void> crateApiDesktopSetDesktopBatteryAlerts({
    required bool enabled,
  }) async => calls.add('battery alerts $enabled');

  @override
  Future<bool> crateApiDesktopDesktopPowerControl() async => powerControl;

  @override
  Future<void> crateApiDesktopSetDesktopPowerControl({
    required bool enabled,
  }) async => calls.add('power control $enabled');

  @override
  Future<void> crateApiDesktopSetPhoneControl({
    required String id,
    required String control,
    required int value,
  }) async => calls.add('control $id $control $value');

  @override
  Future<void> crateApiPhoneLockDesktop({required String desktopId}) async {
    addressed.add('$desktopId lockDesktop');
    calls.add('lock desktop');
  }

  @override
  Future<void> crateApiPhoneSleepDesktop({required String desktopId}) async {
    addressed.add('$desktopId sleepDesktop');
    calls.add('sleep desktop');
  }

  @override
  Future<void> crateApiPhoneWakeDesktop({required String desktopId}) async {
    addressed.add('$desktopId wakeDesktop');
    calls.add('wake desktop');
  }

  @override
  Future<void> crateApiDesktopStartMirrorRecording({
    required String stamp,
  }) async => calls.add('record');

  @override
  Future<String> crateApiDesktopStopMirrorRecording() async {
    calls.add('stop recording');
    return '/home/me/clip.mp4';
  }

  @override
  Future<bool> crateApiPhoneScreenMirrorEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId screenMirrorEnabled');
    return screenMirror;
  }

  @override
  Future<void> crateApiPhoneSetScreenMirrorEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setScreenMirrorEnabled');
    calls.add('screen mirror $enabled');
    screenMirror = enabled;
  }

  var screenSound = true;

  @override
  Future<bool> crateApiPhoneScreenSoundEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId screenSoundEnabled');
    return screenSound;
  }

  @override
  Future<void> crateApiPhoneSetScreenSoundEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setScreenSoundEnabled');
    calls.add('screen sound $enabled');
    screenSound = enabled;
  }

  @override
  Future<int> crateApiDesktopStartMirrorSound() async => 8;

  var screenControl = false;

  @override
  Future<bool> crateApiPhoneScreenControlEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId screenControlEnabled');
    return screenControl;
  }

  @override
  Future<void> crateApiPhoneSetScreenControlEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setScreenControlEnabled');
    calls.add('screen control $enabled');
    screenControl = enabled;
  }

  @override
  Future<void> crateApiDesktopMirrorPointer({
    required String action,
    required double x,
    required double y,
  }) async => calls.add(
    'pointer $action ${x.toStringAsFixed(2)} ${y.toStringAsFixed(2)}',
  );

  @override
  Future<void> crateApiDesktopMirrorScroll({
    required double x,
    required double y,
    required double dx,
    required double dy,
  }) async => calls.add('scroll ${dy.toStringAsFixed(2)}');

  @override
  Future<void> crateApiDesktopMirrorButton({required String name}) async =>
      calls.add('button $name');

  @override
  Future<void> crateApiDesktopMirrorText({required String text}) async =>
      calls.add('text $text');

  @override
  Future<void> crateApiDesktopMirrorKey({required String name}) async =>
      calls.add('key $name');

  @override
  Future<void> crateApiDesktopMirrorDim({required bool dim}) async =>
      calls.add('dim $dim');

  @override
  Future<void> crateApiDesktopConfirmPhone({required String id}) async =>
      calls.add('confirm $id');

  @override
  Future<void> crateApiDesktopUnpairPhone({required String id}) async =>
      calls.add('unpair $id');

  @override
  Future<void> crateApiDesktopRenamePhone({
    required String id,
    required String name,
  }) async => calls.add('rename $id $name');

  var clipboard = const ClipboardSettings(
    send: true,
    receive: true,
    available: true,
  );

  @override
  Future<ClipboardSettings> crateApiPhoneClipboardSettings({
    required String desktopId,
  }) async {
    addressed.add('$desktopId clipboardSettings');
    return clipboards[desktopId] ?? clipboard;
  }

  @override
  Stream<ClipboardSettings> crateApiPhoneWatchClipboardSettings({
    required String desktopId,
  }) {
    addressed.add('$desktopId watchClipboardSettings');
    return (clipboardChanges[desktopId] ??= StreamController.broadcast())
        .stream;
  }

  @override
  Future<void> crateApiPhoneSetClipboardSettings({
    required String desktopId,
    required ClipboardSettings settings,
  }) async {
    addressed.add('$desktopId setClipboardSettings');
    calls.add(
      'phone clipboard send=${settings.send} receive=${settings.receive}',
    );
    clipboard = settings;
    clipboards[desktopId] = settings;
  }

  @override
  Future<ClipboardSettings> crateApiDesktopDesktopClipboardSettings() async =>
      clipboard;

  @override
  Future<void> crateApiDesktopSetDesktopClipboardSettings({
    required ClipboardSettings settings,
  }) async {
    calls.add(
      'desktop clipboard send=${settings.send} receive=${settings.receive}',
    );
    clipboard = settings;
  }

  var notificationsOn = true;
  var apps = [
    const NotificationApp(
      package: 'com.chat',
      name: 'Chat',
      enabled: true,
      sensitive: false,
    ),
    const NotificationApp(
      package: 'com.game',
      name: 'Game',
      enabled: false,
      sensitive: false,
    ),
    const NotificationApp(
      package: 'com.bank',
      name: 'Bank',
      enabled: false,
      sensitive: true,
    ),
  ];
  var hideCodes = true;

  @override
  Future<bool> crateApiPhoneNotificationHideCodes() async => hideCodes;

  @override
  Future<void> crateApiPhoneSetNotificationHideCodes({
    required bool enabled,
  }) async {
    calls.add('hide codes $enabled');
    hideCodes = enabled;
  }

  @override
  Future<bool> crateApiPhoneNotificationsEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId notificationsEnabled');
    return notificationsOn;
  }

  @override
  Future<void> crateApiPhoneSetNotificationsEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setNotificationsEnabled');
    calls.add('notifications $enabled');
    notificationsOn = enabled;
  }

  @override
  Future<List<NotificationApp>> crateApiPhoneNotificationApps() async => apps;

  @override
  Future<void> crateApiPhoneSetNotificationAppEnabled({
    required String package,
    required bool enabled,
  }) async {
    calls.add('app $package $enabled');
    apps = [
      for (final a in apps)
        a.package == package
            ? NotificationApp(
                package: a.package,
                name: a.name,
                enabled: enabled,
                sensitive: a.sensitive,
              )
            : a,
    ];
  }

  var desktopNotifications = const DesktopNotificationSettings(
    enabled: true,
    available: true,
    reply: false,
  );

  @override
  Future<DesktopNotificationSettings>
  crateApiDesktopDesktopNotificationSettings() async => desktopNotifications;

  @override
  Future<void> crateApiDesktopSetDesktopNotifications({
    required bool enabled,
  }) async => calls.add('desktop notifications $enabled');

  var dndMirror = true;

  @override
  Future<bool> crateApiPhoneDndMirrorEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId dndMirrorEnabled');
    return dndMirror;
  }

  @override
  Future<void> crateApiPhoneSetDndMirrorEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setDndMirrorEnabled');
    calls.add('dnd mirror $enabled');
    dndMirror = enabled;
  }

  @override
  Future<DesktopDndSettings> crateApiDesktopDesktopDndSettings() async =>
      const DesktopDndSettings(enabled: true, available: true);

  @override
  Future<void> crateApiDesktopSetDesktopDndMirror({
    required bool enabled,
  }) async => calls.add('desktop dnd mirror $enabled');

  var mediaShare = true;

  @override
  Future<bool> crateApiPhoneMediaShareEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId mediaShareEnabled');
    return mediaShare;
  }

  @override
  Future<void> crateApiPhoneSetMediaShareEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setMediaShareEnabled');
    calls.add('media share $enabled');
    mediaShare = enabled;
  }

  var desktopMedia = defaultDesktopMedia;

  @override
  Future<DesktopMediaSettings> crateApiDesktopDesktopMediaSettings() async =>
      desktopMedia;

  @override
  Future<void> crateApiDesktopSetDesktopMediaSettings({
    required DesktopMediaSettings settings,
  }) async {
    calls.add(
      'desktop media ${settings.pauseForCalls} ${settings.resumeAfterCall} '
      '${settings.turnDown} ${settings.callVolume} ${settings.share}',
    );
    desktopMedia = settings;
  }

  @override
  Future<void> crateApiDesktopSendDesktopReply({
    required String id,
    required String text,
  }) async => calls.add('reply $id $text');

  @override
  Future<void> crateApiDesktopCancelDesktopReply({required String id}) async =>
      calls.add('cancel reply $id');

  var phoneFilesReceive = true;

  @override
  Future<bool> crateApiPhoneFilesReceiveEnabled({
    required String desktopId,
  }) async {
    addressed.add('$desktopId filesReceiveEnabled');
    return phoneFilesReceive;
  }

  @override
  Future<void> crateApiPhoneSetFilesReceiveEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setFilesReceiveEnabled');
    calls.add('phone receive files $enabled');
    phoneFilesReceive = enabled;
  }

  final transfers = StreamController<List<DesktopTransfer>>.broadcast();
  var filesReceive = true;

  @override
  Stream<List<DesktopTransfer>> crateApiDesktopWatchDesktopTransfers() =>
      transfers.stream;

  @override
  Future<bool> crateApiDesktopDesktopFilesReceive() async => filesReceive;

  var fileMenus = true;

  @override
  Future<bool> crateApiDesktopDesktopFileMenus() async => fileMenus;

  @override
  Future<void> crateApiDesktopSetDesktopFileMenus({
    required bool enabled,
  }) async {
    calls.add('file menus $enabled');
    fileMenus = enabled;
  }

  @override
  Future<void> crateApiDesktopSetDesktopFilesReceive({
    required bool enabled,
  }) async {
    calls.add('receive files $enabled');
    filesReceive = enabled;
  }

  @override
  Future<void> crateApiDesktopPickAndSendFiles({required String id}) async =>
      calls.add('pick $id');

  @override
  Future<void> crateApiDesktopSendFilesToPhone({
    required String id,
    required List<String> paths,
  }) async => calls.add('send $id ${paths.join(',')}');

  @override
  Future<void> crateApiDesktopCancelDesktopTransfer({
    required String id,
  }) async => calls.add('cancel transfer $id');

  @override
  Future<void> crateApiDesktopShowDesktopTransfer({required String id}) async =>
      calls.add('show transfer $id');

  var desktopLinkChoice = LinkChoice.ask;

  @override
  Future<LinkChoice> crateApiDesktopDesktopLinks() async => desktopLinkChoice;

  @override
  Future<void> crateApiDesktopSetDesktopLinks({
    required LinkChoice choice,
  }) async {
    calls.add('links ${choice.name}');
    desktopLinkChoice = choice;
  }

  @override
  Future<void> crateApiDesktopSendLinkToPhone({
    required String id,
    required String url,
  }) async {
    if (url.startsWith('javascript:') || url.contains('#')) {
      throw AnyhowException(
        'only web and email links, or a phone number, can be sent',
      );
    }
    calls.add('send link $id $url');
  }

  /// What `send_clipboard_to_phone` says when there's nothing to send.
  String? clipboardError;

  @override
  Future<void> crateApiDesktopSendClipboardToPhone({required String id}) async {
    if (clipboardError != null) throw AnyhowException(clipboardError!);
    calls.add('send clipboard $id');
  }

  var phoneLinks = true;

  @override
  Future<bool> crateApiPhoneLinksEnabled({required String desktopId}) async {
    addressed.add('$desktopId linksEnabled');
    return phoneLinks;
  }

  @override
  Future<void> crateApiPhoneSetLinksEnabled({
    required String desktopId,
    required bool enabled,
  }) async {
    addressed.add('$desktopId setLinksEnabled');
    calls.add('phone links $enabled');
    phoneLinks = enabled;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

/// The desktop's setup checks in a home folder of their own, running no real
/// program: `xdg-mime` answers from [tel], `systemctl` says not enabled.
class FakeSetup {
  final home = Directory.systemTemp.createTempSync('tawam-setup-');
  final runs = <String>[];

  /// The `tel:` handler `xdg-mime` reports.
  var tel = '';

  late final setup = DesktopSetup(
    env: {'HOME': home.path, 'XDG_CONFIG_DIRS': '${home.path}/xdg', 'PATH': ''},
    run: (exe, args) async {
      runs.add('$exe ${args.join(' ')}');
      if (exe == 'xdg-mime' && args.first == 'query') {
        return ProcessResult(0, 0, '$tel\n', '');
      }
      if (exe == 'xdg-mime') {
        tel = args[1];
        return ProcessResult(0, 0, '', '');
      }
      return ProcessResult(0, 1, 'disabled\n', '');
    },
    flatpak: false,
    macos: false,
  );

  /// Back to a fresh desktop: nothing set up, the card not put away.
  void reset() {
    for (final f in home.listSync()) {
      f.deleteSync(recursive: true);
    }
    runs.clear();
    tel = '';
  }
}

const defaultDesktopMedia = DesktopMediaSettings(
  pauseForCalls: true,
  resumeAfterCall: true,
  turnDown: false,
  callVolume: 20,
  turnDownAvailable: true,
  share: true,
);
