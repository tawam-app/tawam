import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/explain.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// The phone's notification forwarding: asks for Android's notification
/// access first. Then, for one desktop, whether it gets them and Do Not
/// Disturb; and for the whole phone, hiding codes and one switch per app.
/// With one desktop paired the card holds both.
class PhoneNotificationsCard extends StatefulWidget {
  const PhoneNotificationsCard({
    super.key,
    this.desktopId,
    this.appRules = true,
    this.hasAccess = AndroidSystem.hasNotificationAccess,
  }) : assert(desktopId != null || appRules);

  /// The desktop the switches are about; null for the phone-wide ones only.
  final String? desktopId;

  /// Whether the phone-wide choices (codes, apps) are on this card.
  final bool appRules;

  /// Whether Android lets Tawam read notifications; null off Android.
  final Future<bool?> Function() hasAccess;

  @override
  State<PhoneNotificationsCard> createState() => _PhoneNotificationsCardState();
}

class _PhoneNotificationsCardState extends State<PhoneNotificationsCard> {
  bool? _access;
  bool? _enabled;
  bool? _hideCodes;
  bool? _dnd;
  List<NotificationApp>? _apps;
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    _load();
    // The user may have allowed it in Android's settings meanwhile.
    _lifecycle = AppLifecycleListener(onResume: _load);
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    final access = await widget.hasAccess();
    try {
      final id = widget.desktopId;
      final enabled = id == null
          ? null
          : await notificationsEnabled(desktopId: id);
      final hideCodes = await notificationHideCodes();
      final dnd = id == null ? null : await dndMirrorEnabled(desktopId: id);
      final apps = await notificationApps();
      if (!mounted) return;
      setState(() {
        _access = access;
        _enabled = enabled;
        _hideCodes = hideCodes;
        _dnd = dnd;
        _apps = apps;
      });
    } on AnyhowException {
      if (mounted) setState(() => _access = access);
    }
  }

  /// "Not now" to Android's access: off for the desktop this card is about,
  /// or for all of them from the phone-wide card.
  Future<void> _turnOff() async {
    final ids = [
      for (final d in phoneState().desktops)
        if (widget.desktopId == null || d.info.id == widget.desktopId)
          d.info.id,
    ];
    for (final id in ids) {
      await setNotificationsEnabled(desktopId: id, enabled: false);
    }
  }

  Future<void> _save(Future<void> Function() save) async {
    try {
      await save();
    } on AnyhowException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.message)));
      }
    }
    await _load();
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final access = _access;
    if (access == null) return const SizedBox.shrink();
    return Card(
      key: const Key('notifications-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.notifications_rounded, 'Notifications'),
            if (!access) ..._askForAccess(textTheme) else ..._switches(),
          ],
        ),
      ),
    );
  }

  List<Widget> _askForAccess(TextTheme textTheme) => [
    Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: Text(
        'See and answer your phone’s notifications on your desktop. '
        'Android asks you to let Tawam read them first; they go only to '
        'desktops you’ve paired.',
        style: textTheme.bodyMedium,
      ),
    ),
    Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
      child: Text(
        'Greyed out? Open App info, tap ⋮, choose “Allow restricted '
        'settings”, then try again.',
        style: textTheme.bodySmall,
      ),
    ),
    Padding(
      padding: const EdgeInsets.fromLTRB(16, 4, 8, 0),
      child: Row(
        mainAxisAlignment: MainAxisAlignment.end,
        children: [
          TextButton(
            onPressed: AndroidSystem.openAppInfo,
            child: const Text('App info'),
          ),
          const SizedBox(width: 8),
          FilledButton(
            key: const Key('notifications-allow'),
            // The same disclosure as the first run, then Android's page.
            onPressed: () async {
              final go = await askForNotificationAccess(
                context,
                desktop: 'your desktop',
              );
              // As in the first run, not now turns it off.
              if (!go && mounted) await _save(_turnOff);
            },
            child: const Text('Allow'),
          ),
        ],
      ),
    ),
  ];

  List<Widget> _switches() {
    final id = widget.desktopId;
    final enabled = _enabled ?? false;
    // The app list and codes matter once something is sent.
    final rules = widget.appRules && (id == null || enabled);
    final apps = _apps ?? const [];
    return [
      if (id != null)
        SwitchListTile(
          key: const Key('notifications-send'),
          title: const Text('Send notifications to your desktop'),
          subtitle: const Text('Reply and dismiss from there'),
          value: enabled,
          onChanged: _enabled == null
              ? null
              : (v) => _save(
                  () => setNotificationsEnabled(desktopId: id, enabled: v),
                ),
        ),
      if (rules)
        SwitchListTile(
          key: const Key('notifications-hide-codes'),
          title: const Text('Hide one-time codes'),
          subtitle: const Text(
            'Notifications that look like a login or verification code show '
            'on the desktop without their text or buttons',
          ),
          value: _hideCodes ?? true,
          onChanged: _hideCodes == null
              ? null
              : (v) => _save(() => setNotificationHideCodes(enabled: v)),
        ),
      if (id != null)
        SwitchListTile(
          key: const Key('notifications-dnd'),
          title: const Text('Mirror Do Not Disturb'),
          subtitle: const Text(
            'Turning it on or off here does the same on your desktop, and the '
            'other way round',
          ),
          value: _dnd ?? true,
          onChanged: _dnd == null
              ? null
              : (v) =>
                    _save(() => setDndMirrorEnabled(desktopId: id, enabled: v)),
        ),
      if (rules)
        ExpansionTile(
          key: const Key('notification-apps'),
          title: const Text('Choose apps'),
          subtitle: Text(
            apps.isEmpty
                ? 'Apps show up here after their first notification'
                : '${apps.where((a) => a.enabled).length} of ${apps.length} '
                      'apps send notifications',
          ),
          children: [
            for (final app in apps)
              SwitchListTile(
                key: Key('notification-app-${app.package}'),
                title: Text(app.name),
                subtitle: app.sensitive
                    ? const Text('Off by default: may show passwords or money')
                    : null,
                value: app.enabled,
                onChanged: (v) => _save(
                  () => setNotificationAppEnabled(
                    package: app.package,
                    enabled: v,
                  ),
                ),
              ),
          ],
        ),
      if (!widget.appRules)
        const CardHint(
          'Which apps send, and hiding one-time codes, are in Settings, for '
          'every desktop.',
        ),
      if (id == null)
        const CardHint(
          'These apply to every desktop. Turn sending on or off on each '
          'desktop’s page.',
        ),
    ];
  }
}

/// The desktop's switches for showing phones' notifications and mirroring
/// Do Not Disturb.
class DesktopNotificationsCard extends StatefulWidget {
  const DesktopNotificationsCard({super.key});

  @override
  State<DesktopNotificationsCard> createState() =>
      _DesktopNotificationsCardState();
}

class _DesktopNotificationsCardState extends State<DesktopNotificationsCard> {
  DesktopNotificationSettings? _settings;
  DesktopDndSettings? _dnd;
  bool? _batteryAlerts;
  String? _error;

  @override
  void initState() {
    super.initState();
    desktopNotificationSettings().then(
      (s) => mounted ? setState(() => _settings = s) : null,
      onError: (Object e) => mounted ? setState(() => _error = '$e') : null,
    );
    desktopDndSettings().then(
      (s) => mounted ? setState(() => _dnd = s) : null,
      onError: (Object _) {},
    );
    desktopBatteryAlerts().then(
      (on) => mounted ? setState(() => _batteryAlerts = on) : null,
      onError: (Object _) {},
    );
  }

  Future<void> _changeBatteryAlerts(bool on) async {
    final before = _batteryAlerts;
    setState(() => _batteryAlerts = on);
    try {
      await setDesktopBatteryAlerts(enabled: on);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _batteryAlerts = before);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  Future<void> _changeDnd(bool mirror) async {
    final before = _dnd!;
    setState(
      () => _dnd = DesktopDndSettings(
        enabled: mirror,
        available: before.available,
      ),
    );
    try {
      await setDesktopDndMirror(enabled: mirror);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _dnd = before);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  Future<void> _change(bool show) async {
    final before = _settings!;
    setState(
      () => _settings = DesktopNotificationSettings(
        enabled: show,
        available: before.available,
        reply: before.reply,
      ),
    );
    try {
      await setDesktopNotifications(enabled: show);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _settings = before);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final s = _settings;
    return Card(
      key: const Key('desktop-notifications-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.notifications_rounded, 'Notifications'),
            if (s == null)
              Padding(
                padding: const EdgeInsets.all(16),
                child: Text(_error ?? 'Loading…', style: textTheme.bodySmall),
              )
            else if (!s.available)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
                child: Text(
                  'This desktop has no notification service running, so '
                  'your phone’s notifications can’t show here.',
                  style: textTheme.bodyMedium,
                ),
              )
            else
              SwitchListTile(
                key: const Key('desktop-notifications-show'),
                title: const Text('Show your phone’s notifications'),
                subtitle: Text(
                  s.reply
                      ? 'Reply, press their buttons or dismiss them here'
                      : 'Reply, press their buttons or dismiss them here. '
                            'Reply opens a small window to type in.',
                ),
                value: s.enabled,
                onChanged: _change,
              ),
            if (_dnd case final dnd? when !dnd.available && Platform.isMacOS)
              const ListTile(
                key: Key('desktop-notifications-dnd-macos'),
                title: Text('Do Not Disturb'),
                subtitle: Text(
                  'Mirroring Do Not Disturb isn’t on this Mac yet.',
                ),
              ),
            if (_dnd case final dnd? when dnd.available)
              SwitchListTile(
                key: const Key('desktop-notifications-dnd'),
                title: const Text('Mirror Do Not Disturb'),
                subtitle: const Text(
                  'Turning it on or off here does the same on your phone, and '
                  'the other way round',
                ),
                value: dnd.enabled,
                onChanged: _changeDnd,
              ),
            if (_batteryAlerts case final on?)
              SwitchListTile(
                key: const Key('desktop-battery-alerts'),
                title: const Text('Battery alerts'),
                subtitle: const Text(
                  'Say when your phone’s battery is low or fully charged',
                ),
                value: on,
                onChanged: _changeBatteryAlerts,
              ),
          ],
        ),
      ),
    );
  }
}
