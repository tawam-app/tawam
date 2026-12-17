import 'package:flutter/material.dart';
import 'package:tawam/src/desktop_setup.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/ui.dart';

/// What makes Tawam work everywhere on this desktop, each item done or one
/// click away: start at login, phone numbers from links, "Send with Tawam" in
/// the file manager, and what this desktop can't do. In the first run, and
/// in Settings.
class DesktopSetupCard extends StatefulWidget {
  const DesktopSetupCard({super.key, this.titled = true});

  /// Its own title; off where the page already says what it is.
  final bool titled;

  @override
  State<DesktopSetupCard> createState() => _DesktopSetupCardState();
}

class _DesktopSetupCardState extends State<DesktopSetupCard> {
  DesktopSetup get _setup => DesktopSetup.instance;

  bool? _autostart;
  String? _tel;
  var _fileManagers = const <String>[];
  bool? _fileMenus;
  var _notificationsMissing = false;
  var _clipboardMissing = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final (autostart, tel) = await (
      _setup.autostart(),
      _setup.telHandler(),
    ).wait;
    final fileManagers = _setup.fileManagers();
    var notificationsMissing = false;
    var clipboardMissing = false;
    bool? fileMenus;
    try {
      fileMenus = await desktopFileMenus();
      notificationsMissing = !(await desktopNotificationSettings()).available;
      clipboardMissing = !(await desktopClipboardSettings()).available;
    } catch (_) {
      // tawamd not answering: the main screen already says so.
    }
    if (!mounted) return;
    setState(() {
      _autostart = autostart;
      _tel = tel;
      _fileManagers = fileManagers;
      _fileMenus = fileMenus;
      _notificationsMissing = notificationsMissing;
      _clipboardMissing = clipboardMissing;
    });
  }

  Future<void> _setAutostart(bool on) async {
    final messenger = ScaffoldMessenger.of(context);
    setState(() => _autostart = on);
    try {
      await _setup.setAutostart(on);
    } on AutostartRefused {
      messenger.showSnackBar(
        const SnackBar(
          content: Text(
            'Not allowed. Let Tawam run in the background in your system '
            'settings, then try again',
          ),
        ),
      );
    } catch (_) {
      messenger.showSnackBar(
        const SnackBar(content: Text('Couldn’t change the login items')),
      );
    }
    final now = await _setup.autostart();
    if (mounted) setState(() => _autostart = now);
  }

  Future<void> _setTel(bool on) async {
    final messenger = ScaffoldMessenger.of(context);
    final ok = on ? await _setup.makeTelHandler() : await _setup.giveBackTel();
    final now = await _setup.telHandler();
    if (!mounted) return;
    setState(() => _tel = now);
    if (!ok) {
      messenger.showSnackBar(
        const SnackBar(content: Text('Couldn’t change it; xdg-mime failed')),
      );
    } else if (!on && now == DesktopSetup.windowEntry) {
      messenger.showSnackBar(
        const SnackBar(content: Text('No other app here opens phone numbers')),
      );
    }
  }

  Future<void> _setFileMenus(bool on) async {
    final messenger = ScaffoldMessenger.of(context);
    final old = _fileMenus;
    setState(() => _fileMenus = on);
    try {
      await setDesktopFileMenus(enabled: on);
    } catch (_) {
      if (mounted) setState(() => _fileMenus = old);
      messenger.showSnackBar(
        const SnackBar(content: Text('Couldn’t change it')),
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final tel = _tel;
    final telIsTawam = tel == DesktopSetup.windowEntry;
    return Card(
      key: const Key('desktop-setup'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (widget.titled)
            const CardTitle(
              Icons.checklist_rounded,
              'Make Tawam work everywhere',
            ),
          if (_autostart != null)
            SwitchListTile(
              key: const Key('setup-autostart'),
              secondary: const Icon(Icons.power_settings_new_rounded),
              title: const Text('Start Tawam when you log in'),
              subtitle: const Text(
                'Your phone connects without opening this window',
              ),
              value: _autostart!,
              onChanged: _setAutostart,
            ),
          if (tel != null)
            SwitchListTile(
              key: const Key('setup-tel'),
              secondary: const Icon(Icons.call_rounded),
              title: const Text('Call numbers you click'),
              subtitle: Text(
                telIsTawam || tel.isEmpty
                    ? 'Phone numbers in your browser and apps ring on your '
                          'phone'
                    : '${handlerName(tel)} opens them now. Turn on to ring '
                          'on your phone instead',
              ),
              value: telIsTawam,
              onChanged: _setTel,
            )
          else if (_setup.flatpak)
            const ListTile(
              key: Key('setup-tel-tip'),
              leading: Icon(Icons.call_rounded),
              title: Text('Call numbers you click'),
              subtitle: Text(
                'Choose Tawam for phone numbers in your system’s default '
                'apps settings',
              ),
            ),
          if (_fileManagers.isNotEmpty && _fileMenus != null)
            SwitchListTile(
              key: const Key('setup-files'),
              secondary: const Icon(Icons.folder_rounded),
              title: const Text('Send from your file manager'),
              subtitle: Text(switch (_fileManagers) {
                ['Files'] => 'In Files: right-click, Scripts, Tawam',
                ['Explorer'] => 'In Explorer: right-click, Send to, Tawam',
                final names =>
                  'In ${names.join(' or ')}: right-click, Send with Tawam',
              }),
              value: _fileMenus!,
              onChanged: _setFileMenus,
            )
          else
            const ListTile(
              key: Key('setup-files-tip'),
              leading: Icon(Icons.folder_rounded),
              title: Text('Send files'),
              subtitle: Text('Drop them on this window'),
            ),
          if (_notificationsMissing)
            ListTile(
              key: const Key('setup-notifications'),
              leading: Icon(Icons.warning_rounded, color: scheme.error),
              title: const Text('No notification service'),
              subtitle: const Text(
                'This desktop shows no notifications, so your phone’s can’t '
                'show here either',
              ),
            ),
          if (_clipboardMissing)
            ListTile(
              key: const Key('setup-clipboard'),
              leading: Icon(Icons.warning_rounded, color: scheme.error),
              title: const Text('No clipboard sync in this session'),
              subtitle: const Text(
                'This desktop doesn’t let apps reach the clipboard, so copies '
                'don’t sync here',
              ),
            ),
        ],
      ),
    );
  }
}
