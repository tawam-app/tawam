import 'dart:io';

import 'package:flutter/material.dart';
import 'package:tawam/src/system.dart';

/// Light, dark, or as the system is: the user's pick, kept in a small file
/// of the app's own (Linux: ~/.config/tawam/appearance; Windows: in
/// %APPDATA%; Mac: ~/Library/Application Support/Tawam; Android: the app's
/// files folder). Every window reads it at start.
class Appearance extends ValueNotifier<ThemeMode> {
  Appearance._() : super(ThemeMode.system);

  static final instance = Appearance._();

  File? _file;

  /// Reads the saved pick; the system's look if there's none or it can't.
  Future<void> load() async {
    try {
      final file = await _where();
      _file = file;
      if (file == null || !file.existsSync()) return;
      final name = file.readAsStringSync().trim();
      value = ThemeMode.values.firstWhere(
        (m) => m.name == name,
        orElse: () => ThemeMode.system,
      );
    } catch (_) {
      // Unreadable: keep the system's look.
    }
  }

  /// Switches to [mode] and remembers it.
  void pick(ThemeMode mode) {
    value = mode;
    final file = _file;
    if (file == null) return;
    try {
      file.parent.createSync(recursive: true);
      file.writeAsStringSync(mode.name);
    } catch (_) {
      // Not saved; it still applies until the app closes.
    }
  }

  static Future<File?> _where() async {
    if (Platform.isAndroid || Platform.isIOS) {
      final dir = await AndroidSystem.filesDir();
      return dir == null ? null : File('$dir/appearance');
    }
    final env = Platform.environment;
    if (Platform.isMacOS) {
      // Test runs of the window pass TAWAM_STATE so nothing is written under
      // the real Application Support folder.
      final state = env['TAWAM_STATE'];
      if (state != null && state.isNotEmpty) {
        return File('$state/appearance');
      }
      final home = env['HOME'] ?? '';
      return File('$home/Library/Application Support/Tawam/appearance');
    }
    final config = Platform.isWindows
        ? env['APPDATA']
        : env['XDG_CONFIG_HOME'] ?? '${env['HOME']}/.config';
    return File('$config/tawam/appearance');
  }
}

/// The title bar's button for [Appearance]: its icon shows the pick, its
/// menu offers the three.
class AppearanceButton extends StatelessWidget {
  const AppearanceButton({super.key});

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder(
      valueListenable: Appearance.instance,
      builder: (context, mode, _) => PopupMenuButton<ThemeMode>(
        key: const Key('appearance'),
        tooltip: 'Appearance',
        icon: Icon(switch (mode) {
          ThemeMode.system => Icons.brightness_auto_rounded,
          ThemeMode.light => Icons.light_mode_rounded,
          ThemeMode.dark => Icons.dark_mode_rounded,
        }),
        onSelected: Appearance.instance.pick,
        itemBuilder: (_) => [
          for (final (m, label, icon) in const [
            (ThemeMode.system, 'Match system', Icons.brightness_auto_rounded),
            (ThemeMode.light, 'Light', Icons.light_mode_rounded),
            (ThemeMode.dark, 'Dark', Icons.dark_mode_rounded),
          ])
            CheckedPopupMenuItem(
              key: Key('appearance-${m.name}'),
              value: m,
              checked: m == mode,
              child: Row(
                children: [
                  Icon(icon, size: 20),
                  const SizedBox(width: 12),
                  Text(label),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
