import 'dart:async';
import 'dart:io';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/camera_setup.dart';
import 'package:tawam/src/rust/api/desktop.dart';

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

/// The whole of a camera window (`tawam --camera ID`): asks phone [id] for its
/// camera (it asks its user), shows it, and hands it to the Tawam camera
/// device, where browsers and video call apps find it. tawamd hands over the
/// video as a pipe; the runner decodes it (linux/runner/mirror.cc,
/// windows/runner/mirror.cpp, macos/Runner/MirrorChannel.swift), turns it
/// upright and writes it to the device. A Mac has no such device yet (it
/// needs a signed system extension): there the picture only shows here.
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
    this.install = installCamera,
    this.channel = const MethodChannel('tawam/mirror'),
    this.windows,
    this.macos,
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

  /// Makes the Tawam camera device, as an administrator (Linux).
  final Future<CameraInstall> Function(String osRelease) install;

  /// The runner's decoder.
  final MethodChannel channel;

  /// Whether this is Windows (else Linux); tests set it.
  final bool? windows;

  /// Whether this is a Mac, which has no Tawam camera device; tests set it.
  final bool? macos;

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
  String _osRelease = '';

  /// The decoder's texture, once started.
  int? _texture;

  /// The picture's size (as turned), once the first frame is decoded.
  Size? _size;

  /// Starting failed, or the decoder did; in words.
  String? _error;

  var _starting = false;

  bool get _windows => widget.windows ?? Platform.isWindows;

  bool get _macos => widget.macos ?? Platform.isMacOS;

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
      // A Mac has no device to write to: the window shows the picture only.
      final output = <String, Object>{};
      if (!_macos) {
        final device = await widget.findDevice();
        if (device == null) {
          final osRelease = _windows ? '' : await widget.osRelease();
          if (mounted) {
            setState(() {
              _device = '';
              _osRelease = osRelease;
            });
          }
          return;
        }
        _device = device;
        final (width, height) = cameraDeviceSize;
        output.addAll({'device': device, 'width': width, 'height': height});
      }
      final fd = await widget.start(widget.id);
      final texture = await widget.channel.invokeMethod<int>('start', {
        'fd': fd,
        ...output,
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
      return Scaffold(
        body: _windows
            ? _WindowsSetup(_begin)
            : _LinuxSetup(
                osRelease: _osRelease,
                install: widget.install,
                again: _begin,
              ),
      );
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

  String get _hint => _macos
      ? 'Only this window shows it: other apps on a Mac can’t use it as a '
            'camera yet'
      : 'Pick “$tawamCameraLabel” in your video app';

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
                child: Tooltip(
                  message: _hint,
                  child: Text(
                    _hint,
                    key: const Key('camera-hint'),
                    style: Theme.of(context).textTheme.bodySmall,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                  ),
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

/// No Tawam camera device yet, on Windows: the installer registers it.
class _WindowsSetup extends StatelessWidget {
  const _WindowsSetup(this.again);

  final VoidCallback again;

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    return ListView(
      key: const Key('camera-setup'),
      padding: const EdgeInsets.all(24),
      children: [
        Text('Set up the Tawam camera', style: textTheme.titleMedium),
        const SizedBox(height: 8),
        Text(
          'Other apps see your phone through a virtual camera, which is '
          'set up for the whole computer. Run the Tawam installer again, '
          'choose to install for all users, and tick “Register the Tawam '
          'camera”. It asks for administrator.',
          style: textTheme.bodyMedium,
        ),
        const SizedBox(height: 16),
        Text(
          'Apps that use DirectShow cameras find it: browsers, Zoom, OBS '
          'and most video call apps. Open them after this window starts '
          'the camera.',
          style: textTheme.bodySmall,
        ),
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

/// No Tawam camera device yet, on Linux: a button that makes it. The commands
/// to do it by hand show only where Tawam couldn't.
class _LinuxSetup extends StatefulWidget {
  const _LinuxSetup({
    required this.osRelease,
    required this.install,
    required this.again,
  });

  final String osRelease;
  final Future<CameraInstall> Function(String osRelease) install;

  /// Looks for the device again, and starts the camera if it's there.
  final VoidCallback again;

  @override
  State<_LinuxSetup> createState() => _LinuxSetupState();
}

class _LinuxSetupState extends State<_LinuxSetup> {
  var _installing = false;
  CameraInstall? _result;

  Future<void> _install() async {
    setState(() {
      _installing = true;
      _result = null;
    });
    final result = await widget.install(widget.osRelease);
    if (!mounted) return;
    setState(() {
      _installing = false;
      _result = result;
    });
    if (result.problem == null) widget.again();
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final scheme = Theme.of(context).colorScheme;
    final result = _result;
    final problem = result?.problem;
    return ListView(
      key: const Key('camera-setup'),
      padding: const EdgeInsets.all(24),
      children: [
        Text('Set up the Tawam camera', style: textTheme.titleMedium),
        const SizedBox(height: 8),
        Text(
          'Video apps see your phone through a virtual camera. Tawam installs '
          'it once, from your distro’s own packages (v4l2loopback), and it '
          'stays after a restart. Your computer asks for an administrator’s '
          'password.',
          style: textTheme.bodyMedium,
        ),
        const SizedBox(height: 16),
        if (_installing)
          Row(
            key: const Key('camera-installing'),
            children: [
              const SizedBox.square(
                dimension: 20,
                child: CircularProgressIndicator(strokeWidth: 2.5),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Text(
                  'Installing… This can take a few minutes.',
                  style: textTheme.bodyMedium,
                ),
              ),
            ],
          )
        else ...[
          if (problem != null) ...[
            Text(
              problem,
              key: const Key('camera-setup-problem'),
              style: textTheme.bodyMedium?.copyWith(color: scheme.error),
            ),
            const SizedBox(height: 16),
          ],
          Wrap(
            spacing: 12,
            runSpacing: 8,
            children: [
              FilledButton(
                key: const Key('camera-install'),
                onPressed: _install,
                child: Text(problem == null ? 'Install' : 'Try again'),
              ),
              if (problem != null)
                TextButton(
                  key: const Key('camera-check-again'),
                  onPressed: widget.again,
                  child: const Text('Check again'),
                ),
            ],
          ),
          if (result != null && result.log.isNotEmpty)
            _more('Details', [
              SelectableText(
                result.log,
                style: textTheme.bodySmall?.copyWith(fontFamily: 'monospace'),
              ),
            ]),
          if (problem != null && result!.byHand)
            _more('Do it by hand', [
              for (final c in cameraSetupCommands(widget.osRelease))
                _Command(c),
            ]),
        ],
      ],
    );
  }

  Widget _more(String title, List<Widget> children) => ExpansionTile(
    title: Text(title),
    tilePadding: EdgeInsets.zero,
    shape: const Border(),
    expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
    children: children,
  );
}

/// A command to copy.
class _Command extends StatelessWidget {
  const _Command(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Container(
    margin: const EdgeInsets.only(top: 8),
    padding: const EdgeInsets.only(left: 12),
    decoration: BoxDecoration(
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      borderRadius: BorderRadius.circular(8),
    ),
    child: Row(
      children: [
        Expanded(
          child: SelectableText(
            text,
            style: Theme.of(context).textTheme.bodySmall
                ?.copyWith(fontFamily: 'monospace'),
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
}
