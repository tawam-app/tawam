import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/controls_card.dart';
import 'package:tawam/src/desktop_features.dart';
import 'package:tawam/src/desktop_guard.dart';
import 'package:tawam/src/desktop_status.dart';
import 'package:tawam/src/diagnostics.dart';
import 'package:tawam/src/pair_band.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/settings.dart';
import 'package:tawam/src/tawam_mark.dart';
import 'package:tawam/src/time_ago.dart';
import 'package:tawam/src/ui.dart';

/// Opens one desktop's page. Without [features] it's only the connection and
/// unpairing: Settings shows the switches itself while one desktop is paired.
Future<void> openDesktop(
  BuildContext context,
  DesktopInfo desktop, {
  bool features = true,
}) => Navigator.push(
  context,
  MaterialPageRoute<void>(
    builder: (_) => PhoneDesktopPage(desktopId: desktop.id, features: features),
  ),
);

/// Lock and sleep, or waking it, where both the phone and the desktop can;
/// null if there's nothing to offer.
Widget? powerActions(PairedDesktop desktop) {
  if (!phoneHas(PhoneFeature.desktopPower)) return null;
  final canWake =
      phoneHas(PhoneFeature.wakeDesktop) &&
      desktop.canWake &&
      desktop.link != LinkState.connected;
  if (!desktop.power && !canWake) return null;
  return DesktopPowerActions(
    desktopId: desktop.info.id,
    desktop: desktop.info.name,
    canControl: desktop.power,
    canWake: canWake,
  );
}

/// Everything about one paired desktop: how its link is, locking and waking
/// it, its switches, and unpairing.
class PhoneDesktopPage extends StatelessWidget {
  const PhoneDesktopPage({
    super.key,
    required this.desktopId,
    this.features = true,
  });

  final String desktopId;
  final bool features;

  @override
  Widget build(BuildContext context) => WhilePaired(
    desktopId: desktopId,
    builder: (context, desktop) {
      final info = desktop.info;
      final refused = desktop.link == LinkState.refused;
      final error = Theme.of(context).colorScheme.error;
      final power = features ? powerActions(desktop) : null;
      return Scaffold(
        key: Key('desktop-page-$desktopId'),
        appBar: AppBar(title: Text(info.name, overflow: TextOverflow.ellipsis)),
        body: SafeArea(
          top: false,
          child: SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(
              Space.l,
              Space.s,
              Space.l,
              Space.xl,
            ),
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 560),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    // "Last together 5 min ago" ages while nothing changes.
                    Refreshing(builder: (_) => _StatusBand(desktop)),
                    if (power != null) ...[
                      const SizedBox(height: Space.m),
                      power,
                    ],
                    if (features && phoneFeaturesReady) ...[
                      const SectionHeader('Features'),
                      SettingsGroup(
                        children: desktopFeatureEntries(info, appRules: false),
                      ),
                    ],
                    const SectionHeader('Desktop'),
                    SettingsGroup(
                      children: [
                        ListTile(
                          leading: const Icon(Icons.computer_rounded),
                          title: Text(info.name),
                          subtitle: Text(info.shortId),
                        ),
                        ListTile(
                          key: const Key('settings-diagnostics'),
                          leading: const Icon(Icons.network_check_rounded),
                          title: const Text('Connection check'),
                          subtitle: const Text(
                            'Why isn’t it connecting? Find out what’s wrong',
                          ),
                          onTap: () => openDiagnostics(context, info),
                        ),
                        ListTile(
                          key: const Key('unpair'),
                          leading: Icon(Icons.link_off_rounded, color: error),
                          title: Text(refused ? 'Forget' : 'Unpair'),
                          subtitle: Text(
                            refused
                                ? 'This phone forgets it'
                                : 'Both devices forget each other',
                          ),
                          onTap: () => refused
                              ? forgetDesktop(context, info)
                              : _unpair(context, info),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
    },
  );

  Future<void> _unpair(BuildContext context, DesktopInfo desktop) async {
    if (!await confirmUnpair(context, desktop.name)) return;
    await unpairIfPaired(desktop.id);
  }
}

/// Unpairs, unless the desktop has done it from its side meanwhile.
Future<void> unpairIfPaired(String desktopId) async {
  try {
    if (isPaired(desktopId)) await unpair(desktopId: desktopId);
  } on AnyhowException {
    // Gone between the two: what was asked for.
  }
}

/// Asks, then forgets the desktop that didn't accept this phone.
Future<void> forgetDesktop(BuildContext context, DesktopInfo desktop) async {
  final name = desktop.name;
  final yes = await showDialog<bool>(
    context: context,
    builder: (context) => AlertDialog(
      scrollable: true,
      title: Text('Forget $name?'),
      content: Text('This phone forgets $name. To connect again, pair again.'),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context, false),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('forget-confirm'),
          onPressed: () => Navigator.pop(context, true),
          child: const Text('Forget'),
        ),
      ],
    ),
  );
  if (yes == true) await unpairIfPaired(desktop.id);
}

/// The top of a desktop's page: the twins' dots and the link in words.
class _StatusBand extends StatelessWidget {
  const _StatusBand(this.desktop);

  final PairedDesktop desktop;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final mark = markStateFor(desktop);
    final away = mark == TawamMarkState.offline;
    final foreground = BandColors.of(context, away: away).foreground;
    final (title, detail) = linkWords(desktop);
    return PairBand(
      away: away,
      borderRadius: BorderRadius.circular(Corners.card),
      padding: const EdgeInsets.all(Space.xl),
      child: Column(
        children: [
          FittedBox(
            fit: BoxFit.scaleDown,
            child: TwinDots(state: mark, size: 36),
          ),
          const SizedBox(height: Space.l),
          // Already large: scaled all the way, a long name breaks mid-word.
          MediaQuery.withClampedTextScaling(
            maxScaleFactor: 1.4,
            child: Text(
              title,
              key: const Key('link-title'),
              textAlign: TextAlign.center,
              style: theme.textTheme.titleLarge?.copyWith(color: foreground),
            ),
          ),
          if (detail.isNotEmpty) ...[
            const SizedBox(height: Space.s),
            Text(
              detail,
              key: const Key('link-detail'),
              textAlign: TextAlign.center,
              style: theme.textTheme.bodyMedium?.copyWith(
                color: foreground.withValues(alpha: 0.8),
              ),
            ),
          ],
        ],
      ),
    );
  }
}
