import 'dart:io';

import 'package:tawam/src/system.dart';

/// A phone maker's own background limit, past Android's battery setting
/// (PhoneMaker.kt): whether this phone has one, what to turn on there, and
/// whether the user said it's done. No app can read that setting, so "done"
/// is the user's word, kept in a small file of the app's own.
abstract final class MakerSettings {
  /// Whether to show the step: the phone has such a setting and the user
  /// hasn't said it's done. False off Android.
  static Future<bool> needed() async {
    if (!(await AndroidSystem.hasMakerSettings() ?? false)) return false;
    final done = await _doneFile();
    return done == null || !done.existsSync();
  }

  /// Whether the phone has the setting at all (for Settings, which always
  /// offers it).
  static Future<bool> available() async =>
      await AndroidSystem.hasMakerSettings() ?? false;

  static Future<void> markDone() async {
    try {
      final file = await _doneFile();
      file?.parent.createSync(recursive: true);
      file?.writeAsStringSync('');
    } catch (_) {
      // Asked again next time, which is harmless.
    }
  }

  static Future<File?> _doneFile() async {
    final dir = await AndroidSystem.filesDir();
    return dir == null ? null : File('$dir/maker-settings-done');
  }

  /// What to do in the maker's screen, for `maker` (lower case).
  static String steps(String? maker) => switch (maker) {
    'huawei' || 'honor' =>
      'In App launch, find Tawam, turn off “Manage automatically”, then turn '
          'on Auto-launch, Secondary launch and Run in background.',
    'xiaomi' || 'redmi' || 'poco' => 'Turn on Autostart for Tawam.',
    'samsung' =>
      'Open Background usage limits and add Tawam to “Never sleeping apps”.',
    'oppo' ||
    'realme' ||
    'oneplus' => 'Let Tawam auto-launch and run in the background.',
    'vivo' || 'iqoo' => 'Allow Tawam to start and run in the background.',
    _ => 'Let Tawam start on its own and run in the background.',
  };
}
