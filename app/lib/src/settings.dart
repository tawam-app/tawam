import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/explain.dart';
import 'package:tawam/src/clipboard_card.dart';
import 'package:tawam/src/controls_card.dart';
import 'package:tawam/src/diagnostics.dart';
import 'package:tawam/src/files_card.dart';
import 'package:tawam/src/links_card.dart';
import 'package:tawam/src/media_card.dart';
import 'package:tawam/src/maker_settings.dart';
import 'package:tawam/src/mirror_card.dart';
import 'package:tawam/src/notifications_card.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/info.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/setup_card.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// Share at most this much of the log: Android caps what a share intent can carry.
const _maxSharedLogChars = 100000;

/// The phone's settings: the paired desktop, each feature's switches, running
/// in the background, and about.
class PhoneSettingsPage extends StatelessWidget {
  const PhoneSettingsPage({super.key});

  @override
  Widget build(BuildContext context) {
    return _SettingsScaffold(
      child: StreamBuilder<PhoneState>(
        stream: watchPhoneState(),
        initialData: phoneState(),
        builder: (context, snapshot) {
          final state = snapshot.requireData;
          final desktop = state.desktop;
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const SectionHeader('Paired desktop'),
              Card(
                child: desktop == null
                    ? const ListTile(
                        leading: Icon(Icons.computer_rounded),
                        title: Text('Not paired yet'),
                        subtitle: Text('Pair from the main screen'),
                      )
                    : Column(
                        children: [
                          ListTile(
                            key: const Key('settings-desktop'),
                            leading: const Icon(Icons.computer_rounded),
                            title: Text(desktop.name),
                            subtitle: Text(desktop.shortId),
                            trailing: TextButton(
                              key: const Key('unpair'),
                              onPressed: () => _confirmUnpair(context, desktop),
                              child: const Text('Unpair'),
                            ),
                          ),
                          ListTile(
                            key: const Key('settings-diagnostics'),
                            leading: const Icon(Icons.network_check_rounded),
                            title: const Text('Connection check'),
                            subtitle: const Text(
                              'Why isn’t it connecting? Find out what’s wrong',
                            ),
                            onTap: () => openDiagnostics(context, desktop.name),
                          ),
                        ],
                      ),
              ),
              if (desktop != null) ...[
                const SectionHeader('Features'),
                const PhoneNotificationsCard(),
                ClipboardCard(
                  load: clipboardSettings,
                  save: (s) => setClipboardSettings(settings: s),
                  here: 'phone',
                  there: 'desktop',
                  hint:
                      'Android lets Tawam read the clipboard only while it’s '
                      'open. To send a copy anytime, share it to “Send to '
                      'desktop”, or use the “Send clipboard” quick-settings '
                      'tile or notification button.',
                ),
                const PhoneFilesCard(),
                const PhoneLinksCard(),
                const PhoneMediaCard(),
                const PhoneMirrorCard(),
                const PhoneControlsCard(),
                const SectionHeader('Background'),
                const _BatteryTile(),
              ],
              const SectionHeader('About'),
              Card(
                child: Column(
                  children: [
                    ListTile(
                      title: const Text('This phone'),
                      subtitle: Text(state.deviceId),
                    ),
                    ListTile(
                      key: const Key('share-log'),
                      title: const Text('Share connection log'),
                      subtitle: const Text(
                        'For a bug report. It has no message contents.',
                      ),
                      onTap: shareConnectionLog,
                    ),
                    const _AboutTiles(),
                  ],
                ),
              ),
            ],
          );
        },
      ),
    );
  }

  Future<void> _confirmUnpair(BuildContext context, DesktopInfo desktop) async {
    if (await confirmUnpair(context, desktop.name)) await unpair();
  }
}

/// The desktop's settings: each feature's switches, and about. Phones are
/// paired and unpaired from the main window.
class DesktopSettingsPage extends StatelessWidget {
  const DesktopSettingsPage({super.key, required this.state});

  final DesktopState state;

  @override
  Widget build(BuildContext context) {
    return _SettingsScaffold(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const SectionHeader('Features'),
          const DesktopNotificationsCard(),
          ClipboardCard(
            load: desktopClipboardSettings,
            save: (s) => setDesktopClipboardSettings(settings: s),
            here: 'desktop',
            there: 'phone',
          ),
          const DesktopFilesCard(),
          const DesktopLinksCard(),
          const DesktopMediaCard(),
          const DesktopPowerCard(),
          const SectionHeader('This desktop'),
          const DesktopSetupCard(),
          const SectionHeader('About'),
          Card(
            child: Column(
              children: [
                ListTile(
                  title: const Text('This desktop'),
                  subtitle: Text('${state.name} · ${state.shortId}'),
                ),
                ListTile(
                  key: const Key('copy-log'),
                  title: const Text('Copy connection log'),
                  subtitle: const Text(
                    'For a bug report. It has no message contents.',
                  ),
                  onTap: () => _copyLog(context),
                ),
                const _AboutTiles(),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _copyLog(BuildContext context) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      final log = await desktopLog();
      await Clipboard.setData(ClipboardData(text: log));
      messenger.showSnackBar(
        const SnackBar(content: Text('Connection log copied')),
      );
    } on AnyhowException catch (e) {
      messenger.showSnackBar(SnackBar(content: Text(e.message)));
    }
  }
}

/// Opens the share sheet with the phone's connection log, for a bug report.
Future<void> shareConnectionLog() async {
  var log = await exportLog();
  if (log.length > _maxSharedLogChars) {
    log = log.substring(log.length - _maxSharedLogChars);
  }
  await AndroidSystem.shareText(log, subject: 'Tawam connection log');
}

/// Asks before unpairing; true to go ahead.
Future<bool> confirmUnpair(BuildContext context, String name) async {
  final yes = await showDialog<bool>(
    context: context,
    builder: (context) => AlertDialog(
      title: Text('Unpair $name?'),
      content: const Text(
        'Both devices forget each other. To connect again, pair again.',
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context, false),
          child: const Text('Cancel'),
        ),
        FilledButton(
          onPressed: () => Navigator.pop(context, true),
          child: const Text('Unpair'),
        ),
      ],
    ),
  );
  return yes == true;
}

class _SettingsScaffold extends StatelessWidget {
  const _SettingsScaffold({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Settings')),
      body: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 0, 16, 24),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 560),
            child: child,
          ),
        ),
      ),
    );
  }
}

/// Versions and licenses.
class _AboutTiles extends StatelessWidget {
  const _AboutTiles();

  @override
  Widget build(BuildContext context) {
    final version = 'Core ${coreVersion()} · protocol v${protocolVersion()}';
    return Column(
      children: [
        ListTile(title: const Text('Version'), subtitle: Text(version)),
        ListTile(
          key: const Key('licenses'),
          title: const Text('Licenses'),
          subtitle: const Text('Tawam is open source, under GPL-3.0'),
          onTap: () => showLicensePage(
            context: context,
            applicationName: 'Tawam',
            applicationVersion: version,
            // The GPL's "appropriate legal notices" for an interactive program.
            applicationLegalese:
                'Free software under the GNU GPL v3 or later, with no '
                'warranty. Source: github.com/tawam-app/tawam',
          ),
        ),
      ],
    );
  }
}

/// Whether Android lets Tawam run unrestricted, with a way to allow it.
class _BatteryTile extends StatefulWidget {
  const _BatteryTile();

  @override
  State<_BatteryTile> createState() => _BatteryTileState();
}

class _BatteryTileState extends State<_BatteryTile> {
  bool? _unrestricted;
  var _maker = false;
  String? _makerName;
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    _check();
    _lifecycle = AppLifecycleListener(onResume: _check);
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    super.dispose();
  }

  Future<void> _check() async {
    final unrestricted = await AndroidSystem.isBatteryUnrestricted();
    final maker = await MakerSettings.available();
    final name = maker ? await AndroidSystem.manufacturer() : null;
    if (!mounted) return;
    setState(() {
      _unrestricted = unrestricted;
      _maker = maker;
      _makerName = name;
    });
  }

  @override
  Widget build(BuildContext context) {
    final unrestricted = _unrestricted;
    return Card(
      child: Column(
        children: [
          ListTile(
            key: const Key('settings-battery'),
            leading: const Icon(Icons.battery_saver_rounded),
            title: const Text('Run in the background'),
            subtitle: Text(switch (unrestricted) {
              true => 'Allowed: Android won’t pause Tawam to save battery',
              false => 'Android may pause Tawam to save battery',
              null => 'Not on this device',
            }),
            trailing: unrestricted == false
                ? TextButton(
                    onPressed: () async {
                      await askToRunInBackground(context);
                      await _check();
                    },
                    child: const Text('Allow'),
                  )
                : null,
          ),
          if (_maker)
            ListTile(
              key: const Key('settings-maker'),
              leading: const Icon(Icons.phonelink_setup_rounded),
              title: const Text('This phone’s own battery saver'),
              subtitle: Text(MakerSettings.steps(_makerName)),
              trailing: const TextButton(
                onPressed: AndroidSystem.openMakerSettings,
                child: Text('Open'),
              ),
            ),
        ],
      ),
    );
  }
}
