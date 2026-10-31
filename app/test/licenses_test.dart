import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/src/licenses.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('every crate in the bundled notices gets an entry', () async {
    final notices = await rootBundle.loadString('assets/licenses/rust.txt');
    final entries = rustLicenses(notices).toList();
    final listed = RegExp(r'^Crates: (.*)$', multiLine: true)
        .allMatches(notices)
        .expand((m) => m[1]!.split(', ').map((c) => c.split(' ').first))
        .toSet();
    expect(
      entries,
      hasLength(
        RegExp('^Crates: ', multiLine: true).allMatches(notices).length,
      ),
    );
    expect(entries.expand((e) => e.packages).toSet(), listed);
    expect(listed, containsAll(['tokio', 'quinn', 'rustls']));
    for (final entry in entries) {
      expect(entry.paragraphs.map((p) => p.text).join('\n'), isNotEmpty);
    }
  });

  test('a notice keeps its text and names its crates once', () {
    final rule = '=' * 80, dashes = '-' * 80;
    final notices =
        'Header\n\n$rule\nCrates: a 1.0.0, b 2.0.0, a 1.1.0\nLicense: MIT\n$dashes\n\n'
        'Copyright (c) A\n\nPermission is granted.\n';
    final entry = rustLicenses(notices).single;
    expect(entry.packages, ['a', 'b']);
    expect(entry.paragraphs.map((p) => p.text), [
      'Copyright (c) A',
      'Permission is granted.',
    ]);
  });
}
