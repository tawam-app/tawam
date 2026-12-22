import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/src/desktop_setup.dart';

import 'fakes.dart';

void main() {
  final fake = FakeSetup();
  final setup = fake.setup;
  String path(String p) => '${fake.home.path}/$p';
  const entry = 'autostart/app.tawam.Desktop.Daemon.desktop';

  setUp(fake.reset);

  test('autostart: the system entry, unless the user hides it', () async {
    expect(await setup.autostart(), isFalse);
    File(path('xdg/$entry'))
      ..createSync(recursive: true)
      ..writeAsStringSync('[Desktop Entry]\nExec=tawamd\n');
    expect(await setup.autostart(), isTrue);

    await setup.setAutostart(false);
    expect(
      File(path('.config/$entry')).readAsStringSync(),
      contains('Hidden=true'),
    );
    expect(await setup.autostart(), isFalse);

    await setup.setAutostart(true);
    expect(
      File(path('.config/$entry')).readAsStringSync(),
      isNot(contains('Hidden')),
    );
    expect(await setup.autostart(), isTrue);
  });

  test('Flatpak: autostart through tawamd and the Background portal', () async {
    final runs = <List<String>>[];
    var on = false;
    var refuse = false;
    final flatpak = DesktopSetup(
      env: {'HOME': fake.home.path, 'PATH': ''},
      flatpak: true,
      run: (exe, args) async {
        runs.add([exe, ...args]);
        if (args.length == 1) {
          return ProcessResult(0, 0, on ? 'on\n' : 'off\n', '');
        }
        if (refuse) return ProcessResult(0, 3, '', 'not allowed');
        on = args[1] == 'on';
        return ProcessResult(0, 0, '', '');
      },
    );
    expect(await flatpak.autostart(), isFalse);
    expect(runs.last, ['tawamd', 'autostart']);
    await flatpak.setAutostart(true);
    expect(runs.last, ['tawamd', 'autostart', 'on']);
    expect(await flatpak.autostart(), isTrue);
    await flatpak.setAutostart(false);
    expect(await flatpak.autostart(), isFalse);

    refuse = true;
    await expectLater(
      flatpak.setAutostart(true),
      throwsA(isA<AutostartRefused>()),
    );
    expect(await flatpak.autostart(), isFalse);

    // The tel: handler is the desktop's to choose; xdg-mime isn't run.
    expect(await flatpak.telHandler(), isNull);
    expect(runs.where((r) => r.first == 'xdg-mime'), isEmpty);
  });

  test('Flatpak: autostart unknown when tawamd can\'t say', () async {
    final flatpak = DesktopSetup(
      env: {'HOME': fake.home.path, 'PATH': ''},
      flatpak: true,
      run: (exe, args) async => throw const ProcessException('tawamd', []),
    );
    expect(await flatpak.autostart(), isNull);
  });

  test('Windows: the Run key, Explorer, and no tel: switch', () async {
    final runs = <List<String>>[];
    var registered = false;
    final windows = DesktopSetup(
      env: {'APPDATA': path('AppData/Roaming'), 'PATH': ''},
      windows: true,
      run: (exe, args) async {
        runs.add([exe, ...args]);
        if (args.first == 'add') registered = true;
        if (args.first == 'delete') registered = false;
        final found = args.first != 'query' || registered;
        return ProcessResult(0, found ? 0 : 1, '', '');
      },
    );
    expect(await windows.autostart(), isFalse);
    await windows.setAutostart(true);
    expect(runs.last.take(5), [
      'reg',
      'add',
      r'HKCU\Software\Microsoft\Windows\CurrentVersion\Run',
      '/v',
      'Tawam',
    ]);
    expect(runs.last.contains('"tawamd.exe"'), isTrue);
    expect(await windows.autostart(), isTrue);
    await windows.setAutostart(false);
    expect(await windows.autostart(), isFalse);

    expect(await windows.telHandler(), isNull);
    expect(windows.fileManagers(), ['Explorer']);
    windows.finishOnboarding();
    expect(File(path('AppData/Roaming/tawam/onboarded')).existsSync(), isTrue);
  });

  test('tel: handler is changed only when asked', () async {
    fake.tel = 'org.kde.kdeconnect.handler.desktop';
    expect(await setup.telHandler(), 'org.kde.kdeconnect.handler.desktop');
    expect(fake.runs, ['xdg-mime query default x-scheme-handler/tel']);
    expect(await setup.makeTelHandler(), isTrue);
    expect(await setup.telHandler(), DesktopSetup.windowEntry);
    expect(await setup.giveBackTel(), isTrue);
    expect(await setup.telHandler(), 'org.kde.kdeconnect.handler.desktop');
  });

  test('tel: with nothing before, Tawam leaves the user list', () async {
    final list = File(path('.config/mimeapps.list'))
      ..createSync(recursive: true)
      ..writeAsStringSync(
        '[Default Applications]\n'
        'x-scheme-handler/tel=app.tawam.Desktop.desktop\n'
        'text/plain=org.kde.kate.desktop\n',
      );
    expect(await setup.giveBackTel(), isTrue);
    expect(list.readAsStringSync(), isNot(contains('tel=')));
    expect(list.readAsStringSync(), contains('text/plain='));
  });

  test('handler names', () {
    expect(handlerName('org.kde.kdeconnect.handler.desktop'), 'KDE Connect');
    expect(handlerName('org.gnome.Calls.desktop'), 'Calls');
    expect(handlerName('skype.desktop'), 'Skype');
  });

  test('the first run stays done', () {
    expect(setup.onboarded, isFalse);
    setup.finishOnboarding();
    expect(setup.onboarded, isTrue);
  });
}
