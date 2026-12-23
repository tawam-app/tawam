import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/call_dialog.dart';
import 'package:tawam/src/controls_card.dart';
import 'package:tawam/src/files_card.dart';
import 'package:tawam/src/links_card.dart';
import 'package:tawam/src/pair_band.dart';
import 'package:tawam/src/qr_view.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/settings.dart';
import 'package:tawam/src/tawam_mark.dart';
import 'package:tawam/src/time_ago.dart';
import 'package:tawam/src/ui.dart';

/// Files dragged onto the window arrive here from the Linux runner
/// (my_application.cc) and the Mac runner (DropChannel.swift): "enter" and
/// "leave" while a drag hovers, "drop" with the local paths.
const dropChannel = MethodChannel('tawam/drop');

/// Port phones use unless the daemon was told otherwise; no need to show it then.
const _defaultPort = 47120;

/// The desktop window's main panel: pairing, the phones paired with this
/// desktop, and transfers. Each feature's switches are in Settings.
///
/// With no phone paired yet, it opens pairing at once (once per window), so
/// after the first run ([DesktopOnboarding]) the code is there to type.
class DesktopPanel extends StatefulWidget {
  const DesktopPanel({super.key, required this.state});

  final DesktopState state;

  @override
  State<DesktopPanel> createState() => _DesktopPanelState();
}

class _DesktopPanelState extends State<DesktopPanel> {
  var _pairingOpened = false;

  @override
  void initState() {
    super.initState();
    _pairIfFirstRun();
  }

  @override
  void didUpdateWidget(DesktopPanel old) {
    super.didUpdateWidget(old);
    _pairIfFirstRun();
  }

  void _pairIfFirstRun() {
    final state = widget.state;
    if (_pairingOpened || !state.running) return;
    _pairingOpened = true;
    if (state.phones.isEmpty && state.pairing == null) {
      // A failure shows as the "Pair a phone" button, which says it on tap.
      startPairing().ignore();
    }
  }

  DesktopState get state => widget.state;

  /// The phone the band shows, picked in the switcher.
  String? _picked;

  @override
  Widget build(BuildContext context) {
    if (!state.running) {
      return const _Band(
        dots: TawamMarkState.offline,
        title: 'The Tawam service isn’t running',
        detail:
            'It keeps your phone connected while this window is closed. '
            'Start it with tawamd.',
      );
    }
    final pairing = state.pairing;
    final pairingCard = pairing == null
        ? null
        : _PairingCard(pairing: pairing, address: _address(), port: state.port);
    final confirmed = [
      for (final p in state.phones)
        if (p.confirmed) p,
    ];
    final waiting = [
      for (final p in state.phones)
        if (!p.confirmed) _ConfirmCard(phone: p),
    ];
    final phone =
        confirmed.where((p) => p.id == _picked).firstOrNull ??
        confirmed.where((p) => p.connected).firstOrNull ??
        confirmed.firstOrNull;

    final Widget band;
    final List<Widget> cards;
    if (state.phones.isEmpty) {
      band = _Band(
        dots: pairing == null ? TawamMarkState.idle : TawamMarkState.searching,
        title: 'Pair your phone',
        detail:
            'Open Tawam on your Android phone and scan this code. Both need '
            'to be on the same network.',
        overlap: pairingCard != null,
        action: pairingCard != null
            ? null
            : FilledButton.icon(
                key: const Key('start-pairing'),
                style: FilledButton.styleFrom(
                  backgroundColor: BandColors.of(context).foreground,
                  foregroundColor: BandColors.of(context).background,
                ),
                icon: const Icon(Icons.add_link_rounded),
                label: const Text('Pair a phone'),
                onPressed: () => _run(context, startPairing),
              ),
      );
      cards = [?pairingCard];
    } else if (phone == null) {
      band = _Band(
        dots: TawamMarkState.searching,
        title: 'Allow your phone',
        detail: 'Check it’s yours, then allow it to connect to this desktop.',
        overlap: true,
      );
      cards = [...waiting, ?pairingCard];
    } else {
      band = _PhoneBand(
        phone: phone,
        phones: confirmed,
        onPick: (id) => setState(() => _picked = id),
      );
      cards = [
        _PhoneActions(
          key: Key('phone-${phone.id}'),
          phone: phone,
          mirror: state.mirror,
          camera: state.camera,
        ),
        if (phone.controls case final controls?)
          DesktopPhoneControls(id: phone.id, controls: controls),
        ...waiting,
        if (pairingCard != null) ...[
          const SectionHeader('Pair another phone'),
          pairingCard,
        ],
      ];
    }
    final overlapped = cards.isNotEmpty;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        band,
        Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: contentWidth),
            child: Padding(
              padding: const EdgeInsets.fromLTRB(Space.l, 0, Space.l, Space.xl),
              child: Transform.translate(
                // The first card sits across the band's lower edge.
                offset: Offset(0, overlapped ? -_overlap : Space.l),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    ...cards,
                    if (state.phones.isNotEmpty)
                      DesktopTransfersCard(
                        phoneNames: {
                          for (final p in state.phones) p.id: p.name,
                        },
                      ),
                    _Footer(state: state),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }

  /// What to type into the phone: the best LAN address, with the port if unusual.
  String? _address() {
    if (state.addresses.isEmpty) return null;
    final ip = state.addresses.first;
    if (state.port == _defaultPort) return ip;
    return ip.contains(':') ? '[$ip]:${state.port}' : '$ip:${state.port}';
  }
}

/// Sends files dropped on the window to a phone: the only one, or the one
/// the user picks. Shows where they'd go while a drag hovers.
class DesktopDropTarget extends StatefulWidget {
  const DesktopDropTarget({
    super.key,
    required this.state,
    required this.child,
  });

  final DesktopState state;
  final Widget child;

  @override
  State<DesktopDropTarget> createState() => _DesktopDropTargetState();
}

class _DesktopDropTargetState extends State<DesktopDropTarget> {
  var _hovering = false;

  // A missed "leave" mustn't leave the overlay up: shown again (after being
  // minimized, say), the window starts without it.
  late final _lifecycle = AppLifecycleListener(
    onShow: _clear,
    onResume: _clear,
  );

  @override
  void initState() {
    super.initState();
    dropChannel.setMethodCallHandler(_onCall);
    _lifecycle;
  }

  @override
  void dispose() {
    dropChannel.setMethodCallHandler(null);
    _lifecycle.dispose();
    super.dispose();
  }

  void _clear() {
    if (_hovering && mounted) setState(() => _hovering = false);
  }

  List<PairedPhone> get _phones =>
      widget.state.phones.where((p) => p.confirmed).toList();

  Future<void> _onCall(MethodCall call) async {
    switch (call.method) {
      case 'enter':
        setState(() => _hovering = true);
      case 'leave':
        setState(() => _hovering = false);
      case 'drop':
        setState(() => _hovering = false);
        final paths = (call.arguments as List<Object?>).cast<String>();
        // Not awaited: the runner needn't wait for the user to pick a phone.
        unawaited(_send(paths));
    }
  }

  Future<void> _send(List<String> paths) async {
    final messenger = ScaffoldMessenger.of(context);
    final phones = _phones;
    if (phones.isEmpty) {
      messenger.showSnackBar(
        const SnackBar(content: Text('Pair a phone to send files to it')),
      );
      return;
    }
    final phone = phones.length == 1
        ? phones.single
        : await showDialog<PairedPhone>(
            context: context,
            builder: (context) => SimpleDialog(
              title: const Text('Send to'),
              children: [
                for (final p in phones)
                  SimpleDialogOption(
                    key: Key('drop-to-${p.id}'),
                    onPressed: () => Navigator.pop(context, p),
                    child: Text(p.name),
                  ),
              ],
            ),
          );
    if (phone == null || !mounted) return;
    try {
      await sendFilesToPhone(id: phone.id, paths: paths);
      final what = paths.length == 1 ? '1 item' : '${paths.length} items';
      messenger.showSnackBar(
        SnackBar(
          content: Text(
            phone.connected
                ? 'Sending $what to ${phone.name}'
                : '${phone.name} gets $what when it connects',
          ),
        ),
      );
    } on AnyhowException catch (e) {
      messenger.showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final phones = _phones;
    final scheme = Theme.of(context).colorScheme;
    // While a drag hovers, the window gets no mouse moves of its own: one
    // means the drag is over, whatever the runner said.
    return MouseRegion(
      onHover: (_) => _clear(),
      child: Stack(
        children: [
          widget.child,
          if (_hovering)
            Positioned.fill(
              child: IgnorePointer(
                child: Container(
                  key: const Key('drop-overlay'),
                  margin: const EdgeInsets.all(8),
                  decoration: BoxDecoration(
                    color: scheme.primaryContainer.withValues(alpha: 0.92),
                    border: Border.all(color: scheme.primary, width: 2),
                    borderRadius: BorderRadius.circular(16),
                  ),
                  alignment: Alignment.center,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(
                        Icons.upload_file_rounded,
                        size: 48,
                        color: scheme.onPrimaryContainer,
                      ),
                      const SizedBox(height: 12),
                      Text(
                        switch (phones.length) {
                          0 => 'Pair a phone to send files to it',
                          1 => 'Drop to send to ${phones.single.name}',
                          _ => 'Drop, then choose a phone',
                        },
                        style: Theme.of(context).textTheme.titleMedium
                            ?.copyWith(color: scheme.onPrimaryContainer),
                      ),
                    ],
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// Runs a daemon call, showing its error (if any) in a snack bar.
Future<void> _run(BuildContext context, Future<void> Function() call) async {
  final messenger = ScaffoldMessenger.of(context);
  try {
    await call();
  } on AnyhowException catch (e) {
    messenger.showSnackBar(SnackBar(content: Text(e.message)));
  }
}

/// What the window's bottom says: how to send files, and which desktop
/// this is (the phone shows it when pairing).
class _Footer extends StatelessWidget {
  const _Footer({required this.state});

  final DesktopState state;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    return Padding(
      padding: const EdgeInsets.only(top: Space.l),
      child: Column(
        children: [
          if (state.phones.isNotEmpty && state.pairing == null) ...[
            TextButton.icon(
              key: const Key('start-pairing'),
              icon: const Icon(Icons.add_rounded, size: 18),
              label: const Text('Pair another phone'),
              onPressed: () => _run(context, startPairing),
            ),
            const SizedBox(height: Space.s),
          ],
          Text(
            '${state.name} · ${state.shortId}',
            key: const Key('desktop-id'),
            textAlign: TextAlign.center,
            style: style,
          ),
        ],
      ),
    );
  }
}

/// The QR code and the 6-digit code, side by side when there's room.
class _PairingCard extends StatelessWidget {
  const _PairingCard({
    required this.pairing,
    required this.address,
    required this.port,
  });

  final PairingWindow pairing;
  final String? address;
  final int port;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final muted = theme.textTheme.bodyMedium?.copyWith(
      color: scheme.onSurfaceVariant,
    );
    final code = pairing.code;
    final spaced = code.length == 6
        ? '${code.substring(0, 3)} ${code.substring(3)}'
        : code;
    final qr = pairing.link.isEmpty
        ? null
        : Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text('Scan with Tawam on your phone', style: muted),
              const SizedBox(height: Space.m),
              QrView(key: const Key('pairing-qr'), data: pairing.link),
            ],
          );
    final typed = Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(
          qr == null
              ? 'Choose this desktop on your phone and type'
              : 'Or choose this desktop there and type',
          textAlign: TextAlign.center,
          style: muted,
        ),
        const SizedBox(height: Space.s),
        SelectableText(
          spaced,
          key: const Key('pairing-code'),
          style: theme.textTheme.displayMedium?.copyWith(
            color: scheme.primary,
            fontWeight: FontWeight.w600,
            fontFeatures: const [FontFeature.tabularFigures()],
            letterSpacing: 4,
          ),
        ),
        if (address != null) ...[
          const SizedBox(height: Space.s),
          Wrap(
            alignment: WrapAlignment.center,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text('Not listed? Its address is ', style: muted),
              SelectableText(
                address!,
                key: const Key('pairing-address'),
                style: theme.textTheme.titleSmall,
              ),
              IconButton(
                tooltip: 'Copy address',
                visualDensity: VisualDensity.compact,
                icon: const Icon(Icons.copy_rounded, size: 16),
                onPressed: () =>
                    Clipboard.setData(ClipboardData(text: address!)),
              ),
            ],
          ),
        ],
      ],
    );
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(Space.xl),
        child: Column(
          children: [
            LayoutBuilder(
              builder: (context, constraints) {
                if (qr == null) return typed;
                if (constraints.maxWidth < 560) {
                  return Column(
                    children: [
                      qr,
                      const SizedBox(height: Space.xl),
                      typed,
                    ],
                  );
                }
                return Row(
                  children: [
                    Expanded(child: qr),
                    SizedBox(
                      height: 200,
                      child: VerticalDivider(
                        width: Space.xxl,
                        color: scheme.outlineVariant,
                      ),
                    ),
                    Expanded(child: typed),
                  ],
                );
              },
            ),
            const SizedBox(height: Space.l),
            Row(
              mainAxisAlignment: MainAxisAlignment.center,
              children: [
                Icon(Icons.timer_rounded, size: 16, color: scheme.outline),
                const SizedBox(width: Space.xs),
                _Countdown(seconds: pairing.secondsLeft),
                const SizedBox(width: Space.s),
                TextButton(
                  key: const Key('cancel-pairing'),
                  onPressed: () => _run(context, cancelPairing),
                  child: const Text('Cancel'),
                ),
              ],
            ),
            Text(
              'No Tawam on your phone yet? Get it from tawam.app',
              key: const Key('pairing-install'),
              textAlign: TextAlign.center,
              style: muted,
            ),
            const SizedBox(height: Space.s),
            _NotShowingUp(
              port: port,
              windows: Platform.isWindows,
              macos: Platform.isMacOS,
            ),
          ],
        ),
      ),
    );
  }
}

/// Why a phone may not find this desktop, and the firewall commands to fix
/// the usual cause. Folded until asked for.
class _NotShowingUp extends StatelessWidget {
  const _NotShowingUp({
    required this.port,
    required this.windows,
    required this.macos,
  });

  final int port;
  final bool windows;
  final bool macos;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Theme(
      // No lines above and below when it opens, inside a card.
      data: theme.copyWith(dividerColor: Colors.transparent),
      child: ExpansionTile(
        key: const Key('not-showing-up'),
        tilePadding: EdgeInsets.zero,
        title: Text(
          'Your phone doesn’t see this desktop?',
          style: theme.textTheme.titleSmall,
        ),
        expandedCrossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (windows) ...[
            Text(
              'Both need to be on the same network, and not a guest one. If '
              'they are, Windows Firewall is the usual cause: it asks the '
              'first time Tawam runs, and Cancel blocks it. To let Tawam in, '
              'run this in PowerShell as administrator:',
              style: theme.textTheme.bodyMedium,
            ),
            CommandLine(
              label: 'PowerShell (as administrator)',
              command: allowThroughWindowsFirewall(
                File(Platform.resolvedExecutable).parent.uri
                    .resolve('tawamd.exe')
                    .toFilePath(windows: true),
              ),
            ),
            const SizedBox(height: Space.s),
          ] else if (macos)
            ..._macFirewall(theme)
          else
            ..._linuxFirewall(theme),
        ],
      ),
    );
  }

  List<Widget> _macFirewall(ThemeData theme) => [
    Text(
      'Both need to be on the same network, and not a guest one. If they '
      'are, this Mac’s firewall is the usual cause: allow Tawam in System '
      'Settings, Network, Firewall. UDP $port is Tawam; UDP 5353 is how '
      'the phone finds this Mac.',
      style: theme.textTheme.bodyMedium,
    ),
    const SizedBox(height: Space.s),
  ];

  List<Widget> _linuxFirewall(ThemeData theme) => [
    Text(
      'Both need to be on the same network, and not a guest one. If '
      'they are, a firewall here is the usual cause: let in UDP $port '
      '(Tawam) and UDP 5353 (how the phone finds this desktop).',
      style: theme.textTheme.bodyMedium,
    ),
    CommandLine(
      label: 'Ubuntu, Mint, Debian (ufw)',
      command: 'sudo ufw allow $port/udp && sudo ufw allow mdns',
    ),
    CommandLine(
      label: 'Fedora, openSUSE (firewalld)',
      command:
          'sudo firewall-cmd --permanent --add-port=$port/udp '
          '--add-service=mdns && sudo firewall-cmd --reload',
    ),
    const SizedBox(height: Space.s),
  ];
}

/// Lets `tawamd` (at `exe`) in through Windows Firewall on every network:
/// first drops the rules Windows made for it, as Cancel on its prompt makes
/// block rules, and those win over any allow rule.
String allowThroughWindowsFirewall(String exe) =>
    "\$exe = '${exe.replaceAll("'", "''")}'; "
    'Get-NetFirewallApplicationFilter | ? Program -eq \$exe | '
    'Get-NetFirewallRule | Remove-NetFirewallRule; '
    'New-NetFirewallRule -DisplayName Tawam -Direction Inbound '
    '-Program \$exe -Action Allow';

/// "Closes in 1:42", counting down locally from the daemon's figure.
class _Countdown extends StatefulWidget {
  const _Countdown({required this.seconds});

  final int seconds;

  @override
  State<_Countdown> createState() => _CountdownState();
}

class _CountdownState extends State<_Countdown> {
  late DateTime _closesAt;
  Timer? _timer;

  @override
  void initState() {
    super.initState();
    _reset();
  }

  @override
  void didUpdateWidget(_Countdown old) {
    super.didUpdateWidget(old);
    if (old.seconds != widget.seconds) _reset();
  }

  void _reset() {
    _closesAt = DateTime.now().add(Duration(seconds: widget.seconds));
    _timer?.cancel();
    _timer = Timer.periodic(const Duration(seconds: 1), (_) => setState(() {}));
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final left = _closesAt.difference(DateTime.now());
    // Round up: "0:00" only once it has closed.
    final seconds = left.isNegative ? 0 : (left.inMilliseconds / 1000).ceil();
    final text =
        '${seconds ~/ 60}:${(seconds % 60).toString().padLeft(2, '0')}';
    return Text(
      'Closes in $text',
      style: Theme.of(context).textTheme.bodySmall,
    );
  }
}

/// How far the first card reaches up into the band.
const _overlap = 40.0;

/// The top of the window: the twins' dots on the band, how far apart telling
/// how the link is, and that said in a sentence. Like the phone's home.
class _Band extends StatelessWidget {
  const _Band({
    required this.dots,
    required this.title,
    this.detail,
    this.top,
    this.menu,
    this.action,
    this.overlap = false,
  });

  final TawamMarkState dots;
  final String title;
  final String? detail;

  /// Above the dots: the phone switcher.
  final Widget? top;

  /// At the band's top corner: the phone's menu.
  final Widget? menu;

  /// Under the sentence: a button.
  final Widget? action;

  /// Leave room for a card across the bottom edge.
  final bool overlap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final away = dots == TawamMarkState.offline;
    final foreground = BandColors.of(context, away: away).foreground;
    return PairBand(
      away: away,
      padding: EdgeInsets.fromLTRB(
        Space.xl,
        MediaQuery.paddingOf(context).top,
        Space.xl,
        Space.xxl + (overlap ? _overlap : 0),
      ),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: contentWidth),
          child: Stack(
            children: [
              Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (top != null) Center(child: top),
                  // Room for the dots' rings, above and below.
                  const SizedBox(height: Space.xxl),
                  Center(child: TwinDots(state: dots, size: 52)),
                  const SizedBox(height: Space.xxl),
                  Text(
                    title,
                    key: const Key('band-title'),
                    textAlign: TextAlign.center,
                    style: theme.textTheme.headlineMedium?.copyWith(
                      color: foreground,
                    ),
                  ),
                  if (detail != null) ...[
                    const SizedBox(height: Space.s),
                    Center(
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(maxWidth: 460),
                        child: Text(
                          detail!,
                          textAlign: TextAlign.center,
                          style: theme.textTheme.bodyLarge?.copyWith(
                            color: foreground.withValues(alpha: 0.8),
                          ),
                        ),
                      ),
                    ),
                  ],
                  if (action != null) ...[
                    const SizedBox(height: Space.xl),
                    Center(child: action),
                  ],
                ],
              ),
              if (menu != null)
                PositionedDirectional(top: 0, end: 0, child: menu!),
            ],
          ),
        ),
      ),
    );
  }
}

/// The band for a paired phone: the switcher when there are several, and its
/// menu (rename, unpair).
class _PhoneBand extends StatelessWidget {
  const _PhoneBand({
    required this.phone,
    required this.phones,
    required this.onPick,
  });

  final PairedPhone phone;
  final List<PairedPhone> phones;
  final ValueChanged<String> onPick;

  @override
  Widget build(BuildContext context) {
    final band = BandColors.of(context, away: !phone.connected);
    // "Last together 5 min ago" ages while the state stays the same.
    return Refreshing(
      builder: (context) => _Band(
        dots: phone.connected
            ? TawamMarkState.connected
            : TawamMarkState.offline,
        title: phone.connected
            ? 'Together with ${phone.name}'
            : '${phone.name} is away',
        detail: _detail(),
        overlap: true,
        top: phones.length < 2
            ? null
            : _Switcher(phones: phones, picked: phone.id, onPick: onPick),
        menu: PopupMenuButton<void Function(BuildContext)>(
          key: Key('phone-menu-${phone.id}'),
          tooltip: 'More',
          iconColor: band.foreground,
          icon: const Icon(Icons.more_horiz_rounded),
          onSelected: (action) => action(context),
          itemBuilder: (_) => [
            PopupMenuItem(
              key: Key('rename-${phone.id}'),
              value: (context) => _rename(context, phone),
              child: const ListTile(
                leading: Icon(Icons.edit_rounded),
                title: Text('Rename'),
              ),
            ),
            PopupMenuItem(
              key: Key('unpair-${phone.id}'),
              value: (context) => _confirmUnpair(context, phone),
              child: const ListTile(
                leading: Icon(Icons.link_off_rounded),
                title: Text('Unpair'),
              ),
            ),
          ],
        ),
      ),
    );
  }

  String _detail() {
    if (phone.connected) {
      const drop = 'Drop files on this window to send them.';
      final battery = phone.battery;
      if (battery == null) return drop;
      return '$battery %${phone.charging ? ', charging' : ''}. $drop';
    }
    final seen = phone.lastSeenMs;
    if (seen == null) {
      return 'Tawam connects when it’s on the same network as this desktop.';
    }
    return 'Last together '
        '${timeAgo(DateTime.fromMillisecondsSinceEpoch(seen))}. Tawam '
        'connects when it’s back on the same network.';
  }

  static Future<void> _rename(BuildContext context, PairedPhone phone) async {
    final name = await showDialog<String>(
      context: context,
      builder: (_) => _RenameDialog(name: phone.name),
    );
    if (name != null && name != phone.name && context.mounted) {
      await _run(context, () => renamePhone(id: phone.id, name: name));
    }
  }

  static Future<void> _confirmUnpair(
    BuildContext context,
    PairedPhone phone,
  ) async {
    final yes = await confirmUnpair(context, phone.name);
    if (yes && context.mounted) {
      await _run(context, () => unpairPhone(id: phone.id));
    }
  }
}

/// Picks which phone the window shows, like a segmented control: the
/// chosen one lifted out in the band's foreground.
class _Switcher extends StatelessWidget {
  const _Switcher({
    required this.phones,
    required this.picked,
    required this.onPick,
  });

  final List<PairedPhone> phones;
  final String picked;
  final ValueChanged<String> onPick;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final status = TawamStatusColors.of(context);
    final picked = phones.firstWhere((p) => p.id == this.picked);
    final band = BandColors.of(context, away: !picked.connected);
    return Container(
      padding: const EdgeInsets.all(3),
      decoration: ShapeDecoration(
        color: band.foreground.withValues(alpha: 0.14),
        shape: const StadiumBorder(),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final phone in phones)
            _segment(theme, status, band, phone, phone.id == this.picked),
        ],
      ),
    );
  }

  Widget _segment(
    ThemeData theme,
    TawamStatusColors status,
    BandColors band,
    PairedPhone phone,
    bool chosen,
  ) {
    return Pressable(
      child: GestureDetector(
        key: Key('pick-${phone.id}'),
        onTap: () => onPick(phone.id),
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 220),
          curve: Curves.easeOutCubic,
          padding: const EdgeInsets.symmetric(
            horizontal: Space.l,
            vertical: Space.s,
          ),
          decoration: ShapeDecoration(
            color: chosen ? band.foreground : Colors.transparent,
            shape: const StadiumBorder(),
          ),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              StatusDot(
                color: phone.connected
                    ? status.connected
                    : (chosen
                          ? status.offline
                          : band.foreground.withValues(alpha: 0.5)),
              ),
              const SizedBox(width: Space.s),
              Text(
                phone.name,
                style: theme.textTheme.labelLarge?.copyWith(
                  color: chosen ? band.background : band.foreground,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// What to do with the phone the band shows: tiles across the band's edge,
/// like the phone's send tiles.
class _PhoneActions extends StatelessWidget {
  const _PhoneActions({
    super.key,
    required this.phone,
    required this.mirror,
    required this.camera,
  });

  final PairedPhone phone;

  /// The screen and camera sessions, to show one running for this phone.
  final MirrorState mirror;
  final MirrorState camera;

  bool _live(MirrorState media) =>
      media.phoneId == phone.id &&
      (media.state == 'running' || media.state == 'asking');

  @override
  Widget build(BuildContext context) {
    final connected = phone.connected;
    final later = connected ? '' : ' (when it connects)';
    final queued = connected ? '' : ' (it goes when it connects)';
    final tiles = [
      _ActionTile(
        key: Key('send-files-${phone.id}'),
        icon: Icons.upload_file_rounded,
        title: 'Send files',
        detail: connected ? 'Pick or drop' : 'Goes when back',
        tooltip: 'Pick files to send$queued',
        onPressed: () => _run(context, () => pickAndSendFiles(id: phone.id)),
      ),
      _ActionTile(
        key: Key('send-link-${phone.id}'),
        icon: Icons.link_rounded,
        title: 'Send a link',
        detail: 'Opens on phone',
        tooltip: 'Open a link on the phone$queued',
        onPressed: () => _sendLink(context),
      ),
      _ActionTile(
        key: Key('call-${phone.id}'),
        icon: Icons.dialpad_rounded,
        title: 'Call',
        detail: 'Dial on phone',
        tooltip: 'Send a number to call from the phone$queued',
        onPressed: () => _call(context),
      ),
      _ActionTile(
        key: Key('send-clipboard-${phone.id}'),
        icon: Icons.content_paste_go_rounded,
        title: 'Clipboard',
        detail: 'What you copied',
        tooltip: 'Send what you copied here$later',
        onPressed: connected ? () => _sendClipboard(context) : null,
      ),
      if (phone.canMirror)
        _ActionTile(
          key: Key('mirror-${phone.id}'),
          icon: Icons.screen_share_rounded,
          title: _live(mirror) ? 'Screen open' : 'Show screen',
          detail: 'In a window',
          tooltip: 'Show its screen in a window$later',
          active: _live(mirror),
          onPressed: connected
              ? () => _run(context, () => openMirror(id: phone.id))
              : null,
        ),
      if (phone.canWebcam)
        _ActionTile(
          key: Key('camera-${phone.id}'),
          icon: Icons.videocam_rounded,
          title: _live(camera) ? 'Camera on' : 'Webcam',
          detail: 'For video calls',
          tooltip: 'Use its camera as a webcam$later',
          active: _live(camera),
          onPressed: connected
              ? () => _run(context, () => openCamera(id: phone.id))
              : null,
        ),
    ];
    return LayoutBuilder(
      builder: (context, constraints) {
        // One row when there's room, else two.
        final columns = constraints.maxWidth >= 720
            ? tiles.length
            : (tiles.length / 2).ceil();
        final width =
            (constraints.maxWidth - Space.m * (columns - 1)) / columns;
        return Wrap(
          spacing: Space.m,
          runSpacing: Space.m,
          children: [
            for (final tile in tiles)
              SizedBox(width: width, height: 132, child: tile),
          ],
        );
      },
    );
  }

  Future<void> _sendClipboard(BuildContext context) async {
    // A second press says how that one went, not the first.
    final messenger = ScaffoldMessenger.of(context)..removeCurrentSnackBar();
    try {
      await sendClipboardToPhone(id: phone.id);
      messenger.showSnackBar(
        SnackBar(content: Text('Sent your clipboard to ${phone.name}')),
      );
    } on AnyhowException catch (e) {
      messenger.showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  Future<void> _call(BuildContext context) async {
    final messenger = ScaffoldMessenger.of(context);
    final sent = await showDialog<bool>(
      context: context,
      builder: (_) => CallDialog(phones: [phone], id: phone.id),
    );
    if (sent == true) {
      messenger.showSnackBar(
        SnackBar(
          content: Text(
            phone.connected
                ? 'Sent to ${phone.name}: tap Call there'
                : '${phone.name} gets it when it connects',
          ),
        ),
      );
    }
  }

  Future<void> _sendLink(BuildContext context) async {
    final messenger = ScaffoldMessenger.of(context);
    final sent = await showDialog<bool>(
      context: context,
      builder: (_) => SendLinkDialog(id: phone.id, phone: phone.name),
    );
    if (sent == true) {
      messenger.showSnackBar(
        SnackBar(
          content: Text(
            phone.connected
                ? 'Sent to ${phone.name}'
                : '${phone.name} gets it when it connects',
          ),
        ),
      );
    }
  }
}

/// One thing to do with the phone: an icon in a tinted square, a name and a
/// line under it. Mint while its session runs; faded while it can't be used.
class _ActionTile extends StatelessWidget {
  const _ActionTile({
    super.key,
    required this.icon,
    required this.title,
    required this.detail,
    required this.tooltip,
    required this.onPressed,
    this.active = false,
  });

  final IconData icon;
  final String title;
  final String detail;
  final String tooltip;
  final VoidCallback? onPressed;
  final bool active;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final enabled = onPressed != null;
    return Tooltip(
      message: tooltip,
      child: Pressable(
        enabled: enabled,
        child: AnimatedOpacity(
          opacity: enabled ? 1 : 0.5,
          duration: const Duration(milliseconds: 200),
          child: Card(
            margin: EdgeInsets.zero,
            color: active ? scheme.secondaryContainer : null,
            child: InkWell(
              onTap: onPressed,
              child: Padding(
                padding: const EdgeInsets.all(Space.l),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Container(
                      width: 40,
                      height: 40,
                      decoration: ShapeDecoration(
                        color: active
                            ? scheme.secondary
                            : scheme.primaryContainer,
                        shape: RoundedSuperellipseBorder(
                          borderRadius: BorderRadius.circular(Corners.small),
                        ),
                      ),
                      child: Icon(
                        icon,
                        color: active
                            ? scheme.onSecondary
                            : scheme.onPrimaryContainer,
                      ),
                    ),
                    const Spacer(),
                    Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.titleSmall,
                    ),
                    const SizedBox(height: 2),
                    Text(
                      detail,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.bodySmall?.copyWith(
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// A newly paired phone: the user checks its ID, may name it, then allows it.
class _ConfirmCard extends StatefulWidget {
  const _ConfirmCard({required this.phone});

  final PairedPhone phone;

  @override
  State<_ConfirmCard> createState() => _ConfirmCardState();
}

class _ConfirmCardState extends State<_ConfirmCard> {
  late final _name = TextEditingController(text: widget.phone.name);

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  Future<void> _allow() async {
    final phone = widget.phone;
    final name = _name.text.trim();
    await _run(context, () async {
      if (name.isNotEmpty && name != phone.name) {
        await renamePhone(id: phone.id, name: name);
      }
      await confirmPhone(id: phone.id);
    });
  }

  @override
  Widget build(BuildContext context) {
    final phone = widget.phone;
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final attention = TawamStatusColors.of(context).attention;
    return Card(
      key: Key('confirm-${phone.id}'),
      shape: RoundedSuperellipseBorder(
        borderRadius: BorderRadius.circular(Corners.card),
        side: BorderSide(color: attention, width: 1.5),
      ),
      child: Padding(
        padding: const EdgeInsets.all(Space.l),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(Icons.phonelink_lock_rounded, color: attention),
                const SizedBox(width: Space.m),
                Expanded(
                  child: Text(
                    '${phone.name} wants to connect',
                    style: theme.textTheme.titleMedium,
                  ),
                ),
              ],
            ),
            const SizedBox(height: Space.m),
            Text(
              'Check that your phone shows this ID:',
              style: theme.textTheme.bodyMedium?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: Space.xs),
            // On its own line: it mustn't wrap at a hyphen.
            SelectableText(
              phone.shortId,
              style: theme.textTheme.titleMedium?.copyWith(
                fontFeatures: const [FontFeature.tabularFigures()],
                letterSpacing: 1,
              ),
            ),
            const SizedBox(height: Space.l),
            TextField(
              key: const Key('confirm-name'),
              controller: _name,
              maxLength: 64,
              decoration: const InputDecoration(
                labelText: 'Name on this computer',
                counterText: '',
              ),
              onSubmitted: (_) => _allow(),
            ),
            const SizedBox(height: Space.m),
            Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                TextButton(
                  key: const Key('reject'),
                  onPressed: () =>
                      _run(context, () => unpairPhone(id: phone.id)),
                  child: const Text('Reject'),
                ),
                const SizedBox(width: Space.s),
                FilledButton(
                  key: const Key('confirm'),
                  onPressed: _allow,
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

class _RenameDialog extends StatefulWidget {
  const _RenameDialog({required this.name});

  final String name;

  @override
  State<_RenameDialog> createState() => _RenameDialogState();
}

class _RenameDialogState extends State<_RenameDialog> {
  late final _name = TextEditingController(
    text: widget.name,
  )..selection = TextSelection(baseOffset: 0, extentOffset: widget.name.length);

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  void _save() {
    final name = _name.text.trim();
    if (name.isNotEmpty) Navigator.pop(context, name);
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Rename phone'),
      content: TextField(
        key: const Key('rename-name'),
        controller: _name,
        autofocus: true,
        maxLength: 64,
        decoration: const InputDecoration(counterText: ''),
        onSubmitted: (_) => _save(),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('rename-save'),
          onPressed: _save,
          child: const Text('Save'),
        ),
      ],
    );
  }
}
