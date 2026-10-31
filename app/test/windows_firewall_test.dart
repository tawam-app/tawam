import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/src/desktop.dart';

void main() {
  test('the command drops tawamd’s rules, then lets it in', () {
    final command = allowThroughWindowsFirewall(
      r'C:\Program Files\Tawam\tawamd.exe',
    );
    expect(
      command,
      startsWith(r"$exe = 'C:\Program Files\Tawam\tawamd.exe'; "),
    );
    expect(
      command.indexOf('Remove-NetFirewallRule'),
      lessThan(command.indexOf('New-NetFirewallRule')),
    );
    expect(command, contains(r'-Program $exe -Action Allow'));
  });

  test('a quote in the path stays inside the string', () {
    expect(
      allowThroughWindowsFirewall(r"C:\Users\O'Neil\Tawam\tawamd.exe"),
      startsWith(r"$exe = 'C:\Users\O''Neil\Tawam\tawamd.exe'; "),
    );
  });
}
