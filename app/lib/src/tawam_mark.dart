import 'dart:math' as math;

import 'package:flutter/material.dart';

import 'brand.dart';

/// What the mark is showing. Every motion carries a meaning, so the mark doubles as the
/// connection-health indicator (see docs/brand.md, "Motion").
enum TawamMarkState {
  /// Still. The default when nothing is happening.
  idle,

  /// Looking for the other device: the dots hop in turn.
  searching,

  /// Just connected: the dots slide together, touch, and settle back. Plays once each
  /// time the state becomes [connected], then stays still.
  connected,

  /// The other device is away: the second dot fades to a hollow ring.
  offline,
}

/// The Tawam mark: the bowl and two dots of the letter ت. The dots are the twins.
///
/// Respects the platform's reduce-motion setting: with animations disabled the mark
/// jumps straight to each state's resting look.
class TawamMark extends StatefulWidget {
  const TawamMark({
    super.key,
    this.size = 64,
    this.state = TawamMarkState.idle,
    this.animateIn = false,
    this.onBand = false,
  });

  final double size;
  final TawamMarkState state;

  /// Drawn on the band (or Tawam blue): a white bowl and mint second dot,
  /// like the app icon; sky and mint on the dark band.
  final bool onBand;

  /// Draw the bowl in and drop the dots on first build (app launch, empty states).
  final bool animateIn;

  @override
  State<TawamMark> createState() => _TawamMarkState();
}

class _TawamMarkState extends State<TawamMark> with TickerProviderStateMixin {
  late final _intro = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 1100),
  );
  late final _hop = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 1100),
  );
  late final _meet = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 700),
  );
  late final _away = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 300),
  );

  bool _reduceMotion = false;
  bool _started = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _reduceMotion = MediaQuery.maybeDisableAnimationsOf(context) ?? false;
    if (!_started) {
      _started = true;
      if (widget.animateIn && !_reduceMotion) {
        _intro.forward();
      } else {
        _intro.value = 1;
      }
      _enter(widget.state, initial: true);
    }
  }

  @override
  void didUpdateWidget(TawamMark old) {
    super.didUpdateWidget(old);
    if (old.state != widget.state) {
      _leave(old.state);
      _enter(widget.state, initial: false);
    }
  }

  void _enter(TawamMarkState state, {required bool initial}) {
    switch (state) {
      case TawamMarkState.idle:
        break;
      case TawamMarkState.searching:
        if (!_reduceMotion) _hop.repeat();
      case TawamMarkState.connected:
        // On first build the dots are already together in spirit; only celebrate a change.
        if (!_reduceMotion && !initial) _meet.forward(from: 0);
      case TawamMarkState.offline:
        if (_reduceMotion || initial) {
          _away.value = 1;
        } else {
          _away.forward();
        }
    }
  }

  void _leave(TawamMarkState state) {
    switch (state) {
      case TawamMarkState.searching:
        // Finish the current hop instead of freezing a dot mid-air.
        if (_hop.isAnimating) {
          _hop
            ..stop()
            ..forward();
        }
      case TawamMarkState.offline:
        if (_reduceMotion) {
          _away.value = 0;
        } else {
          _away.reverse();
        }
      case TawamMarkState.idle:
      case TawamMarkState.connected:
        break;
    }
  }

  @override
  void dispose() {
    _intro.dispose();
    _hop.dispose();
    _meet.dispose();
    _away.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final dark = Theme.of(context).brightness == Brightness.dark;
    return Semantics(
      label: 'Tawam',
      child: AnimatedBuilder(
        animation: Listenable.merge([_intro, _hop, _meet, _away]),
        builder: (context, _) => CustomPaint(
          size: Size.square(widget.size),
          painter: _MarkPainter(
            frame: _MarkFrame.at(
              intro: _intro.value,
              hop: _hop.value,
              meet: _meet.value,
              away: _away.value,
            ),
            bowl: dark
                ? TawamColors.sky
                : (widget.onBand ? Colors.white : TawamColors.blue),
            secondDot: dark || widget.onBand
                ? TawamColors.mint
                : TawamColors.mintDeep,
            awayColor: widget.onBand
                ? Colors.white.withValues(alpha: 0.7)
                : scheme.outline,
          ),
        ),
      ),
    );
  }
}

/// Everything the painter needs for one frame, derived from the controllers.
class _MarkFrame {
  const _MarkFrame({
    required this.bowlProgress,
    required this.dot1Scale,
    required this.dot2Scale,
    required this.dot1Dy,
    required this.dot2Dy,
    required this.squeeze,
    required this.away,
  });

  factory _MarkFrame.at({
    required double intro,
    required double hop,
    required double meet,
    required double away,
  }) {
    double interval(double begin, double end, Curve curve) =>
        curve.transform(((intro - begin) / (end - begin)).clamp(0.0, 1.0));

    // Intro: bowl draws in, then each dot drops in with a small overshoot.
    final bowl = interval(0, 0.55, Curves.easeOutCubic);
    final drop1 = interval(0.4, 0.75, Curves.easeOutBack);
    final drop2 = interval(0.55, 0.9, Curves.easeOutBack);

    // Searching: dot 1 hops in the first part of the cycle, dot 2 overlapping after it.
    // Hops fade in at the end of the intro so a dot never hops while still dropping.
    final hopAmount = interval(0.9, 1, Curves.linear);
    double hopAt(double start) {
      final t = (hop - start) / 0.4;
      return t <= 0 || t >= 1 ? 0 : -7 * hopAmount * math.sin(math.pi * t);
    }

    return _MarkFrame(
      bowlProgress: bowl,
      dot1Scale: drop1,
      dot2Scale: drop2,
      dot1Dy: -(1 - drop1) * 14 + hopAt(0),
      dot2Dy: -(1 - drop2) * 14 + hopAt(0.3),
      // Connected: dots move 2 units each toward the middle (the 4-unit gap closes).
      squeeze: math.sin(math.pi * meet),
      away: Curves.easeInOut.transform(away),
    );
  }

  final double bowlProgress;
  final double dot1Scale;
  final double dot2Scale;
  final double dot1Dy;
  final double dot2Dy;
  final double squeeze;
  final double away;

  @override
  bool operator ==(Object other) =>
      other is _MarkFrame &&
      other.bowlProgress == bowlProgress &&
      other.dot1Scale == dot1Scale &&
      other.dot2Scale == dot2Scale &&
      other.dot1Dy == dot1Dy &&
      other.dot2Dy == dot2Dy &&
      other.squeeze == squeeze &&
      other.away == away;

  @override
  int get hashCode => Object.hash(
    bowlProgress,
    dot1Scale,
    dot2Scale,
    dot1Dy,
    dot2Dy,
    squeeze,
    away,
  );
}

class _MarkPainter extends CustomPainter {
  _MarkPainter({
    required this.frame,
    required this.bowl,
    required this.secondDot,
    required this.awayColor,
  });

  // Same geometry as scripts/brand.py, in a 100x100 box.
  static final _bowlPath = Path()
    ..moveTo(10, 49)
    ..quadraticBezierTo(12, 71, 44, 71)
    ..lineTo(62, 71)
    ..quadraticBezierTo(88, 71, 90, 33);
  static const _dot1 = Offset(39, 33);
  static const _dot2 = Offset(61, 33);
  static const _dotRadius = 9.0;

  final _MarkFrame frame;
  final Color bowl;
  final Color secondDot;
  final Color awayColor;

  @override
  void paint(Canvas canvas, Size size) {
    canvas.scale(size.width / 100, size.height / 100);

    if (frame.bowlProgress > 0) {
      final metric = _bowlPath.computeMetrics().first;
      canvas.drawPath(
        metric.extractPath(0, metric.length * frame.bowlProgress),
        Paint()
          ..color = bowl
          ..style = PaintingStyle.stroke
          ..strokeWidth = 11
          ..strokeCap = StrokeCap.round
          ..strokeJoin = StrokeJoin.round,
      );
    }

    final pull = 2 * frame.squeeze;
    final grow = 1 + 0.08 * frame.squeeze;
    final r1 = _dotRadius * frame.dot1Scale * grow;
    final r2 = _dotRadius * frame.dot2Scale * grow;
    final c1 = _dot1.translate(pull, frame.dot1Dy);
    final c2 = _dot2.translate(-pull, frame.dot2Dy);

    if (r1 > 0) canvas.drawCircle(c1, r1, Paint()..color = bowl);
    if (r2 > 0) {
      // Offline: the filled twin fades out while a hollow ring fades in.
      final away = frame.away;
      if (away < 1) {
        canvas.drawCircle(
          c2,
          r2,
          Paint()..color = secondDot.withValues(alpha: 1 - away),
        );
      }
      if (away > 0) {
        canvas.drawCircle(
          c2,
          r2 - 1.5,
          Paint()
            ..color = awayColor.withValues(alpha: away)
            ..style = PaintingStyle.stroke
            ..strokeWidth = 3,
        );
      }
    }
  }

  @override
  bool shouldRepaint(_MarkPainter old) =>
      old.frame != frame ||
      old.bowl != bowl ||
      old.secondDot != secondDot ||
      old.awayColor != awayColor;
}
