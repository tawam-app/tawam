import 'dart:io';

import 'package:flutter/services.dart';

/// Where an Android permission stands (Permissions.kt).
enum PermissionState {
  granted,

  /// Android will show its dialog.
  ask,

  /// Refused for good: only App info (or Android's notification settings)
  /// can allow it now.
  blocked;

  static PermissionState? parse(String? name) => switch (name) {
    'granted' => granted,
    'ask' => ask,
    'blocked' => blocked,
    _ => null,
  };
}

/// A runtime permission Tawam asks for at the moment of use.
enum AndroidPermission { camera, sound }

/// Phone platform helpers (MainActivity.kt, SystemChannel.swift, channel
/// `app.tawam/system`). On other platforms they do nothing and return null.
/// On iOS the channel answers every method; Android-only ones return null.
abstract final class AndroidSystem {
  static const _channel = MethodChannel('app.tawam/system');

  static Future<T?> _call<T>(String method, [Object? args]) async {
    try {
      return await _channel.invokeMethod<T>(method, args);
    } on MissingPluginException {
      return null; // Desktop, or a widget test.
    } on PlatformException {
      if (Platform.isIOS) return null;
      rethrow;
    }
  }

  /// The link's status notification needs it on Android 13+.
  /// The app's private files folder.
  static Future<String?> filesDir() => _call<String>('filesDir');

  /// Why the phone core didn't start (say the Android Keystore failed), or
  /// null if it did.
  static Future<String?> startError() => _call<String>('startError');

  static Future<void> requestNotificationPermission() =>
      _call<void>('requestNotificationPermission');

  /// Whether Tawam may post notifications (always on Android 12 and older).
  static Future<bool?> hasNotificationPermission() =>
      _call<bool>('hasNotificationPermission');

  /// Android drops multicast on Wi-Fi unless an app holds a lock; finding
  /// desktops (mDNS) needs it. The service holds its own while paired.
  static Future<void> holdMulticast(bool hold) =>
      _call<void>('holdMulticast', hold);

  /// Whether Android lets Tawam run unrestricted in the background.
  static Future<bool?> isBatteryUnrestricted() =>
      _call<bool>('isBatteryUnrestricted');

  /// Asks Android (with the system dialog) to stop optimizing Tawam's battery use.
  static Future<void> requestBatteryExemption() =>
      _call<void>('requestBatteryExemption');

  /// Whether the user let Tawam read notifications (to send them on).
  static Future<bool?> hasNotificationAccess() =>
      _call<bool>('hasNotificationAccess');

  /// Opens Android's page for allowing notification access.
  static Future<void> requestNotificationAccess() =>
      _call<void>('requestNotificationAccess');

  /// Where `permission` stands; null off Android.
  static Future<PermissionState?> permissionState(
    AndroidPermission permission,
  ) => _call<String>(
    'permissionState',
    permission.name,
  ).then(PermissionState.parse);

  /// Android's dialog for `permission` (after Tawam's explanation), if it
  /// still shows one; the state after it.
  static Future<PermissionState?> requestPermission(
    AndroidPermission permission,
  ) => _call<String>(
    'requestPermission',
    permission.name,
  ).then(PermissionState.parse);

  /// Whether Tawam's own notifications show: blocked when they're turned off
  /// for the app, or refused for good on Android 13+; null off Android.
  static Future<PermissionState?> notificationState() =>
      _call<String>('notificationState').then(PermissionState.parse);

  /// Android's page for Tawam's notifications.
  static Future<void> openNotificationSettings() =>
      _call<void>('openNotificationSettings');

  /// Opens Tawam's App info page (for "Allow restricted settings"); on iOS,
  /// Tawam's page in Settings.
  static Future<void> openAppInfo() => _call<void>('openAppInfo');

  /// Whether iOS was told not to let Tawam use the camera; null off iOS.
  static Future<bool?> iosCameraBlocked() => _call<bool>('cameraBlocked');

  /// Whether received files can go into Download: always on Android 10+,
  /// with the storage permission on 8–9.
  static Future<bool?> canWriteDownloads() => _call<bool>('canWriteDownloads');

  /// Asks for the storage permission (Android 8–9).
  static Future<void> requestWriteDownloads() =>
      _call<void>('requestWriteDownloads');

  /// Whether Android lets Tawam set the screen's brightness.
  static Future<bool?> canSetBrightness() => _call<bool>('canSetBrightness');

  /// Opens Android's screen for allowing it.
  static Future<void> openBrightnessSettings() =>
      _call<void>('openBrightnessSettings');

  /// Whether Tawam's accessibility service (screen control) is turned on.
  static Future<bool?> isControlServiceOn() =>
      _call<bool>('isControlServiceOn');

  /// Opens Android's accessibility settings, where it's turned on.
  static Future<void> openAccessibilitySettings() =>
      _call<void>('openAccessibilitySettings');

  /// Whether Android may grey out notification access for Tawam until the
  /// user allows restricted settings (Android 13+, not installed from Play).
  static Future<bool?> mayRestrictSettings() =>
      _call<bool>('mayRestrictSettings');

  /// Whether this phone has a maker's own background setting Tawam can open
  /// (Huawei's App launch, Xiaomi's Autostart…); see PhoneMaker.kt.
  static Future<bool?> hasMakerSettings() => _call<bool>('hasMakerSettings');

  /// Opens that setting. False if it couldn't.
  static Future<bool?> openMakerSettings() => _call<bool>('openMakerSettings');

  /// Phone maker, lower case ("samsung", "xiaomi", "google").
  static Future<String?> manufacturer() => _call<String>('manufacturer');

  /// The phone's network: `lan` (on Wi-Fi or Ethernet), `vpn`, and `subnets`
  /// (`192.168.1.5/24`).
  static Future<Map<Object?, Object?>?> networkInfo() =>
      _call<Map<Object?, Object?>>('networkInfo');

  static Future<void> openUrl(String url) => _call<void>('openUrl', url);

  /// Opens the share sheet with `text`.
  static Future<void> shareText(String text, {required String subject}) =>
      _call<void>('shareText', {'text': text, 'subject': subject});

  /// Sends what's on the clipboard to every desktop (Android lets Tawam read
  /// it now, while its window has focus). Android shows how it went.
  /// The iPhone returns what to tell the user.
  static Future<String?> sendClipboard() => _call<String>('sendClipboard');

  /// Opens the file picker and sends what's picked to one desktop.
  static Future<String?> pickAndSendFiles(String desktopId) =>
      _call<String>('pickAndSendFiles', {'desktop': desktopId});

  /// Sends a link (or text that holds one) to one desktop. iPhone only;
  /// Android shares from the share sheet.
  static Future<int?> sendLink(String desktopId, String text) =>
      _call<int>('sendLink', {'desktop': desktopId, 'text': text});

  /// The desktop files or a link last went to; the platform keeps it, as its
  /// share sheet uses it too.
  static Future<String?> lastDesktop() => _call<String>('lastDesktop');

  /// Cancels a transfer by id.
  static Future<void> cancelTransfer(String id) =>
      _call<void>('cancelTransfer', id);

  /// Files received into Documents/Tawam, for share/open.
  static Future<List<Map<Object?, Object?>>?> receivedFiles() =>
      _call<List<Object?>>('receivedFiles')
          .then((list) => list?.whereType<Map<Object?, Object?>>().toList());

  /// Share or open a received file.
  static Future<void> shareFile(String path) => _call<void>('shareFile', path);

  /// Transfer progress from the iPhone platform (`app.tawam/transfers`).
  static Stream<Map<Object?, Object?>> watchTransfers() {
    const events = EventChannel('app.tawam/transfers');
    return events.receiveBroadcastStream().map(
      (event) => Map<Object?, Object?>.from(event as Map),
    );
  }
}
