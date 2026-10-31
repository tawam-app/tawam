import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/tawam_mark.dart';

Widget _host(
  TawamMarkState state, {
  bool animateIn = false,
  bool reduce = false,
}) {
  return MaterialApp(
    theme: tawamTheme(Brightness.light),
    home: MediaQuery(
      data: MediaQueryData(disableAnimations: reduce),
      child: Center(
        child: TawamMark(state: state, animateIn: animateIn),
      ),
    ),
  );
}

void main() {
  testWidgets('intro plays once and settles', (tester) async {
    await tester.pumpWidget(_host(TawamMarkState.idle, animateIn: true));
    expect(tester.hasRunningAnimations, isTrue);
    await tester.pumpAndSettle();
    expect(tester.hasRunningAnimations, isFalse);
  });

  testWidgets('searching loops until the state changes', (tester) async {
    await tester.pumpWidget(_host(TawamMarkState.searching));
    await tester.pump(const Duration(seconds: 3));
    expect(tester.hasRunningAnimations, isTrue);

    await tester.pumpWidget(_host(TawamMarkState.connected));
    await tester.pumpAndSettle();
    expect(tester.hasRunningAnimations, isFalse);
  });

  testWidgets('connected plays once, offline and back settle', (tester) async {
    await tester.pumpWidget(_host(TawamMarkState.idle));
    for (final state in [
      TawamMarkState.connected,
      TawamMarkState.offline,
      TawamMarkState.idle,
    ]) {
      await tester.pumpWidget(_host(state));
      expect(tester.hasRunningAnimations, isTrue, reason: '$state animates');
      await tester.pumpAndSettle();
    }
  });

  testWidgets('reduce motion disables every animation', (tester) async {
    await tester.pumpWidget(
      _host(TawamMarkState.searching, animateIn: true, reduce: true),
    );
    expect(tester.hasRunningAnimations, isFalse);

    for (final state in TawamMarkState.values) {
      await tester.pumpWidget(_host(state, reduce: true));
      expect(tester.hasRunningAnimations, isFalse, reason: '$state is still');
    }
  });

  testWidgets('has an accessible label', (tester) async {
    await tester.pumpWidget(_host(TawamMarkState.idle));
    expect(find.bySemanticsLabel('Tawam'), findsOneWidget);
  });
}
