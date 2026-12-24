import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/desktop_card.dart';
import 'package:tawam/src/desktop_chooser.dart';
import 'package:tawam/src/desktop_guard.dart';
import 'package:tawam/src/desktop_page.dart';
import 'package:tawam/src/desktop_status.dart';
import 'package:tawam/src/diagnostics.dart';
import 'package:tawam/src/explain.dart';
import 'package:tawam/src/maker_settings.dart';
import 'package:tawam/src/pair_band.dart';
import 'package:tawam/src/files_card.dart';
import 'package:tawam/src/link_dialog.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/scan_screen.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/tawam_mark.dart';
import 'package:tawam/src/time_ago.dart';
import 'package:tawam/src/ui.dart';

/// The phone's home: pairing when unpaired; once paired, how the link is
/// and buttons to send to a desktop. With several paired, a card for each
/// opens its page; with one, unpairing and its switches are in Settings.
class ConnectionPanel extends StatelessWidget {
  const ConnectionPanel({super.key, required this.state});

  final PhoneState state;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final small = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    // The desktop shows this when asking the user to allow a new phone.
    final phoneId = Text(
      'This phone: ${state.deviceId}',
      key: const Key('phone-id'),
      textAlign: TextAlign.center,
      style: small,
    );
    final desktops = state.desktops;
    if (desktops.isEmpty) {
      return Column(
        children: [
          MarkHero(
            state: TawamMarkState.idle,
            title: 'Not paired yet',
            message: phoneHas(PhoneFeature.notifications)
                ? 'Pair with your desktop to share notifications, the '
                      'clipboard, files and links.'
                : phoneFeaturesReady
                ? 'Pair with your desktop to share the clipboard, files and links.'
                : 'Pair with your desktop to connect them on this network.',
          ),
          const SizedBox(height: Space.xl),
          FilledButton.icon(
            key: const Key('pair'),
            icon: const Icon(Icons.add_link_rounded),
            label: const Text('Pair with your desktop'),
            onPressed: () => _pair(context),
          ),
          const SizedBox(height: Space.l),
          phoneId,
        ],
      );
    }
    final only = desktops.length == 1 ? desktops.single : null;
    final power = only == null ? null : powerActions(only);
    final sendClipboard = phoneHas(PhoneFeature.clipboard)
        ? _SendTile(
            key: const Key('send-clipboard'),
            icon: Icons.content_paste_go_rounded,
            title: 'Send clipboard',
            detail: only == null ? 'To every desktop' : 'What you copied last',
            onTap: () => _tellHow(context, AndroidSystem.sendClipboard()),
          )
        : null;
    final sendFiles = phoneHas(PhoneFeature.files)
        ? _SendTile(
            key: const Key('send-files'),
            icon: Icons.upload_file_rounded,
            title: 'Send files',
            detail: 'Photos, documents, anything',
            onTap: () => _sendFiles(context),
          )
        : null;
    final tiles = [?sendClipboard, ?sendFiles];
    // Side by side there's no room for large text on a narrow phone.
    final stacked =
        MediaQuery.textScalerOf(context).scale(1) > 1.3 &&
        MediaQuery.sizeOf(context).width < 480;
    // Full width: the band runs edge to edge, under the app bar.
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // "Last connected 5 min ago" ages while the state stays the same.
        Refreshing(
          builder: (context) => only == null
              ? _SummaryBand(desktops: desktops)
              : _LinkBand(paired: only),
        ),
        Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: contentWidth),
            child: Padding(
              padding: const EdgeInsets.fromLTRB(Space.l, 0, Space.l, Space.xl),
              // The send tiles sit across the band's lower edge.
              child: Transform.translate(
                offset: const Offset(0, -_overlap),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (tiles.isNotEmpty && stacked)
                      for (final (i, tile) in tiles.indexed) ...[
                        if (i > 0) const SizedBox(height: Space.m),
                        tile,
                      ]
                    else if (tiles.isNotEmpty)
                      IntrinsicHeight(
                        child: Row(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            for (final (i, tile) in tiles.indexed) ...[
                              if (i > 0) const SizedBox(width: Space.m),
                              Expanded(child: tile),
                            ],
                          ],
                        ),
                      ),
                    if (phoneHas(PhoneFeature.links) && phoneOnIos) ...[
                      const SizedBox(height: Space.m),
                      _SendTile(
                        key: const Key('send-link'),
                        icon: Icons.link_rounded,
                        title: 'Send a link',
                        detail: 'Open a page on your desktop',
                        onTap: () => _sendLink(context),
                      ),
                    ],
                    if (phoneHas(PhoneFeature.files) && phoneOnIos)
                      const PhoneTransfersCard(),
                    if (power != null) ...[
                      const SizedBox(height: Space.m),
                      power,
                    ],
                    if (only == null) ...[
                      const SizedBox(height: Space.l),
                      Refreshing(
                        builder: (context) => Column(
                          children: [
                            for (final d in desktops)
                              DesktopCard(
                                key: Key('desktop-card-${d.info.id}'),
                                desktop: d,
                                onTap: () => openDesktop(context, d.info),
                              ),
                          ],
                        ),
                      ),
                      _pairAnother(context, desktops.length, small),
                    ],
                    if (phoneHas(PhoneFeature.notifications)) ...[
                      const SizedBox(height: Space.xs),
                      const NotificationsOffCard(),
                    ],
                    if (phoneFeaturesReady && !phoneOnIos) ...[
                      const BatteryCard(),
                      const SizedBox(height: Space.m),
                      Row(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Icon(
                            Icons.share_rounded,
                            size: 16,
                            color: small?.color,
                          ),
                          const SizedBox(width: Space.s),
                          Expanded(
                            child: Text(
                              'Or share from any app to “Send to desktop”: files, '
                              'links and text.',
                              style: small,
                            ),
                          ),
                        ],
                      ),
                    ],
                    if (phoneOnIos && phoneFeaturesReady) ...[
                      const SizedBox(height: Space.m),
                      Text(
                        'Or share from any app to Tawam: files, links and '
                        'text. They go when Tawam is open.',
                        style: small,
                      ),
                    ],
                    const SizedBox(height: Space.xl),
                    if (only != null) _pairAnother(context, 1, small),
                    const SizedBox(height: Space.s),
                    phoneId,
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }

  Widget _pairAnother(BuildContext context, int count, TextStyle? small) =>
      count >= maxDesktops
      ? Padding(
          padding: const EdgeInsets.symmetric(vertical: Space.s),
          child: Text(
            'Paired with $maxDesktops desktops, the most Tawam can have. '
            'Unpair one to pair another.',
            key: const Key('pair-limit'),
            textAlign: TextAlign.center,
            style: small,
          ),
        )
      : Center(
          child: TextButton.icon(
            key: const Key('pair-another'),
            icon: const Icon(Icons.add_link_rounded),
            label: const Text('Pair another desktop'),
            onPressed: () => _pair(context),
          ),
        );

  void _pair(BuildContext context) =>
      showDialog<void>(context: context, builder: (_) => const PairDialog());
}

/// How far the send tiles reach up into the band.
const _overlap = 36.0;

/// Shows how a send went, if the phone says. Android shows it itself.
Future<void> _tellHow(BuildContext context, Future<String?> sending) async {
  final messenger = ScaffoldMessenger.of(context);
  final how = await sending;
  if (how != null) messenger.showSnackBar(SnackBar(content: Text(how)));
}

Future<void> _sendFiles(BuildContext context) async {
  final desktop = await chooseDesktop(context, title: 'Send files to');
  if (desktop == null || !context.mounted) return;
  await _tellHow(context, AndroidSystem.pickAndSendFiles(desktop.id));
}

Future<void> _sendLink(BuildContext context) async {
  final desktop = await chooseDesktop(context, title: 'Send a link to');
  if (desktop == null || !context.mounted) return;
  final typed = await showDialog<String>(
    context: context,
    builder: (_) => LinkDialog(
      desktop: phoneState().desktops.length > 1 ? desktop.name : null,
    ),
  );
  var text = typed?.trim() ?? '';
  if (text.isEmpty || !context.mounted) return;
  if (!text.contains(':')) text = 'https://$text';
  await _tellHow(
    context,
    // Unpaired while the dialog was open: it goes nowhere else.
    !isPaired(desktop.id)
        ? Future.value('${desktop.name} is no longer paired')
        : AndroidSystem.sendLink(desktop.id, text).then(
            (code) => switch (code) {
              0 => 'Link sent',
              1 => 'Will open when your desktop is back',
              2 => 'That isn’t a web link',
              3 => 'Pair Tawam with a desktop first',
              _ => 'Couldn’t send that link',
            },
          ),
  );
}

/// The top of the home screen with one desktop: how its link is.
class _LinkBand extends StatelessWidget {
  const _LinkBand({required this.paired});

  final PairedDesktop paired;

  @override
  Widget build(BuildContext context) {
    final desktop = paired.info;
    final mark = markStateFor(paired);
    final refused = paired.link == LinkState.refused;
    final (title, detail) = linkWords(paired);
    return _Band(
      state: mark,
      title: title,
      detail: detail,
      action: refused
          ? TextButton.icon(
              key: const Key('forget-desktop'),
              icon: const Icon(Icons.link_off_rounded),
              label: Text('Forget ${desktop.name}'),
              onPressed: () => forgetDesktop(context, desktop),
            )
          : mark == TawamMarkState.offline
          ? TextButton.icon(
              key: const Key('open-diagnostics'),
              icon: const Icon(Icons.network_check_rounded),
              label: const Text('Why isn’t it connecting?'),
              onPressed: () => openDiagnostics(context, desktop),
            )
          : null,
    );
  }
}

/// The top of the home screen with several desktops: how many are together.
class _SummaryBand extends StatelessWidget {
  const _SummaryBand({required this.desktops});

  final List<PairedDesktop> desktops;

  @override
  Widget build(BuildContext context) {
    final (state, title, detail) = summaryWords(desktops);
    return _Band(state: state, title: title, detail: detail);
  }
}

/// The twins' dots on the band, how far apart telling how the link is, and
/// that said in a sentence.
class _Band extends StatelessWidget {
  const _Band({
    required this.state,
    required this.title,
    required this.detail,
    this.action,
  });

  final TawamMarkState state;
  final String title;
  final String detail;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final away = state == TawamMarkState.offline;
    final foreground = BandColors.of(context, away: away).foreground;
    return PairBand(
      away: away,
      padding: EdgeInsets.fromLTRB(
        Space.xl,
        MediaQuery.paddingOf(context).top + Space.l,
        Space.xl,
        Space.xxl + _overlap,
      ),
      child: Column(
        children: [
          TwinDots(state: state, size: 52),
          const SizedBox(height: Space.xl),
          Text(
            title,
            key: const Key('link-title'),
            textAlign: TextAlign.center,
            style: theme.textTheme.headlineSmall?.copyWith(color: foreground),
          ),
          if (detail.isNotEmpty) ...[
            const SizedBox(height: Space.s),
            ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 420),
              child: Text(
                detail,
                key: const Key('link-detail'),
                textAlign: TextAlign.center,
                style: theme.textTheme.bodyMedium?.copyWith(
                  color: foreground.withValues(alpha: 0.8),
                ),
              ),
            ),
          ],
          if (action != null) ...[const SizedBox(height: Space.s), action!],
        ],
      ),
    );
  }
}

/// A big button on the home screen that sends something to the desktop.
class _SendTile extends StatelessWidget {
  const _SendTile({
    super.key,
    required this.icon,
    required this.title,
    required this.detail,
    required this.onTap,
  });

  final IconData icon;
  final String title;
  final String detail;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    return Pressable(
      child: Card(
        margin: EdgeInsets.zero,
        child: InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.all(Space.l),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Container(
                  width: 40,
                  height: 40,
                  decoration: BoxDecoration(
                    color: scheme.primaryContainer,
                    borderRadius: BorderRadius.circular(Corners.small),
                  ),
                  child: Icon(icon, color: scheme.onPrimaryContainer),
                ),
                const SizedBox(height: Space.m),
                Text(title, style: theme.textTheme.titleSmall),
                const SizedBox(height: 2),
                Text(
                  detail,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// On the home screen while Tawam's own notifications don't show (refused
/// on Android 13+, or turned off for the app): what's missing, and Allow.
class NotificationsOffCard extends StatefulWidget {
  const NotificationsOffCard({
    super.key,
    this.state = AndroidSystem.notificationState,
  });

  /// Where Tawam's notifications stand; null off Android.
  final Future<PermissionState?> Function() state;

  @override
  State<NotificationsOffCard> createState() => _NotificationsOffCardState();
}

class _NotificationsOffCardState extends State<NotificationsOffCard> {
  PermissionState? _state;
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    _check();
    // Back from Android's dialog or its settings.
    _lifecycle = AppLifecycleListener(onResume: _check);
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    super.dispose();
  }

  Future<void> _check() async {
    final state = await widget.state();
    if (mounted) setState(() => _state = state);
  }

  @override
  Widget build(BuildContext context) {
    final state = _state;
    if (state == null || state == PermissionState.granted) {
      return const SizedBox.shrink();
    }
    final textTheme = Theme.of(context).textTheme;
    return Card(
      key: const Key('notifications-off-card'),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 12, 8, 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('Notifications are off', style: textTheme.titleSmall),
            const SizedBox(height: 4),
            Text(
              'Tawam connects, but can’t show file transfers, or the links '
              'and numbers your desktop sends.',
              style: textTheme.bodyMedium,
            ),
            Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                FilledButton(
                  key: const Key('notifications-off-allow'),
                  onPressed: () async {
                    await askForNotifications(context);
                    await _check();
                  },
                  child: const Text('Allow'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

/// Asks Android to let Tawam run unrestricted, while it doesn't. Without it,
/// battery savers (aggressive on Samsung, Xiaomi, Huawei…) pause the app and
/// the link drops.
class BatteryCard extends StatefulWidget {
  const BatteryCard({super.key});

  @override
  State<BatteryCard> createState() => _BatteryCardState();
}

class _BatteryCardState extends State<BatteryCard> {
  bool? _unrestricted;

  /// Android allows it, but the phone's maker has a setting of its own still
  /// to turn on (maker_settings.dart).
  var _maker = false;
  String? _makerName;
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    _check();
    // The user may have changed it in Settings meanwhile.
    _lifecycle = AppLifecycleListener(onResume: _check);
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    super.dispose();
  }

  Future<void> _check() async {
    final unrestricted = await AndroidSystem.isBatteryUnrestricted();
    final maker = unrestricted == true && await MakerSettings.needed();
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
    final textTheme = Theme.of(context).textTheme;
    if (_maker) {
      return Card(
        key: const Key('maker-card'),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 8, 8),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                'One more setting on this phone',
                style: textTheme.titleSmall,
              ),
              const SizedBox(height: 4),
              Text(
                'Its own battery saver can stop Tawam after the screen goes '
                'off. ${MakerSettings.steps(_makerName)}',
                style: textTheme.bodyMedium,
              ),
              OverflowBar(
                alignment: MainAxisAlignment.end,
                overflowAlignment: OverflowBarAlignment.end,
                spacing: 8,
                children: [
                  TextButton(
                    key: const Key('maker-done'),
                    onPressed: () async {
                      await MakerSettings.markDone();
                      await _check();
                    },
                    child: const Text('Done'),
                  ),
                  const FilledButton(
                    key: Key('maker-open'),
                    onPressed: AndroidSystem.openMakerSettings,
                    child: Text('Open settings'),
                  ),
                ],
              ),
            ],
          ),
        ),
      );
    }
    // Unknown (not Android) or already fine: nothing to ask.
    if (_unrestricted != false) return const SizedBox.shrink();
    return Card(
      key: const Key('battery-card'),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 12, 8, 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              'Let Tawam run in the background',
              style: textTheme.titleSmall,
            ),
            const SizedBox(height: 4),
            Text(
              'Android may pause Tawam to save battery, which drops the '
              'connection. Keeping one connection open uses very little.',
              style: textTheme.bodyMedium,
            ),
            OverflowBar(
              alignment: MainAxisAlignment.end,
              overflowAlignment: OverflowBarAlignment.end,
              spacing: 8,
              children: [
                TextButton(
                  onPressed: openBatteryTips,
                  child: const Text('Tips for this phone'),
                ),
                FilledButton(
                  key: const Key('battery-allow'),
                  onPressed: () async {
                    await askToRunInBackground(context);
                    await _check();
                  },
                  child: const Text('Allow'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

/// dontkillmyapp.com's advice for this phone's maker.
Future<void> openBatteryTips() async {
  final maker = await AndroidSystem.manufacturer();
  await AndroidSystem.openUrl(
    maker == null || maker.isEmpty
        ? 'https://dontkillmyapp.com/'
        : 'https://dontkillmyapp.com/${Uri.encodeComponent(maker)}',
  );
}

/// Pairing: scan the QR code the desktop shows, or pick a desktop found on
/// this network (or type its address), then enter the 6-digit code it shows.
class PairDialog extends StatefulWidget {
  const PairDialog({
    super.key,
    this.askNotifications = true,
    this.scan = scanPairingCode,
  });

  /// Opens the camera; returns the scanned pairing link. Tests replace it.
  final Future<String?> Function(BuildContext) scan;

  /// Ask for Android's notification permission once paired (first run asks
  /// in a step of its own instead).
  final bool askNotifications;

  @override
  State<PairDialog> createState() => _PairDialogState();
}

class _PairDialogState extends State<PairDialog> {
  final _address = TextEditingController();
  final _code = TextEditingController();
  StreamSubscription<List<NearbyDesktop>>? _nearbySub;
  var _nearby = <NearbyDesktop>[];
  var _searching = true;
  NearbyDesktop? _chosen;
  var _typingAddress = false;
  var _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    AndroidSystem.holdMulticast(true);
    _nearbySub = watchNearbyDesktops().listen(
      (desktops) => setState(() => _nearby = desktops),
      onError: (Object _) => setState(() {
        _searching = false;
        _typingAddress = true;
      }),
      onDone: () => setState(() => _searching = false),
    );
  }

  @override
  void dispose() {
    _nearbySub?.cancel();
    AndroidSystem.holdMulticast(false);
    _address.dispose();
    _code.dispose();
    super.dispose();
  }

  bool get _choosing => _chosen == null && !_typingAddress;

  Future<void> _scan() async {
    final link = await widget.scan(context);
    if (link == null || !mounted) return;
    await _pair(link: link);
  }

  /// Pairs with the scanned [link], else with the chosen desktop and code.
  Future<void> _pair({String? link}) async {
    final addresses = _chosen?.addresses ?? [_address.text.trim()];
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      if (link != null) {
        await pairWithLink(link: link);
      } else {
        await pairWithCode(addresses: addresses, code: _code.text);
      }
      if (widget.askNotifications) {
        await AndroidSystem.requestNotificationPermission();
      }
      if (mounted) Navigator.pop(context);
    } on AnyhowException catch (e) {
      if (mounted) setState(() => _error = _plain(e.message));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// The core's refusals to pair, as sentences.
  static String _plain(String error) => switch (error) {
    _ when error.startsWith('this phone is already paired with ') =>
      'This phone is already paired with '
          '${error.substring('this phone is already paired with '.length)}.',
    _ when error.startsWith('already paired with $maxDesktops desktops') =>
      'This phone is paired with $maxDesktops desktops, the most it can '
          'have. Unpair one first.',
    _ => error,
  };

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      scrollable: true,
      title: Text(_choosing ? 'Choose your desktop' : 'Enter the code'),
      content: SizedBox(
        width: 400,
        child: _choosing
            ? PhoneStateBuilder(
                builder: (context, state) => _desktopList(context, {
                  // One that refuses may have forgotten this phone: pairing
                  // again is the way back.
                  for (final d in state.desktops)
                    if (d.link != LinkState.refused) d.info.shortId,
                }),
              )
            : _codeForm(context),
      ),
      actions: [
        if (!_choosing)
          TextButton(
            onPressed: _busy
                ? null
                : () => setState(() {
                    _chosen = null;
                    _typingAddress = false;
                    _error = null;
                  }),
            child: const Text('Back'),
          ),
        TextButton(
          onPressed: _busy ? null : () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        if (!_choosing)
          FilledButton(
            key: const Key('pair-submit'),
            onPressed: _busy ? null : _pair,
            child: const Text('Pair'),
          ),
      ],
    );
  }

  Widget _desktopList(BuildContext context, Set<String> paired) {
    final textTheme = Theme.of(context).textTheme;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          'On the desktop, open Tawam and click “Pair a phone”. Scan the QR '
          'code it shows, or choose it here and type its code.',
          style: textTheme.bodyMedium,
        ),
        const SizedBox(height: 12),
        Center(
          child: FilledButton.icon(
            key: const Key('scan-qr'),
            icon: _busy
                ? const SizedBox.square(
                    dimension: 18,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  )
                : const Icon(Icons.qr_code_scanner_rounded),
            label: const Text('Scan QR code'),
            onPressed: _busy ? null : _scan,
          ),
        ),
        if (_error != null) ...[
          const SizedBox(height: 8),
          Text(
            _error!,
            key: const Key('scan-error'),
            style: textTheme.bodyMedium?.copyWith(
              color: Theme.of(context).colorScheme.error,
            ),
          ),
        ],
        const SizedBox(height: 8),
        for (final desktop in _nearby)
          ListTile(
            key: Key('nearby-${desktop.shortId}'),
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.computer_rounded),
            title: Text(desktop.name),
            subtitle: Text(
              paired.contains(desktop.shortId)
                  ? '${desktop.shortId} · Paired'
                  : desktop.shortId,
            ),
            enabled: !paired.contains(desktop.shortId),
            onTap: () => setState(() => _chosen = desktop),
          ),
        if (_searching)
          const ListTile(
            contentPadding: EdgeInsets.zero,
            leading: SizedBox.square(
              dimension: 24,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
            title: Text('Looking on this network…'),
          )
        else if (_nearby.isEmpty)
          Text('No desktops found.', style: textTheme.bodyMedium),
        TextButton(
          key: const Key('type-address'),
          onPressed: () => setState(() => _typingAddress = true),
          child: const Text('Not listed? Enter its address'),
        ),
      ],
    );
  }

  Widget _codeForm(BuildContext context) {
    final chosen = _chosen;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (chosen != null)
          ListTile(
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.computer_rounded),
            title: Text(chosen.name),
            subtitle: Text(chosen.shortId),
          )
        else
          TextField(
            key: const Key('pair-address'),
            controller: _address,
            enabled: !_busy,
            keyboardType: const TextInputType.numberWithOptions(decimal: true),
            decoration: const InputDecoration(
              labelText: 'Desktop address',
              hintText: '192.168.1.20',
              helperText: 'Shown in the Tawam window on the desktop',
            ),
          ),
        const SizedBox(height: 8),
        TextField(
          key: const Key('pair-code'),
          controller: _code,
          enabled: !_busy,
          autofocus: chosen != null,
          keyboardType: TextInputType.number,
          maxLength: 7,
          decoration: InputDecoration(
            labelText: 'Code shown on the desktop',
            errorText: _error,
            errorMaxLines: 8,
          ),
          onSubmitted: (_) => _pair(),
        ),
      ],
    );
  }
}
