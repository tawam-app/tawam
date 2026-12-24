import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/explain.dart';
import 'package:tawam/src/clipboard_card.dart';
import 'package:tawam/src/controls_card.dart';
import 'package:tawam/src/desktop_features.dart';
import 'package:tawam/src/desktop_guard.dart';
import 'package:tawam/src/desktop_page.dart';
import 'package:tawam/src/files_card.dart';
import 'package:tawam/src/links_card.dart';
import 'package:tawam/src/media_card.dart';
import 'package:tawam/src/maker_settings.dart';
import 'package:tawam/src/notifications_card.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/info.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/setup_card.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// Share at most this much of the log: Android caps what a share intent can carry.
const _maxSharedLogChars = 100000;

/// The phone's settings, laid out like Android's own: a short list of
/// groups, each opening a page with its switches. Features show once a
/// desktop is paired.
class PhoneSettingsPage extends StatelessWidget {
  const PhoneSettingsPage({super.key});

  @override
  Widget build(BuildContext context) {
    return _SettingsScaffold(
      title: 'Settings',
      child: PhoneStateBuilder(
        builder: (context, state) {
          final desktops = state.desktops;
          // With one paired, its switches are here; with several, on each
          // desktop's page.
          final only = desktops.length == 1 ? desktops.single.info : null;
          final several = desktops.length > 1;
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const SizedBox(height: Space.s),
              if (several) const SectionHeader('Desktops'),
              SettingsGroup(
                children: [
                  if (desktops.isEmpty)
                    const SettingsEntry(
                      key: Key('settings-desktop'),
                      icon: Icons.computer_rounded,
                      title: 'Not paired yet',
                      summary: 'Pair from the main screen',
                    ),
                  if (only != null)
                    SettingsEntry(
                      key: const Key('settings-desktop'),
                      icon: Icons.computer_rounded,
                      title: only.name,
                      summary: 'Paired desktop · check, unpair',
                      onTap: () => openDesktop(context, only, features: false),
                    ),
                  if (several)
                    for (final d in desktops)
                      SettingsEntry(
                        key: Key('settings-desktop-${d.info.id}'),
                        icon: Icons.computer_rounded,
                        title: d.info.name,
                        summary: 'Switches, check, unpair',
                        onTap: () => openDesktop(context, d.info),
                      ),
                ],
              ),
              if (desktops.isNotEmpty && phoneFeaturesReady) ...[
                if (only != null) ...[
                  const SectionHeader('Features'),
                  SettingsGroup(
                    children: desktopFeatureEntries(only, appRules: true),
                  ),
                ] else if (phoneHas(PhoneFeature.notifications)) ...[
                  const SectionHeader('For every desktop'),
                  SettingsGroup(
                    children: [
                      SettingsEntry(
                        key: const Key('settings-notifications'),
                        icon: Icons.notifications_rounded,
                        title: 'Notifications',
                        summary: 'Which apps, hiding codes',
                        page: () => const PhoneNotificationsCard(),
                      ),
                    ],
                  ),
                ],
                if (!phoneOnIos) ...[
                  const SectionHeader('System'),
                  SettingsGroup(
                    children: [
                      SettingsEntry(
                        key: const Key('settings-background'),
                        icon: Icons.battery_saver_rounded,
                        title: 'Battery',
                        summary: 'Running in the background',
                        page: () => const _BatteryTile(),
                      ),
                    ],
                  ),
                ],
              ],
              const SizedBox(height: Space.l),
              SettingsGroup(
                children: [
                  SettingsEntry(
                    key: const Key('settings-about'),
                    icon: Icons.info_outline_rounded,
                    title: 'About',
                    summary: 'Version, licenses, connection log',
                    page: () => Card(
                      child: Column(
                        children: [
                          ListTile(
                            title: const Text('This phone'),
                            subtitle: Text(state.deviceId),
                          ),
                          const ListTile(
                            key: Key('share-log'),
                            title: Text('Share connection log'),
                            subtitle: Text(
                              'For a bug report. It has no message contents.',
                            ),
                            onTap: shareConnectionLog,
                          ),
                          const _AboutTiles(),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ],
          );
        },
      ),
    );
  }
}

/// The desktop's settings, laid out like the phone's: a short list of
/// groups, each opening a page with its switches. Phones are paired and
/// unpaired from the main window.
class DesktopSettingsPage extends StatelessWidget {
  const DesktopSettingsPage({super.key, required this.state});

  final DesktopState state;

  @override
  Widget build(BuildContext context) {
    return _SettingsScaffold(
      title: 'Settings',
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const SectionHeader('Features'),
          SettingsGroup(
            children: [
              SettingsEntry(
                key: const Key('settings-notifications'),
                icon: Icons.notifications_rounded,
                title: 'Notifications',
                summary: 'Your phone’s notifications, Do Not Disturb, battery',
                page: () => const DesktopNotificationsCard(),
              ),
              SettingsEntry(
                key: const Key('settings-clipboard'),
                icon: Icons.content_paste_rounded,
                title: 'Clipboard',
                summary: 'Copy here, paste on your phone',
                page: () => ClipboardCard(
                  load: desktopClipboardSettings,
                  save: (s) => setDesktopClipboardSettings(settings: s),
                  changes: watchDesktopState(),
                  here: 'desktop',
                  there: 'phone',
                ),
              ),
              SettingsEntry(
                key: const Key('settings-files'),
                icon: Icons.folder_rounded,
                title: 'Files',
                summary: 'Receiving files, and where they go',
                page: () => const DesktopFilesCard(),
              ),
              SettingsEntry(
                key: const Key('settings-links'),
                icon: Icons.link_rounded,
                title: 'Links',
                summary: 'Links your phone sends',
                page: () => const DesktopLinksCard(),
              ),
              SettingsEntry(
                key: const Key('settings-media'),
                icon: Icons.music_note_rounded,
                title: 'Music and calls',
                summary: 'What’s playing, pausing for calls',
                page: () => const DesktopMediaCard(),
              ),
              SettingsEntry(
                key: const Key('settings-power'),
                icon: Icons.power_settings_new_rounded,
                title: 'Power',
                summary: 'Locking and waking this desktop from a phone',
                page: () => const DesktopPowerCard(),
              ),
            ],
          ),
          const SectionHeader('System'),
          SettingsGroup(
            children: [
              SettingsEntry(
                key: const Key('settings-setup'),
                icon: Icons.checklist_rounded,
                title: 'Make Tawam work everywhere',
                summary: 'Start at login, clicked numbers, file manager',
                page: () => const DesktopSetupCard(),
              ),
            ],
          ),
          const SizedBox(height: Space.l),
          SettingsGroup(
            children: [
              SettingsEntry(
                key: const Key('settings-about'),
                icon: Icons.info_outline_rounded,
                title: 'About',
                summary: 'Version, licenses, connection log',
                page: () => Card(
                  child: Column(
                    children: [
                      ListTile(
                        title: const Text('This desktop'),
                        subtitle: Text('${state.name} · ${state.shortId}'),
                      ),
                      Builder(
                        builder: (context) => ListTile(
                          key: const Key('copy-log'),
                          title: const Text('Copy connection log'),
                          subtitle: const Text(
                            'For a bug report. It has no message contents.',
                          ),
                          onTap: () => _copyLog(context),
                        ),
                      ),
                      const _AboutTiles(),
                    ],
                  ),
                ),
              ),
            ],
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

/// Rows of a settings list, in one rounded block, as Android groups them.
class SettingsGroup extends StatelessWidget {
  const SettingsGroup({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    return Card(
      margin: EdgeInsets.zero,
      clipBehavior: Clip.antiAlias,
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: Space.xs),
        child: Column(children: children),
      ),
    );
  }
}

/// One row of a settings list: an icon in a tinted circle, a title and a
/// line saying what's inside. Opens [page] (one feature's switches) as a
/// page of its own, under [title].
class SettingsEntry extends StatelessWidget {
  const SettingsEntry({
    super.key,
    required this.icon,
    required this.title,
    required this.summary,
    this.page,
    this.onTap,
    this.desktop,
  });

  final IconData icon;
  final String title;
  final String summary;
  final Widget Function()? page;

  /// Instead of [page], for a row that opens its own way.
  final VoidCallback? onTap;

  /// The desktop [page] is about: it closes if that one is unpaired.
  final DesktopInfo? desktop;

  Widget _pageFor(Widget Function() page) {
    Widget scaffold(String? subtitle) => _SettingsScaffold(
      title: title,
      subtitle: subtitle,
      child: InSettingsPage(
        child: Padding(
          padding: const EdgeInsets.only(top: Space.s),
          child: page(),
        ),
      ),
    );
    final desktop = this.desktop;
    if (desktop == null) return scaffold(null);
    return WhilePaired(
      desktopId: desktop.id,
      // Named only where it could be another one.
      builder: (context, paired) =>
          scaffold(phoneState().desktops.length > 1 ? paired.info.name : null),
    );
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final page = this.page;
    return ListTile(
      minVerticalPadding: Space.m,
      leading: Container(
        width: 40,
        height: 40,
        decoration: BoxDecoration(
          color: scheme.primaryContainer,
          shape: BoxShape.circle,
        ),
        child: Icon(icon, size: 22, color: scheme.onPrimaryContainer),
      ),
      title: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
      subtitle: Text(summary, maxLines: 3, overflow: TextOverflow.ellipsis),
      onTap: page == null
          ? onTap
          : () => Navigator.of(context)
                .push(MaterialPageRoute<void>(builder: (_) => _pageFor(page))),
    );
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
      scrollable: true,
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
  const _SettingsScaffold({
    required this.title,
    required this.child,
    this.subtitle,
  });

  final String title;
  final String? subtitle;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: subtitle == null
            ? Text(title)
            : Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title, style: const TextStyle(fontSize: 20)),
                  Text(
                    subtitle!,
                    overflow: TextOverflow.ellipsis,
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ],
              ),
      ),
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
