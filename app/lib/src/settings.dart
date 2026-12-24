import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/brand.dart';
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
      child: StreamBuilder<PhoneState>(
        stream: watchPhoneState(),
        initialData: phoneState(),
        builder: (context, snapshot) {
          final state = snapshot.requireData;
          final desktop = state.desktops.firstOrNull?.info;
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const SizedBox(height: Space.s),
              SettingsGroup(
                children: [
                  if (desktop == null)
                    const SettingsEntry(
                      key: Key('settings-desktop'),
                      icon: Icons.computer_rounded,
                      title: 'Not paired yet',
                      summary: 'Pair from the main screen',
                    )
                  else
                    SettingsEntry(
                      key: const Key('settings-desktop'),
                      icon: Icons.computer_rounded,
                      title: desktop.name,
                      summary: 'Paired desktop · check, unpair',
                      page: () => _PairedDesktopPage(desktop: desktop),
                    ),
                ],
              ),
              if (desktop != null && phoneFeaturesReady) ...[
                const SectionHeader('Features'),
                SettingsGroup(
                  children: [
                    if (phoneHas(PhoneFeature.notifications))
                      SettingsEntry(
                        key: const Key('settings-notifications'),
                        icon: Icons.notifications_rounded,
                        title: 'Notifications',
                        summary: 'Which apps, Do Not Disturb',
                        page: () => const PhoneNotificationsCard(),
                      ),
                    if (phoneHas(PhoneFeature.clipboard))
                      SettingsEntry(
                        key: const Key('settings-clipboard'),
                        icon: Icons.content_paste_rounded,
                        title: 'Clipboard',
                        summary: 'Copy here, paste on your desktop',
                        page: () => ClipboardCard(
                          load: () => clipboardSettings(desktopId: desktop.id),
                          save: (s) => setClipboardSettings(
                            desktopId: desktop.id,
                            settings: s,
                          ),
                          changes: watchClipboardSettings(
                            desktopId: desktop.id,
                          ),
                          here: 'phone',
                          there: 'desktop',
                          hint: phoneOnIos
                              ? 'iPhone lets Tawam read the clipboard only '
                                    'when you tap Paste. Copies from your '
                                    'desktop land here while Tawam is open.'
                              : 'Android lets Tawam read the clipboard only '
                                    'while it’s open. To send a copy anytime, share '
                                    'it to “Send to desktop”, or use the “Send '
                                    'clipboard” quick-settings tile or notification '
                                    'button.',
                        ),
                      ),
                    if (phoneHas(PhoneFeature.files))
                      SettingsEntry(
                        key: const Key('settings-files'),
                        icon: Icons.folder_rounded,
                        title: 'Files',
                        summary: 'Taking files your desktop sends',
                        page: () => const PhoneFilesCard(),
                      ),
                    if (phoneHas(PhoneFeature.links))
                      SettingsEntry(
                        key: const Key('settings-links'),
                        icon: Icons.link_rounded,
                        title: 'Links',
                        summary: 'Links your desktop sends',
                        page: () => const PhoneLinksCard(),
                      ),
                    if (phoneHas(PhoneFeature.media))
                      SettingsEntry(
                        key: const Key('settings-media'),
                        icon: Icons.music_note_rounded,
                        title: 'Music and calls',
                        summary: 'What’s playing, shown on your desktop',
                        page: () => const PhoneMediaCard(),
                      ),
                    if (phoneHas(PhoneFeature.mirror))
                      SettingsEntry(
                        key: const Key('settings-mirror'),
                        icon: Icons.screen_share_rounded,
                        title: 'Screen and camera',
                        summary: 'Mirroring, the camera as a webcam',
                        page: () => const PhoneMirrorCard(),
                      )
                    else if (phoneHas(PhoneFeature.webcam))
                      SettingsEntry(
                        key: const Key('settings-mirror'),
                        icon: Icons.videocam_rounded,
                        title: 'Camera',
                        summary: 'The camera as a webcam',
                        page: () => const PhoneMirrorCard(),
                      ),
                    if (phoneHas(PhoneFeature.controls))
                      SettingsEntry(
                        key: const Key('settings-controls'),
                        icon: Icons.tune_rounded,
                        title: 'Phone controls',
                        summary: phoneHas(PhoneFeature.ringer)
                            ? 'Ring, volume, flashlight'
                            : 'Ring, flashlight, brightness',
                        page: () => const PhoneControlsCard(),
                      ),
                  ],
                ),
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

/// The paired desktop's page: the connection check, and unpairing.
class _PairedDesktopPage extends StatelessWidget {
  const _PairedDesktopPage({required this.desktop});

  final DesktopInfo desktop;

  @override
  Widget build(BuildContext context) {
    return Card(
      child: Column(
        children: [
          ListTile(
            leading: const Icon(Icons.computer_rounded),
            title: Text(desktop.name),
            subtitle: Text(desktop.shortId),
          ),
          ListTile(
            key: const Key('settings-diagnostics'),
            leading: const Icon(Icons.network_check_rounded),
            title: const Text('Connection check'),
            subtitle: const Text(
              'Why isn’t it connecting? Find out what’s wrong',
            ),
            onTap: () => openDiagnostics(context, desktop),
          ),
          ListTile(
            key: const Key('unpair'),
            leading: Icon(
              Icons.link_off_rounded,
              color: Theme.of(context).colorScheme.error,
            ),
            title: const Text('Unpair'),
            subtitle: const Text('Both devices forget each other'),
            onTap: () => _confirmUnpair(context),
          ),
        ],
      ),
    );
  }

  Future<void> _confirmUnpair(BuildContext context) async {
    final navigator = Navigator.of(context);
    if (!await confirmUnpair(context, desktop.name)) return;
    await unpair(desktopId: desktop.id);
    // Nothing left on this page.
    navigator.pop();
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
  });

  final IconData icon;
  final String title;
  final String summary;
  final Widget Function()? page;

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
      subtitle: Text(summary, maxLines: 2, overflow: TextOverflow.ellipsis),
      onTap: page == null
          ? null
          : () => Navigator.of(context).push(
              MaterialPageRoute<void>(
                builder: (_) => _SettingsScaffold(
                  title: title,
                  child: InSettingsPage(
                    child: Padding(
                      padding: const EdgeInsets.only(top: Space.s),
                      child: page(),
                    ),
                  ),
                ),
              ),
            ),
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
  const _SettingsScaffold({required this.title, required this.child});

  final String title;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: Text(title)),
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
