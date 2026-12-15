import 'dart:io';

/// The desktop said no to starting Tawam at login (Flatpak's Background
/// portal: the user refused, or turned it off in the background apps
/// settings).
class AutostartRefused implements Exception {
  const AutostartRefused();
}

/// Runs a program and waits for it, as [Process.run] does.
typedef RunProgram = Future<ProcessResult> Function(
  String exe,
  List<String> args,
);

/// The desktop's own setup, apart from tawamd: starting it at login, Tawam as
/// the `tel:` handler, and whether a file manager has "Send with Tawam".
/// Changes are made only when the user asks (docs/onboarding.md, O4).
///
/// On Windows: the `Run` registry key starts tawamd at login, Explorer's Send
/// to has the phones, and the `tel:` handler is Windows' to choose (Settings,
/// Default apps), so it isn't offered.
///
/// In Flatpak: `tawamd autostart` asks the Background portal, and the `tel:`
/// handler is the desktop's to choose (the launcher says it opens them), since
/// `xdg-mime` would only change the sandbox's own list.
class DesktopSetup {
  DesktopSetup({
    Map<String, String>? env,
    RunProgram? run,
    bool? flatpak,
    bool? windows,
  }) : _env = env ?? Platform.environment,
       _run = run ?? Process.run,
       _windows = windows ?? Platform.isWindows,
       _flatpak =
           flatpak ??
           (!(windows ?? Platform.isWindows) &&
               File('/.flatpak-info').existsSync());

  /// The one the window uses; tests put a fake in its place.
  static DesktopSetup instance = DesktopSetup();

  final Map<String, String> _env;
  final RunProgram _run;
  final bool _flatpak;
  final bool _windows;

  /// Whether this runs inside Flatpak.
  bool get flatpak => _flatpak;

  /// `tawamd autostart`'s exit status when the desktop says no.
  static const _refused = 3;

  /// Where Windows starts programs at login, for this user.
  static const _runKey = r'HKCU\Software\Microsoft\Windows\CurrentVersion\Run';

  static const _daemonEntry = 'app.tawam.Desktop.Daemon.desktop';
  static const windowEntry = 'app.tawam.Desktop.desktop';
  static const _tel = 'x-scheme-handler/tel';

  String get _configHome => _windows
      ? _env['APPDATA'] ?? ''
      : _env['XDG_CONFIG_HOME'] ?? '${_env['HOME']}/.config';

  List<String> get _configDirs {
    final dirs = _env['XDG_CONFIG_DIRS'] ?? '';
    return dirs.isEmpty ? const ['/etc/xdg'] : dirs.split(':');
  }

  File get _userEntry => File('$_configHome/autostart/$_daemonEntry');

  /// Whether tawamd starts at login: the user's autostart entry (or the
  /// system's, unless the user's hides it), or its systemd user unit; in
  /// Flatpak, what `tawamd autostart` says. Null where Tawam can't tell.
  Future<bool?> autostart() async {
    if (_flatpak) {
      try {
        final r = await _run(_daemonPath(), ['autostart']);
        if (r.exitCode != 0) return null;
        return (r.stdout as String).trim() == 'on';
      } catch (_) {
        return null;
      }
    }
    if (_windows) {
      try {
        final r = await _run('reg', ['query', _runKey, '/v', 'Tawam']);
        return r.exitCode == 0;
      } catch (_) {
        return null;
      }
    }
    final user = _userEntry;
    final xdg = user.existsSync()
        ? !_hidden(user.readAsStringSync())
        : _configDirs.any(
            (d) => File('$d/autostart/$_daemonEntry').existsSync(),
          );
    return xdg || await _systemdEnabled();
  }

  /// Starts tawamd at login, or stops doing so, through the user's own
  /// autostart entry, which wins over the system's; in Flatpak, through the
  /// Background portal. Throws [AutostartRefused] when the desktop says no.
  Future<void> setAutostart(bool on) async {
    if (_flatpak) {
      final r = await _run(_daemonPath(), [
        'autostart',
        if (on) 'on' else 'off',
      ]);
      if (r.exitCode == _refused) throw const AutostartRefused();
      if (r.exitCode != 0) {
        throw ProcessException(_daemonPath(), ['autostart'], '${r.stderr}');
      }
      return;
    }
    if (_windows) {
      await _run(
        'reg',
        on
            ? [
                'add',
                _runKey,
                '/v',
                'Tawam',
                '/t',
                'REG_SZ',
                '/d',
                '"${_daemonPath()}"',
                '/f',
              ]
            : ['delete', _runKey, '/v', 'Tawam', '/f'],
      );
      return;
    }
    final user = _userEntry;
    user.parent.createSync(recursive: true);
    user.writeAsStringSync(
      on
          ? '[Desktop Entry]\n'
                'Type=Application\n'
                'Name=Tawam daemon\n'
                'Comment=Keeps your phone connected\n'
                'Exec=${_daemonPath()}\n'
                'Icon=app.tawam.Desktop\n'
                'NoDisplay=true\n'
                'Terminal=false\n'
                'X-GNOME-Autostart-Phase=Applications\n'
          : '[Desktop Entry]\n'
                'Type=Application\n'
                'Name=Tawam daemon\n'
                'Exec=tawamd\n'
                'Hidden=true\n',
    );
    if (!on && await _systemdEnabled()) {
      await _run('systemctl', ['--user', 'disable', 'tawamd.service']);
    }
  }

  static bool _hidden(String entry) => entry
      .split('\n')
      .any((l) => l.trim().replaceAll(' ', '').toLowerCase() == 'hidden=true');

  Future<bool> _systemdEnabled() async {
    try {
      final r = await _run('systemctl', [
        '--user',
        'is-enabled',
        'tawamd.service',
      ]);
      return (r.stdout as String).trim() == 'enabled';
    } catch (_) {
      return false;
    }
  }

  /// tawamd beside this window's program, else on `PATH`, else by name.
  String _daemonPath() {
    final name = _windows ? 'tawamd.exe' : 'tawamd';
    try {
      final beside = File(
        '${File(Platform.resolvedExecutable).parent.path}${Platform.pathSeparator}$name',
      );
      if (beside.existsSync()) return beside.path;
    } catch (_) {}
    return _onPath(name) ?? name;
  }

  String? _onPath(String name) {
    for (final dir in (_env['PATH'] ?? '').split(_windows ? ';' : ':')) {
      if (dir.isEmpty) continue;
      final f = File('$dir/$name');
      if (f.existsSync()) return f.path;
    }
    return null;
  }

  /// The launcher that opens `tel:` links ("app.tawam.Desktop.desktop"),
  /// "" when none does; null when `xdg-mime` can't say.
  Future<String?> telHandler() async {
    if (_windows || _flatpak) return null;
    try {
      final r = await _run('xdg-mime', ['query', 'default', _tel]);
      if (r.exitCode != 0) return null;
      return (r.stdout as String).trim();
    } catch (_) {
      return null;
    }
  }

  /// What opened `tel:` links before Tawam did, to give them back to.
  File get _telBefore => File('$_configHome/tawam/tel-before');

  /// Makes Tawam open `tel:` links, so a number clicked anywhere goes to the
  /// phone, and remembers which app did before. True if `xdg-mime` did it.
  Future<bool> makeTelHandler() async {
    final before = await telHandler();
    try {
      if (before != null && before.isNotEmpty && before != windowEntry) {
        _telBefore.parent.createSync(recursive: true);
        _telBefore.writeAsStringSync(before);
      }
      final r = await _run('xdg-mime', ['default', windowEntry, _tel]);
      return r.exitCode == 0;
    } catch (_) {
      return false;
    }
  }

  /// Gives `tel:` links back: to the app that had them before Tawam, else
  /// to whatever the system picks (Tawam's line leaves the user's
  /// `mimeapps.list`). True if done.
  Future<bool> giveBackTel() async {
    try {
      final before = _telBefore.existsSync()
          ? _telBefore.readAsStringSync().trim()
          : '';
      if (before.isNotEmpty) {
        final r = await _run('xdg-mime', ['default', before, _tel]);
        return r.exitCode == 0;
      }
      final list = File('$_configHome/mimeapps.list');
      if (!list.existsSync()) return true;
      final mine = '$_tel=$windowEntry';
      final lines = list.readAsLinesSync();
      final kept = [
        for (final l in lines)
          if (l.replaceAll(' ', '') != mine &&
              l.replaceAll(' ', '') != '$mine;')
            l,
      ];
      if (kept.length != lines.length) {
        list.writeAsStringSync('${kept.join('\n')}\n');
      }
      return true;
    } catch (_) {
      return false;
    }
  }

  /// The file managers tawamd adds "Send with Tawam" to, found on `PATH`.
  List<String> fileManagers() => _windows
      ? const ['Explorer']
      : [
          if (_onPath('dolphin') != null) 'Dolphin',
          if (_onPath('nautilus') != null) 'Files',
        ];

  File get _doneFile => File('$_configHome/tawam/onboarded');

  /// Whether this desktop's first run is done (or put off).
  bool get onboarded {
    try {
      return _doneFile.existsSync();
    } catch (_) {
      return false;
    }
  }

  void finishOnboarding() {
    try {
      _doneFile.parent.createSync(recursive: true);
      _doneFile.writeAsStringSync('');
    } catch (_) {
      // Shown again next time, which is harmless.
    }
  }
}

/// A `tel:` handler's name as people know it, from its launcher's file name.
String handlerName(String desktopFile) {
  final id = desktopFile.replaceAll(RegExp(r'\.desktop$'), '');
  if (id.contains('kdeconnect')) return 'KDE Connect';
  final last = id.split('.').last;
  return last.isEmpty ? id : last[0].toUpperCase() + last.substring(1);
}
