import 'dart:async';

import 'package:flutter/material.dart';
import 'package:tawam/src/rust/api/desktop.dart';

/// How well the mirrored screen's video keeps up: from how much later than
/// the quickest frames the latest came. The phone lowers its bitrate past
/// [fair]'s limit (core/src/media.rs, `RateControl`).
enum NetworkHealth {
  good('good', Icons.signal_cellular_alt_rounded, Color(0xFF7FE0B0)),
  fair('fair', Icons.signal_cellular_alt_2_bar_rounded, Color(0xFFFFD479)),
  poor('poor', Icons.signal_cellular_alt_1_bar_rounded, Color(0xFFFF9C92));

  const NetworkHealth(this.word, this.icon, this.color);

  final String word;
  final IconData icon;

  /// On the badge's black, whatever the theme.
  final Color color;

  static NetworkHealth of(MirrorStats stats) => switch (stats.lateMs) {
    < 40 => good,
    <= 80 => fair,
    _ => poor,
  };
}

/// A badge over the mirrored screen: frames a second, speed, and how the
/// network does, once a second. A click shrinks it to its icon, or back.
class MirrorHealth extends StatefulWidget {
  const MirrorHealth({super.key, this.stats = mirrorStats});

  /// Reads tawamd's numbers; tests replace it.
  final Future<MirrorStats> Function() stats;

  @override
  State<MirrorHealth> createState() => _MirrorHealthState();
}

class _MirrorHealthState extends State<MirrorHealth> {
  late final Timer _timer;
  MirrorStats? _stats;
  var _small = false;

  @override
  void initState() {
    super.initState();
    _timer = Timer.periodic(const Duration(seconds: 1), (_) => _read());
  }

  @override
  void dispose() {
    _timer.cancel();
    super.dispose();
  }

  Future<void> _read() async {
    MirrorStats? stats;
    try {
      stats = await widget.stats();
    } on Object {
      // An older tawamd, or it's away: no badge.
    }
    if (mounted && stats != _stats) setState(() => _stats = stats);
  }

  @override
  Widget build(BuildContext context) {
    final stats = _stats;
    if (stats == null || stats.fps == 0) return const SizedBox.shrink();
    final health = NetworkHealth.of(stats);
    final speed = (stats.kbps / 1000).toStringAsFixed(1);
    return Tooltip(
      message:
          'Network: ${health.word}\n'
          '${stats.fps} frames a second, $speed Mb/s\n'
          '${health == NetworkHealth.good ? 'The picture keeps up' : 'The picture is ${stats.lateMs} ms behind; the phone adjusts its quality'}\n'
          'A still screen sends fewer frames',
      child: Material(
        color: Colors.black.withValues(alpha: 0.6),
        borderRadius: BorderRadius.circular(12),
        child: InkWell(
          key: const Key('mirror-health'),
          canRequestFocus: false,
          borderRadius: BorderRadius.circular(12),
          onTap: () => setState(() => _small = !_small),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  health.icon,
                  size: 16,
                  color: health.color,
                  semanticLabel: 'Network ${health.word}',
                ),
                if (!_small) ...[
                  const SizedBox(width: 6),
                  Text(
                    '${stats.fps} fps · $speed Mb/s',
                    style: Theme.of(context).textTheme.labelSmall?.copyWith(
                      color: Colors.white,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}
