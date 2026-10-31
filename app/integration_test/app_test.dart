import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:tawam/main.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/rust/frb_generated.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async => await RustLib.init());

  testWidgets('shows core and protocol version from Rust', (tester) async {
    await tester.pumpWidget(const TawamApp());
    expect(find.text('Core 0.1.0 · protocol v1'), findsOneWidget);
  });

  testWidgets('Dart sees the core that Kotlin started over JNI', (
    tester,
  ) async {
    // TawamApp (Kotlin) starts the core before Dart runs; FRB must reach that
    // same instance, not a second copy of the library.
    final state = phoneState();
    expect(state.started, Platform.isAndroid);
    if (Platform.isAndroid) expect(state.deviceId, isNotEmpty);
  });
}
