import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/tawam_mark.dart';

/// The colors of the band a pair's dots live on: Tawam blue in light mode,
/// a raised ink in dark. The phone is the blue (here white or sky) dot, the
/// desktop the mint one, on both apps.
@immutable
class BandColors {
  const BandColors._({
    required this.background,
    required this.foreground,
    required this.phone,
    required this.desktop,
  });

  final Color background;
  final Color foreground;
  final Color phone;
  final Color desktop;

  /// The band's colors; [away] mutes them, so blue means the twins are
  /// together.
  static BandColors of(BuildContext context, {bool away = false}) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    return switch ((dark, away)) {
      (false, false) => const BandColors._(
        background: TawamColors.blue,
        foreground: Colors.white,
        phone: Colors.white,
        desktop: TawamColors.mint,
      ),
      (false, true) => const BandColors._(
        background: Color(0xFF55657F),
        foreground: Colors.white,
        phone: Colors.white,
        desktop: TawamColors.mint,
      ),
      (true, false) => const BandColors._(
        background: Color(0xFF0F2E57),
        foreground: Color(0xFFE8EEF8),
        phone: TawamColors.sky,
        desktop: TawamColors.mint,
      ),
      (true, true) => const BandColors._(
        background: Color(0xFF14243C),
        foreground: Color(0xFFE8EEF8),
        phone: TawamColors.sky,
        desktop: TawamColors.mint,
      ),
    };
  }
}

/// [child] on the band's color, with text and icons in its foreground.
class PairBand extends StatelessWidget {
  const PairBand({
    super.key,
    required this.child,
    this.padding = EdgeInsets.zero,
    this.borderRadius,
    this.away = false,
  });

  /// The other device is away: muted colors.
  final bool away;

  final Widget child;
  final EdgeInsetsGeometry padding;
  final BorderRadiusGeometry? borderRadius;

  @override
  Widget build(BuildContext context) {
    final colors = BandColors.of(context, away: away);
    final theme = Theme.of(context);
    return Container(
      padding: padding,
      decoration: BoxDecoration(
        // Lit faintly from above, like a sheet of colored glass.
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: [
            Color.lerp(colors.background, Colors.white, 0.09)!,
            colors.background,
          ],
        ),
        borderRadius: borderRadius,
      ),
      child: IconTheme.merge(
        data: IconThemeData(color: colors.foreground),
        child: DefaultTextStyle.merge(
          style: TextStyle(color: colors.foreground),
          child: Theme(
            data: theme.copyWith(
              textButtonTheme: TextButtonThemeData(
                style: TextButton.styleFrom(
                  foregroundColor: colors.foreground,
                  textStyle: theme.textTheme.labelLarge,
                ),
              ),
              iconButtonTheme: IconButtonThemeData(
                style: IconButton.styleFrom(foregroundColor: colors.foreground),
              ),
            ),
            child: child,
          ),
        ),
      ),
    );
  }
}

/// The mark's two dots, big and alive: the phone and the desktop. How far
/// apart they are is how the link is:
///
/// - together: side by side, breathing slowly in step;
/// - searching: apart, the phone's dot leaning toward the other;
/// - offline: far apart, dim and still.
///
/// Going together they glide in and nudge each other: the one bold motion in
/// the app. Respects reduce-motion, which keeps each state's resting look.
class TwinDots extends StatefulWidget {
  const TwinDots({super.key, required this.state, this.size = 44});

  final TawamMarkState state;

  /// Each dot's diameter.
  final double size;

  /// Off in widget tests, whose pumpAndSettle would wait forever on a loop.
  @visibleForTesting
  static var loop = true;

  @override
  State<TwinDots> createState() => _TwinDotsState();
}

/// Where the dots rest in a state: the gap between them (in dot sizes) and
/// each one's opacity.
typedef _Pose = ({double gap, double phone, double desktop});

_Pose _poseOf(TawamMarkState state) => switch (state) {
  TawamMarkState.connected => (gap: 0.14, phone: 1, desktop: 1),
  TawamMarkState.searching => (gap: 1.5, phone: 1, desktop: 0.55),
  TawamMarkState.offline => (gap: 2.6, phone: 0.55, desktop: 0.45),
  TawamMarkState.idle => (gap: 1.5, phone: 0.8, desktop: 0.8),
};

class _TwinDotsState extends State<TwinDots>
    with SingleTickerProviderStateMixin {
  late final _loop = AnimationController(vsync: this);

  bool get _still => !TwinDots.loop || MediaQuery.disableAnimationsOf(context);

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _syncLoop();
  }

  @override
  void didUpdateWidget(TwinDots old) {
    super.didUpdateWidget(old);
    if (old.state != widget.state) _syncLoop();
  }

  void _syncLoop() {
    final period = switch (widget.state) {
      TawamMarkState.connected => const Duration(milliseconds: 4200),
      TawamMarkState.searching => const Duration(milliseconds: 1600),
      _ => null,
    };
    if (period == null || _still) {
      _loop.stop();
      _loop.value = 0;
      return;
    }
    _loop.duration = period;
    if (!_loop.isAnimating) _loop.repeat();
  }

  @override
  void dispose() {
    _loop.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final colors = BandColors.of(
      context,
      away: widget.state == TawamMarkState.offline,
    );
    final pose = _poseOf(widget.state);
    final together = widget.state == TawamMarkState.connected;
    final size = widget.size;
    return Semantics(
      label: switch (widget.state) {
        TawamMarkState.connected => 'Together',
        TawamMarkState.searching => 'Looking',
        TawamMarkState.offline => 'Away',
        TawamMarkState.idle => null,
      },
      child: TweenAnimationBuilder<_Pose>(
        tween: _PoseTween(end: pose),
        duration: _still ? Duration.zero : const Duration(milliseconds: 900),
        // Meeting overshoots a little: the dots bump, then settle.
        curve: together ? Curves.easeOutBack : Curves.easeInOutCubic,
        builder: (context, pose, _) => AnimatedBuilder(
          animation: _loop,
          builder: (context, _) => CustomPaint(
            size: Size(size * 4.8, size * 1.2),
            painter: _DotsPainter(
              size: size,
              pose: pose,
              wave: _loop.value,
              state: widget.state,
              phone: colors.phone,
              desktop: colors.desktop,
            ),
          ),
        ),
      ),
    );
  }
}

class _PoseTween extends Tween<_Pose> {
  _PoseTween({required super.end}) : super(begin: end);

  @override
  _Pose lerp(double t) {
    final a = begin!, b = end!;
    double at(double x, double y) => x + (y - x) * t;
    return (
      gap: at(a.gap, b.gap),
      phone: at(a.phone, b.phone).clamp(0, 1),
      desktop: at(a.desktop, b.desktop).clamp(0, 1),
    );
  }
}

class _DotsPainter extends CustomPainter {
  _DotsPainter({
    required this.size,
    required this.pose,
    required this.wave,
    required this.state,
    required this.phone,
    required this.desktop,
  });

  final double size;
  final _Pose pose;

  /// Where in its loop the motion is, 0 to 1.
  final double wave;
  final TawamMarkState state;
  final Color phone;
  final Color desktop;

  @override
  void paint(Canvas canvas, Size area) {
    final center = area.center(Offset.zero);
    final radius = size / 2;
    final swing = (1 - math.cos(wave * 2 * math.pi)) / 2; // 0 → 1 → 0
    var lean = 0.0;
    var breath = 1.0;
    if (state == TawamMarkState.connected) {
      breath = 1 + 0.06 * swing;
    } else if (state == TawamMarkState.searching) {
      lean = size * 0.4 * Curves.easeInOut.transform(swing);
    }
    final half = pose.gap * size / 2 + radius;
    final left = center.translate(-half + lean, 0);
    final right = center.translate(half, 0);
    if (state == TawamMarkState.connected) {
      // A soft glow around the pair, breathing with it.
      canvas.drawRRect(
        RRect.fromLTRBR(
          left.dx - radius * 1.3,
          center.dy - radius * 1.3,
          right.dx + radius * 1.3,
          center.dy + radius * 1.3,
          Radius.circular(radius * 1.3),
        ),
        Paint()
          ..color = desktop.withValues(alpha: 0.10 + 0.08 * swing)
          ..maskFilter = MaskFilter.blur(BlurStyle.normal, radius * 0.7),
      );
    } else if (state == TawamMarkState.searching) {
      // Rings going out from the phone, calling for the other, the way
      // AirDrop looks for nearby devices.
      for (final start in const [0.0, 0.5]) {
        final t = (wave + start) % 1;
        canvas.drawCircle(
          left,
          radius * (1 + 1.6 * Curves.easeOut.transform(t)),
          Paint()
            ..style = PaintingStyle.stroke
            ..strokeWidth = math.max(1, size / 30)
            ..color = phone.withValues(alpha: 0.5 * (1 - t) * pose.phone),
        );
      }
    }
    void dot(Offset at, Color color, double opacity) {
      // A soft shadow under each dot lifts it off the band.
      canvas
        ..drawCircle(
          at.translate(0, radius * 0.12),
          radius * breath,
          Paint()
            ..color = const Color(0xFF000000).withValues(alpha: 0.16 * opacity)
            ..maskFilter = MaskFilter.blur(BlurStyle.normal, radius * 0.25),
        )
        ..drawCircle(
          at,
          radius * breath,
          Paint()..color = color.withValues(alpha: color.a * opacity),
        );
    }

    dot(left, phone, pose.phone);
    dot(right, desktop, pose.desktop);
  }

  @override
  bool shouldRepaint(_DotsPainter old) =>
      old.pose != pose ||
      old.wave != wave ||
      old.state != state ||
      old.phone != phone ||
      old.desktop != desktop ||
      old.size != size;
}
