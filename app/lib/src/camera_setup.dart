import 'dart:io';

import 'package:tawam/src/desktop_setup.dart' show RunProgram;

/// What other apps call the Tawam camera device (v4l2loopback's
/// `card_label`, docs/webcam.md).
const tawamCameraLabel = 'Tawam camera';

const _options =
    'devices=1 video_nr=42 card_label="$tawamCameraLabel" exclusive_caps=1';

/// How a distro installs packages.
enum _Packages { apt, dnf, pacman, zypper }

/// The distro that /etc/os-release ([osRelease]) describes; null if it's none
/// Tawam knows.
_Packages? _packages(String osRelease) {
  final ids = <String>{};
  for (final line in osRelease.split('\n')) {
    final match = RegExp(r'^(ID|ID_LIKE)=(.*)$').firstMatch(line.trim());
    if (match == null) continue;
    ids.addAll(match.group(2)!.replaceAll('"', '').split(' '));
  }
  if (ids.contains('fedora')) return _Packages.dnf;
  if (ids.contains('arch')) return _Packages.pacman;
  if (ids.contains('suse') || ids.contains('opensuse')) return _Packages.zypper;
  if (ids.contains('debian') || ids.contains('ubuntu')) return _Packages.apt;
  return null;
}

/// The commands that make the Tawam camera device by hand, where Tawam can't
/// (docs/webcam.md, "Setup per distro"). The last ones make it last past a
/// reboot.
List<String> cameraSetupCommands(String osRelease) => [
  switch (_packages(osRelease)) {
    _Packages.dnf => 'sudo dnf install akmod-v4l2loopback  # from RPM Fusion; reboot once after',
    _Packages.pacman => 'sudo pacman -S v4l2loopback-dkms linux-headers',
    _Packages.zypper => 'sudo zypper install v4l2loopback-kmp-default',
    _Packages.apt || null => 'sudo apt install v4l2loopback-dkms',
  },
  'sudo modprobe v4l2loopback $_options',
  "echo 'options v4l2loopback $_options' | sudo tee /etc/modprobe.d/tawam-camera.conf",
  'echo v4l2loopback | sudo tee /etc/modules-load.d/tawam-camera.conf',
];

// The script's own exit codes; pkexec's are 126 and 127.
const _notInstalled = 11;
const _notBuilt = 12;
const _otherSetup = 13;
const _needsRestart = 14;
const _secureBoot = 15;
const _notLoaded = 16;

/// What runs as root to make the Tawam camera device, now and at every start:
/// installs the v4l2loopback module from the distro's own packages, unless
/// it's there, and loads it with our device. Null on a distro Tawam doesn't
/// know. Nothing from outside goes into it.
String? cameraInstallScript(String osRelease) {
  // Each also gets what the module is built with, for the running kernel.
  final install = switch (_packages(osRelease)) {
    null => null,
    _Packages.apt =>
      r'''
  export DEBIAN_FRONTEND=noninteractive
  get() { apt-get -o DPkg::Lock::Timeout=120 install -y --no-remove "$@"; }
  get v4l2loopback-dkms "linux-headers-$(uname -r)" || {
    apt-get update
    get v4l2loopback-dkms "linux-headers-$(uname -r)" || get v4l2loopback-dkms
  }''',
    _Packages.dnf =>
      r'''
  { dnf install -y akmod-v4l2loopback "kernel-devel-$(uname -r)" ||
    dnf install -y akmod-v4l2loopback; } &&
    { akmods --force --kernels "$(uname -r)" || true; }''',
    _Packages.pacman =>
      r'''
  kernel=$(cat "/usr/lib/modules/$(uname -r)/pkgbase" 2>/dev/null || echo linux)
  pacman -S --needed --noconfirm v4l2loopback-dkms "$kernel-headers"''',
    _Packages.zypper =>
      '\n  zypper --non-interactive install v4l2loopback-kmp-default',
  };
  if (install == null) return null;
  return '''
export LC_ALL=C
exec </dev/null
camera() { grep -qsxF '$tawamCameraLabel' /sys/class/video4linux/*/name; }
add() { v4l2loopback-ctl add -n '$tawamCameraLabel' -x 1 /dev/video42; }
install() {$install
}
camera && exit 0
if ! modinfo v4l2loopback >/dev/null 2>&1; then
  install || exit $_notInstalled
  modinfo v4l2loopback >/dev/null 2>&1 || exit $_notBuilt
fi
# Set up for another program (OBS, say): its devices stay as they are.
if grep -ls '^[[:space:]]*options[[:space:]][[:space:]]*v4l2loopback' /etc/modprobe.d/*.conf |
    grep -qv '/tawam-camera.conf\$'; then
  modprobe v4l2loopback
  add
  udevadm settle
  camera && exit 0
  exit $_otherSetup
fi
mkdir -p /etc/modprobe.d /etc/modules-load.d
echo 'options v4l2loopback $_options' >/etc/modprobe.d/tawam-camera.conf || exit $_notLoaded
echo v4l2loopback >/etc/modules-load.d/tawam-camera.conf || exit $_notLoaded
if [ -d /sys/module/v4l2loopback ]; then
  add
  udevadm settle
  camera && exit 0
  exit $_needsRestart
fi
if ! said=\$(modprobe v4l2loopback $_options 2>&1); then
  echo "\$said" >&2
  case "\$said" in
    *[Kk]ey*|*'not permitted'*) exit $_secureBoot ;;
  esac
  exit $_notLoaded
fi
udevadm settle
camera || exit $_notLoaded
''';
}

/// How [installCamera] went.
class CameraInstall {
  const CameraInstall.done() : problem = null, byHand = false, log = '';

  const CameraInstall.failed(this.problem, {this.byHand = true, this.log = ''});

  /// What went wrong, for the user; null when the camera is there.
  final String? problem;

  /// Whether the commands to run by hand could help.
  final bool byHand;

  /// The end of what the programs said.
  final String log;
}

/// Makes the Tawam camera device: asks for an administrator through the
/// desktop's own dialog (polkit), then runs [cameraInstallScript]. Takes
/// minutes when the module has to be built. Only when the user asks.
Future<CameraInstall> installCamera(
  String osRelease, {
  RunProgram? run,
  bool Function(String path)? exists,
}) async {
  final there = exists ?? (path) => File(path).existsSync();
  if (there('/.flatpak-info')) {
    return const CameraInstall.failed(
      'Tawam from Flathub can’t install it: Flatpak keeps apps away from the '
      'system.',
    );
  }
  if (there('/run/ostree-booted')) {
    return const CameraInstall.failed(
      'This system’s packages can’t be changed while it runs, so Tawam can’t '
      'install it. Add v4l2loopback the way your distro adds kernel modules.',
      byHand: false,
    );
  }
  final script = cameraInstallScript(osRelease);
  if (script == null) {
    return const CameraInstall.failed(
      'Tawam doesn’t know how this distro installs it.',
    );
  }
  final ProcessResult result;
  try {
    result = await (run ?? Process.run)('pkexec', ['/bin/sh', '-c', script]);
  } on ProcessException {
    return const CameraInstall.failed(
      'Tawam can’t ask for an administrator here: pkexec isn’t installed.',
    );
  }
  if (result.exitCode == 0) return const CameraInstall.done();
  final lines = '${result.stdout}\n${result.stderr}'.trim().split('\n');
  final log = lines.skip(lines.length > 12 ? lines.length - 12 : 0).join('\n');
  final fedora = _packages(osRelease) == _Packages.dnf;
  return switch (result.exitCode) {
    126 => const CameraInstall.failed(
      'It needs an administrator’s password. Nothing was changed.',
      byHand: false,
    ),
    127 => CameraInstall.failed(
      'This desktop couldn’t ask for an administrator’s password. Nothing '
      'was changed.',
      log: log,
    ),
    _notInstalled => CameraInstall.failed(
      fedora
          ? 'The package didn’t install. Fedora has it in RPM Fusion: turn on '
                'RPM Fusion’s free repository, then try again.'
          : 'The package didn’t install.',
      log: log,
    ),
    _notBuilt => CameraInstall.failed(
      'It’s installed, but not built for the kernel running now. Restart '
      'the computer, then try again.',
      byHand: false,
      log: log,
    ),
    _needsRestart => const CameraInstall.failed(
      'It’s installed. Another program is using the module now, so restart '
      'the computer to finish.',
      byHand: false,
    ),
    _otherSetup => CameraInstall.failed(
      'This computer already has virtual cameras set up for another program, '
      'and Tawam left them alone. Add one named “$tawamCameraLabel” to the '
      'v4l2loopback options in /etc/modprobe.d, then restart.',
      byHand: false,
      log: log,
    ),
    _secureBoot => CameraInstall.failed(
      'It’s installed, but Secure Boot blocks it until its signing key is '
      'enrolled. Your distro’s Secure Boot help says how; after that, restart '
      'and try again.',
      byHand: false,
      log: log,
    ),
    _ => CameraInstall.failed('The camera didn’t start.', log: log),
  };
}
