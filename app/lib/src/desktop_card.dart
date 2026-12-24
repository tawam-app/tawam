import 'package:flutter/material.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/desktop_status.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/tawam_mark.dart';

/// One desktop on the home screen, when several are paired: its name and how
/// its link is, in words and an icon. Tapping it opens its page.
class DesktopCard extends StatelessWidget {
  const DesktopCard({super.key, required this.desktop, required this.onTap});

  final PairedDesktop desktop;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final status = TawamStatusColors.of(context);
    final (icon, color, words) = switch (markStateFor(desktop)) {
      _ when desktop.link == LinkState.refused => (
        Icons.block_rounded,
        status.attention,
        'Didn’t accept this phone',
      ),
      TawamMarkState.connected => (
        Icons.check_circle_rounded,
        status.connected,
        'Connected',
      ),
      TawamMarkState.offline => (
        Icons.cloud_off_rounded,
        status.offline,
        'Away',
      ),
      TawamMarkState.searching => (
        Icons.sync_rounded,
        status.searching,
        'Looking…',
      ),
      TawamMarkState.idle => (
        Icons.radio_button_unchecked_rounded,
        status.offline,
        'Not connected',
      ),
    };
    final last = markStateFor(desktop) == TawamMarkState.offline
        ? lastTogether(desktop.lastConnectedMs?.toInt())
        : null;
    return MergeSemantics(
      child: Semantics(
        button: true,
        child: Card(
          margin: const EdgeInsets.only(bottom: Space.s),
          child: InkWell(
            onTap: onTap,
            child: Padding(
              padding: const EdgeInsets.all(Space.l),
              child: Row(
                children: [
                  Icon(icon, color: color),
                  const SizedBox(width: Space.m),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          desktop.info.name,
                          maxLines: 3,
                          overflow: TextOverflow.ellipsis,
                          style: theme.textTheme.titleSmall,
                        ),
                        const SizedBox(height: 2),
                        Text(
                          [words, ?last].join(' · '),
                          style: theme.textTheme.bodySmall?.copyWith(
                            color: theme.colorScheme.onSurfaceVariant,
                          ),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: Space.s),
                  Icon(
                    Icons.chevron_right_rounded,
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
