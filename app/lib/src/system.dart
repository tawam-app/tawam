import 'package:flutter/services.dart';

/// Android-only helpers (MainActivity.kt, channel `app.tawam/system`). On
/// other platforms they do nothing and return null.
abstract final class AndroidSystem {
  static const _channel = MethodChannel('app.tawam/system');

  static Future<T?> _call<T>(String method, [Object? args]) async {
    try {
      return await _channel.invokeMethod<T>(method, args);
    } on MissingPluginException {
      return null; // Not Android (or a widget test).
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

  /// Opens Tawam's App info page (for "Allow restricted settings").
  static Future<void> openAppInfo() => _call<void>('openAppInfo');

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

  /// Sends what's on the clipboard to the desktop (Android lets Tawam read
  /// it now, while its window has focus). Android shows how it went.
  static Future<void> sendClipboard() => _call<void>('sendClipboard');

  /// Opens Android's file picker and sends what's picked to the desktop.
  static Future<void> pickAndSendFiles() => _call<void>('pickAndSendFiles');
}
