import 'dart:async';
import 'dart:io';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/rust/api/desktop.dart';

/// What other apps call the Tawam camera device (v4l2loopback's
/// `card_label`, docs/webcam.md).
const tawamCameraLabel = 'Tawam camera';

/// The size the Tawam camera device sends at: 720p, letterboxed when the
/// phone is held upright. Apps reading it can't follow a change of size.
const cameraDeviceSize = (1280, 720);

/// The Tawam camera device (`/dev/videoN` with [tawamCameraLabel] for a
/// name), or null if v4l2loopback hasn't made one. On Windows, its name if
/// it's registered (the runner looks, windows/runner/mirror.cpp).
Future<String?> findTawamCamera() async {
  if (Platform.isWindows) {
    try {
      return await const MethodChannel('tawam/mirror')
          .invokeMethod<String>('cameraDevice');
    } on PlatformException {
      return null;
    }
  }
  final dir = Directory('/sys/class/video4linux');
  try {
    await for (final entry in dir.list()) {
      final name = File('${entry.path}/name');
      try {
        if ((await name.readAsString()).trim() == tawamCameraLabel) {
          return '/dev/${entry.uri.pathSegments.where((s) => s.isNotEmpty).last}';
        }
      } on FileSystemException {
        continue;
      }
    }
  } on FileSystemException {
    return null;
  }
  return null;
}

/// The commands that make the Tawam camera device, for the distro that
/// /etc/os-release ([osRelease]) describes (docs/webcam.md, "Setup per
/// distro"). The last ones make it last past a reboot.
List<String> cameraSetupCommands(String osRelease) {
  final ids = <String>{};
  for (final line in osRelease.split('\n')) {
    final match = RegExp(r'^(ID|ID_LIKE)=(.*)$').firstMatch(line.trim());
    if (match == null) continue;
    ids.addAll(match.group(2)!.replaceAll('"', '').split(' '));
  }
  final install = switch (ids) {
    _ when ids.contains('fedora') => 'sudo dnf install akmod-v4l2loopback  # from RPM Fusion; reboot once after',
    _ when ids.contains('arch') =>
      'sudo pacman -S v4l2loopback-dkms linux-headers',
    _ when ids.contains('suse') || ids.contains('opensuse') =>
      'sudo zypper install v4l2loopback-kmp-default',
    _ => 'sudo apt install v4l2loopback-dkms',
  };
  const options =
      'devices=1 video_nr=42 card_label="$tawamCameraLabel" exclusive_caps=1';
  return [
    install,
    'sudo modprobe v4l2loopback $options',
    "echo 'options v4l2loopback $options' | sudo tee /etc/modprobe.d/tawam-camera.conf",
    'echo v4l2loopback | sudo tee /etc/modules-load.d/tawam-camera.conf',
  ];
}

/// The command that registers the Tawam camera with Windows, for
/// PowerShell as administrator: `tawam_camera.dll` beside [exe]
/// (windows/camera/CMakeLists.txt).
String registerWindowsCamera(String exe) {
  final dll = '${exe.substring(0, exe.lastIndexOf('\\') + 1)}tawam_camera.dll';
  return "regsvr32 '${dll.replaceAll("'", "''")}'";
}

/// The whole of a camera window (`tawam --camera ID`): asks phone [id] for its
/// camera (it asks its user), shows it, and hands it to the Tawam camera
/// device, where browsers and video call apps find it. tawamd hands over the
/// video as a pipe; the runner decodes it (linux/runner/mirror.cc,
/// windows/runner/mirror.cpp), turns it upright and writes it to the device.
/// Closing the window ends it.
class CameraWindow extends StatefulWidget {
  const CameraWindow({
    super.key,
    required this.id,
    this.states,
    this.start = _start,
    this.stop = _stop,
    this.switchTo = _switchTo,
    this.findDevice = findTawamCamera,
    this.osRelease = _osRelease,
    this.channel = const MethodChannel('tawam/mirror'),
    this.windows,
  });

  /// The phone's device ID.
  final String id;

  /// tawamd's state; tests set it.
  final Stream<DesktopState>? states;

  /// Asks the phone and returns the video's file descriptor; tests replace
  /// these.
  final Future<int> Function(String id) start;
  final Future<void> Function() stop;
  final Future<void> Function(String facing) switchTo;
  final Future<String?> Function() findDevice;
  final Future<String> Function() osRelease;

  /// The runner's decoder.
  final MethodChannel channel;

  /// Whether this is Windows (else Linux); tests set it.
  final bool? windows;

  static Future<int> _start(String id) => startCamera(id: id, facing: '');
  static Future<void> _stop() => stopCamera();
  static Future<void> _switchTo(String facing) => cameraFacing(facing: facing);
  static Future<String> _osRelease() async {
    try {
      return await File('/etc/os-release').readAsString();
    } on FileSystemException {
      return '';
    }
  }

  @override
  State<CameraWindow> createState() => _CameraWindowState();
}

class _CameraWindowState extends State<CameraWindow> {
  StreamSubscription<DesktopState>? _states;
  late final AppLifecycleListener _lifecycle;
  String _phone = 'your phone';
  MirrorState? _camera;

  /// The Tawam camera device; null until looked for, "" if there's none.
  String? _device;
  List<String> _setup = const [];

  /// The decoder's texture, once started.
  int? _texture;

  /// The picture's size (as turned), once the first frame is decoded.
  Size? _size;

  /// Starting failed, or the decoder did; in words.
  String? _error;

  var _starting = false;

  bool get _windows => widget.windows ?? Platform.isWindows;

  /// Flip the picture left to right, for apps and the preview alike.
  var _mirrored = false;

  /// The runner's picture turn, as last set.
  String? _direction;

  @override
  void initState() {
    super.initState();
    _states = (widget.states ?? watchDesktopState()).listen(_state);
    widget.channel.setMethodCallHandler(_fromRunner);
    _lifecycle = AppLifecycleListener(onExitRequested: _exitRequested);
    _begin();
  }

  @override
  void dispose() {
    _states?.cancel();
    _lifecycle.dispose();
    widget.channel.setMethodCallHandler(null);
    super.dispose();
  }

  void _state(DesktopState state) {
    if (!state.running) return;
    final phone = state.phones.where((p) => p.id == widget.id).firstOrNull;
    final camera = state.camera.phoneId == widget.id ? state.camera : null;
    setState(() {
      if (phone != null) _phone = phone.name;
      _camera = camera;
    });
    _turn();
  }

  /// videoflip's direction for the phone's [rotation] (clockwise) and the
  /// mirror switch.
  static String direction(int rotation, bool mirrored) =>
      switch ((rotation, mirrored)) {
        (90, false) => '90r',
        (90, true) => 'ul-lr',
        (180, false) => '180',
        (180, true) => 'vert',
        (270, false) => '90l',
        (270, true) => 'ur-ll',
        (_, true) => 'horiz',
        _ => 'identity',
      };

  /// Tells the runner how to turn the picture, if that changed.
  void _turn() {
    if (_texture == null) return;
    final want = direction(_camera?.rotation ?? 0, _mirrored);
    if (want == _direction) return;
    _direction = want;
    widget.channel.invokeMethod<void>('direction', want).catchError((_) {});
  }

  Future<dynamic> _fromRunner(MethodCall call) async {
    switch (call.method) {
      case 'size':
        final size = (call.arguments as List).cast<int>();
        setState(() => _size = Size(size[0].toDouble(), size[1].toDouble()));
      // A stream ended before any picture (the phone said no) isn't one.
      case 'error' when _camera?.state == 'running':
        setState(() => _error = _decoderError('${call.arguments}'));
    }
  }

  String _decoderError(String message) =>
      message.contains('device') || message.contains('Device')
      ? 'Tawam couldn’t write to the Tawam camera ($_device): $message. '
            'Is another program sending to it?'
      : 'The video couldn’t be decoded: $message';

  Future<void> _begin() async {
    if (_starting) return;
    setState(() {
      _starting = true;
      _error = null;
      _size = null;
      _texture = null;
      _direction = null;
    });
    try {
      final device = await widget.findDevice();
      if (device == null) {
        final setup = _windows
            ? [registerWindowsCamera(Platform.resolvedExecutable)]
            : cameraSetupCommands(await widget.osRelease());
        if (mounted) {
          setState(() {
            _device = '';
            _setup = setup;
          });
        }
        return;
      }
      _device = device;
      final fd = await widget.start(widget.id);
      final (width, height) = cameraDeviceSize;
      final texture = await widget.channel.invokeMethod<int>('start', {
        'fd': fd,
        'device': device,
        'width': width,
        'height': height,
      });
      if (mounted) setState(() => _texture = texture);
      _turn();
    } on AnyhowException catch (e) {
      if (mounted) setState(() => _error = _sentence(e.message));
    } on PlatformException catch (e) {
      await widget.stop();
      if (mounted) {
        setState(
          () => _error = e.code == 'unavailable'
              ? 'This build of Tawam can’t show video: it was built without '
                    'GStreamer.'
              : 'The video decoder didn’t start: ${e.message}',
        );
      }
    } finally {
      if (mounted) setState(() => _starting = false);
    }
  }

  Future<AppExitResponse> _exitRequested() async {
    try {
      await widget.channel.invokeMethod<void>('stop');
      await widget.stop();
    } on Object {
      // Gone already.
    }
    return AppExitResponse.exit;
  }

  static String _sentence(String s) =>
      s.isEmpty ? s : '${s[0].toUpperCase()}${s.substring(1)}.';

  @override
  Widget build(BuildContext context) {
    final state = _camera?.state ?? '';
    final texture = _texture;
    final size = _size;
    if (_device == '') {
      return Scaffold(body: _SetupHelp(_setup, _begin, windows: _windows));
    }
    if (_error == null &&
        state == 'running' &&
        texture != null &&
        size != null) {
      return Column(
        children: [
          Expanded(
            child: ColoredBox(
              color: Colors.black,
              child: Center(
                child: AspectRatio(
                  key: const Key('camera-picture'),
                  aspectRatio: size.width / size.height,
                  child: Texture(textureId: texture),
                ),
              ),
            ),
          ),
          _bar(context),
        ],
      );
    }
    return Scaffold(body: Center(child: _message(context, state)));
  }

  Widget _bar(BuildContext context) {
    final camera = _camera;
    final scheme = Theme.of(context).colorScheme;
    final other = camera?.facing == 'front' ? 'back' : 'front';
    return Material(
      color: scheme.surfaceContainer,
      child: SizedBox(
        height: 48,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: Row(
            children: [
              Icon(Icons.videocam_rounded, color: scheme.primary),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  'Pick “$tawamCameraLabel” in your video app',
                  key: const Key('camera-hint'),
                  style: Theme.of(context).textTheme.bodySmall,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              IconButton(
                key: const Key('camera-mirror'),
                isSelected: _mirrored,
                icon: const Icon(Icons.flip_rounded),
                tooltip: _mirrored ? 'Don’t mirror' : 'Mirror the picture',
                onPressed: () {
                  setState(() => _mirrored = !_mirrored);
                  _turn();
                },
              ),
              if (camera?.canSwitch ?? false)
                IconButton(
                  key: const Key('camera-switch'),
                  icon: const Icon(Icons.cameraswitch_rounded),
                  tooltip: 'Use the $other camera',
                  onPressed: () => widget.switchTo(other).catchError((_) {}),
                ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _message(BuildContext context, String state) {
    final textTheme = Theme.of(context).textTheme;
    final error = _error;
    final (String title, String? detail, bool again) = switch (state) {
      _ when error != null => ('Can’t use the camera', error, true),
      'stopped' => ('The camera stopped', _camera?.detail, true),
      'running' => ('Waiting for the picture…', null, false),
      'asking' => (
        'Accept on $_phone',
        'Tap “Start camera” in the notification on your phone.',
        false,
      ),
      _ => ('Asking $_phone…', null, false),
    };
    return Padding(
      padding: const EdgeInsets.all(24),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(
            Icons.videocam_rounded,
            size: 48,
            color: Theme.of(context).colorScheme.primary,
          ),
          const SizedBox(height: 16),
          Text(
            title,
            key: const Key('camera-title'),
            style: textTheme.titleMedium,
            textAlign: TextAlign.center,
          ),
          if (detail != null && detail.isNotEmpty) ...[
            const SizedBox(height: 8),
            Text(
              detail,
              style: textTheme.bodyMedium,
              textAlign: TextAlign.center,
            ),
          ],
          if (again) ...[
            const SizedBox(height: 16),
            FilledButton(
              key: const Key('camera-again'),
              onPressed: _starting ? null : _begin,
              child: const Text('Try again'),
            ),
          ],
        ],
      ),
    );
  }
}

/// No Tawam camera device yet: the commands that make one.
class _SetupHelp extends StatelessWidget {
  const _SetupHelp(this.commands, this.again, {required this.windows});

  final List<String> commands;
  final VoidCallback again;
  final bool windows;

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final scheme = Theme.of(context).colorScheme;
    Widget command(String text) => Container(
      margin: const EdgeInsets.only(top: 8),
      padding: const EdgeInsets.only(left: 12),
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Row(
        children: [
          Expanded(
            child: SelectableText(
              text,
              style: textTheme.bodySmall?.copyWith(fontFamily: 'monospace'),
            ),
          ),
          IconButton(
            icon: const Icon(Icons.copy_rounded, size: 18),
            tooltip: 'Copy',
            onPressed: () => Clipboard.setData(ClipboardData(text: text)),
          ),
        ],
      ),
    );
    return ListView(
      key: const Key('camera-setup'),
      padding: const EdgeInsets.all(24),
      children: [
        Text('Set up the Tawam camera', style: textTheme.titleMedium),
        const SizedBox(height: 8),
        if (windows) ...[
          Text(
            'Other apps see your phone through a virtual camera, which '
            'Windows needs to know about once. Run this in PowerShell as '
            'administrator (right-click Start, then Terminal (Admin) or '
            'Windows PowerShell (Admin)):',
            style: textTheme.bodyMedium,
          ),
          for (final c in commands) command(c),
          const SizedBox(height: 16),
          Text(
            'Apps that use DirectShow cameras find it: browsers, Zoom, OBS '
            'and most video call apps. Open them after this window starts '
            'the camera.',
            style: textTheme.bodySmall,
          ),
        ] else ...[
          Text(
            'Other apps see your phone through a virtual camera, which needs '
            'the v4l2loopback kernel module. Run these once in a terminal:',
            style: textTheme.bodyMedium,
          ),
          for (final c in commands.take(2)) command(c),
          const SizedBox(height: 16),
          Text(
            'To keep it after a reboot, also run:',
            style: textTheme.bodyMedium,
          ),
          for (final c in commands.skip(2)) command(c),
          const SizedBox(height: 16),
          Text(
            'With Secure Boot on, the module must be signed; your distro '
            'asks you to enroll a key on the next boot.',
            style: textTheme.bodySmall,
          ),
        ],
        const SizedBox(height: 16),
        Align(
          alignment: Alignment.centerLeft,
          child: FilledButton(
            key: const Key('camera-check-again'),
            onPressed: again,
            child: const Text('Check again'),
          ),
        ),
      ],
    );
  }
}
