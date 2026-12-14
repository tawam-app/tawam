@TestOn('linux')
library;

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:tawam/src/camera_setup.dart';

/// Runs the root script for [osRelease] without root: its system paths moved
/// into [root], and the programs it calls replaced by scripts in [programs].
Future<ProcessResult> runScript(
  Directory root,
  String osRelease,
  Map<String, String> programs,
) {
  final bin = Directory('${root.path}/bin')..createSync();
  // Only these of the real ones.
  for (final real in ['cat', 'grep', 'mkdir', 'touch']) {
    final path = [
      '/usr/bin/$real',
      '/bin/$real',
    ].firstWhere((p) => File(p).existsSync());
    Link('${bin.path}/$real').createSync(path);
  }
  final all = {
    'udevadm': 'exit 0',
    'uname': 'echo 6.1-test',
    'modinfo': r'test -e "$root/built"',
    ...programs,
  };
  all.forEach((name, body) {
    final file = File('${bin.path}/$name')
      ..writeAsStringSync(
        '#!/bin/sh\necho "$name \$*" >>"${root.path}/calls"\n'
        '${body.replaceAll(r'$root', root.path)}\n',
      );
    Process.runSync('chmod', ['+x', file.path]);
  });
  final script = cameraInstallScript(osRelease)!
      .replaceAll('/etc/', '${root.path}/etc/')
      .replaceAll('/sys/', '${root.path}/sys/');
  return Process.run(
    '/bin/sh',
    ['-c', script],
    environment: {'PATH': bin.path},
    includeParentEnvironment: false,
  );
}

void main() {
  late Directory root;
  setUp(() => root = Directory.systemTemp.createTempSync('tawam-camera'));
  tearDown(() => root.deleteSync(recursive: true));

  String calls() => File('${root.path}/calls').readAsStringSync();
  File conf() => File('${root.path}/etc/modprobe.d/tawam-camera.conf');
  void write(String path, String text) => File('${root.path}/$path')
    ..parent.createSync(recursive: true)
    ..writeAsStringSync(text);

  const makesCamera =
      r'mkdir -p "$root/sys/class/video4linux/video42"; '
      r'echo "Tawam camera" >"$root/sys/class/video4linux/video42/name"';
  const debian = 'ID=debian\n';

  test('installs, keeps it for the next start and loads it', () async {
    final r = await runScript(root, debian, {
      'apt-get': r'touch "$root/built"',
      'modprobe': makesCamera,
    });
    expect(r.exitCode, 0, reason: '${r.stderr}');
    expect(
      calls(),
      contains('--no-remove v4l2loopback-dkms linux-headers-6.1-test'),
    );
    expect(calls(), contains('card_label=Tawam camera exclusive_caps=1'));
    expect(
      conf().readAsStringSync(),
      'options v4l2loopback devices=1 video_nr=42 '
      'card_label="Tawam camera" exclusive_caps=1\n',
    );
    expect(
      File('${root.path}/etc/modules-load.d/tawam-camera.conf')
          .readAsStringSync(),
      'v4l2loopback\n',
    );
  });

  test('installs nothing when the module is there', () async {
    write('built', '');
    final r = await runScript(root, debian, {
      'apt-get': 'exit 1',
      'modprobe': makesCamera,
    });
    expect(r.exitCode, 0);
    expect(calls(), isNot(contains('apt-get')));
  });

  test('a failed install changes nothing', () async {
    final r = await runScript(root, debian, {'apt-get': 'exit 100'});
    expect(r.exitCode, 11);
    expect(conf().existsSync(), isFalse);
  });

  test('installed but not built for this kernel', () async {
    final r = await runScript(root, debian, {'apt-get': 'exit 0'});
    expect(r.exitCode, 12);
  });

  test('leaves another program’s virtual cameras alone', () async {
    write('built', '');
    write('etc/modprobe.d/obs.conf', 'options v4l2loopback video_nr=10\n');
    final r = await runScript(root, debian, {
      'modprobe': 'exit 0',
      'v4l2loopback-ctl': 'exit 1',
    });
    expect(r.exitCode, 13);
    expect(conf().existsSync(), isFalse);
    expect(calls(), contains('modprobe v4l2loopback\n'));
  });

  test('a module already loaded gets our device, or needs a restart', () async {
    write('built', '');
    Directory('${root.path}/sys/module/v4l2loopback')
        .createSync(recursive: true);
    final r = await runScript(root, debian, {
      'modprobe': 'exit 0',
      'v4l2loopback-ctl': 'exit 1',
    });
    expect(r.exitCode, 14);
    expect(conf().existsSync(), isTrue);
    expect(calls(), isNot(contains('modprobe')));
    Directory('${root.path}/bin').deleteSync(recursive: true);
    final added = await runScript(root, debian, {
      'v4l2loopback-ctl': makesCamera,
    });
    expect(added.exitCode, 0);
  });

  test('Secure Boot refusing the module', () async {
    write('built', '');
    final r = await runScript(root, debian, {
      'modprobe': 'echo "ERROR: Key was rejected by service" >&2; exit 1',
    });
    expect(r.exitCode, 15);
  });

  test('each distro’s script is valid, and its own', () async {
    for (final (id, package) in [
      ('ID=ubuntu\nID_LIKE=debian\n', 'apt-get'),
      ('ID=fedora\n', 'akmod-v4l2loopback'),
      ('ID=manjaro\nID_LIKE=arch\n', 'pacman'),
      ('ID="opensuse-tumbleweed"\nID_LIKE="opensuse suse"\n', 'zypper'),
    ]) {
      final script = cameraInstallScript(id)!;
      expect(script, contains(package));
      final r = await Process.run('/bin/sh', ['-n', '-c', script]);
      expect(r.exitCode, 0, reason: '$id: ${r.stderr}');
    }
    expect(cameraInstallScript('ID=nixos\n'), isNull);
  });

  test('asks for an administrator, and says what went wrong', () async {
    Future<CameraInstall> install(
      int code, {
      String osRelease = debian,
      String? there,
    }) => installCamera(
      osRelease,
      run: (exe, args) async {
        expect([exe, ...args.take(2)], ['pkexec', '/bin/sh', '-c']);
        return ProcessResult(1, code, 'out', 'err');
      },
      exists: (path) => path == there,
    );
    expect((await install(0)).problem, isNull);
    expect((await install(126)).problem, contains('Nothing was changed'));
    expect((await install(15)).problem, contains('Secure Boot'));
    expect((await install(11)).log, 'out\nerr');
    expect(
      (await install(11, osRelease: 'ID=fedora\n')).problem,
      contains('RPM Fusion'),
    );
    // Where it can't: no password asked for nothing.
    for (final there in ['/.flatpak-info', '/run/ostree-booted']) {
      expect((await install(0, there: there)).problem, isNotNull);
    }
    expect((await install(0, osRelease: 'ID=nixos\n')).byHand, isTrue);
    final missing = await installCamera(
      debian,
      run: (exe, args) => throw ProcessException(exe, args),
      exists: (_) => false,
    );
    expect(missing.problem, contains('pkexec'));
  });
}
