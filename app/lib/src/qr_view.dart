import 'package:flutter/material.dart';
import 'package:tawam/src/rust/api/qr.dart';

/// A QR code for [data], dark on white in both themes (scanners expect it)
/// with the 4-module quiet zone the standard asks for.
class QrView extends StatelessWidget {
  const QrView({
    super.key,
    required this.data,
    this.size = 200,
    this.label = 'Pairing QR code',
  });

  final String data;
  final double size;

  /// What a screen reader says it is.
  final String label;

  @override
  Widget build(BuildContext context) {
    final QrModules modules;
    try {
      modules = qrModules(text: data);
    } catch (_) {
      return const SizedBox.shrink(); // Too long to encode: the code still works.
    }
    return Semantics(
      label: label,
      image: true,
      child: CustomPaint(size: Size.square(size), painter: _QrPainter(modules)),
    );
  }
}

class _QrPainter extends CustomPainter {
  _QrPainter(this.modules);

  static const _quiet = 4;

  final QrModules modules;

  @override
  void paint(Canvas canvas, Size size) {
    final n = modules.size;
    final module = size.width / (n + 2 * _quiet);
    canvas.drawRect(Offset.zero & size, Paint()..color = Colors.white);
    final dark = Paint()
      ..color = Colors.black
      ..isAntiAlias = false;
    for (var y = 0; y < n; y++) {
      for (var x = 0; x < n; x++) {
        if (!modules.dark[y * n + x]) continue;
        canvas.drawRect(
          Rect.fromLTWH(
            (x + _quiet) * module,
            (y + _quiet) * module,
            // A hair wider, so neighbours meet without seams.
            module + 0.5,
            module + 0.5,
          ),
          dark,
        );
      }
    }
  }

  @override
  bool shouldRepaint(_QrPainter old) => old.modules != modules;
}
