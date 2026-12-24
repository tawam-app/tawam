import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui show ImageByteFormat, PixelFormat, Image;
import 'dart:ui' show AppExitResponse, decodeImageFromPixels;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/mirror_health.dart';
import 'package:tawam/src/rust/api/desktop.dart';

/// The whole of a mirror window (`tawam --mirror ID`): asks phone [id] to show
/// its screen (it asks its user), then shows it. tawamd hands over the video
/// as a pipe; the runner decodes it into a texture (linux/runner/mirror.cc,
/// windows/runner/mirror.cpp, macos/Runner/MirrorChannel.swift).
/// Closing the window ends it. When the phone allows control, the mouse
/// taps and swipes on it (right click is Back, middle click Home), the
/// keyboard types into it, and a bar has its buttons. An iPhone never
/// allows it: its window only shows the screen.
class MirrorWindow extends StatefulWidget {
  const MirrorWindow({
    super.key,
    required this.id,
    this.states,
    this.start = _start,
    this.stop = _stop,
    this.startSound = _startSound,
    this.stats = mirrorStats,
    this.channel = const MethodChannel('tawam/mirror'),
    this.macos,
  });

  /// The phone's device ID.
  final String id;

  /// tawamd's state; tests set it.
  final Stream<DesktopState>? states;

  /// Asks the phone and returns the video's file descriptor; tests replace it.
  final Future<int> Function(String id) start;
  final Future<void> Function() stop;

  /// Returns the sound's file descriptor; tests replace it.
  final Future<int> Function() startSound;

  /// How the video arrives; tests replace it.
  final Future<MirrorStats> Function() stats;

  /// The runner's decoder.
  final MethodChannel channel;

  /// Whether this is a Mac (⌘V pastes, other wheel steps); tests set it.
  final bool? macos;

  static Future<int> _start(String id) => startMirror(id: id);
  static Future<void> _stop() => stopMirror();
  static Future<int> _startSound() => startMirrorSound();

  @override
  State<MirrorWindow> createState() => _MirrorWindowState();
}

class _MirrorWindowState extends State<MirrorWindow> {
  StreamSubscription<DesktopState>? _states;
  late final AppLifecycleListener _lifecycle;
  String _phone = 'your phone';

  /// The phone is an iPhone: it asks in Tawam, and starts a broadcast.
  var _iphone = false;
  MirrorState? _mirror;

  /// The decoder's texture, once started.
  int? _texture;

  /// The picture's size, once the first frame is decoded.
  Size? _size;

  /// Starting failed, or the decoder did; in words.
  String? _error;

  var _starting = false;

  bool get _macos => widget.macos ?? Platform.isMacOS;

  /// Input goes to tawamd one call at a time, in order.
  Future<void> _sent = Future.value();

  /// The latest move not sent yet, while one is queued.
  Offset? _move;

  /// The sound is silenced here (the phone still sends it, for a recording).
  var _muted = false;

  /// The sound can't be played here; in words.
  String? _soundError;

  /// The left button is down on the picture.
  var _touching = false;

  final _focus = FocusNode(debugLabel: 'mirror');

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
    _focus.dispose();
    super.dispose();
  }

  void _state(DesktopState state) {
    if (!state.running) return;
    final phone = state.phones.where((p) => p.id == widget.id).firstOrNull;
    final mirror = state.mirror.phoneId == widget.id ? state.mirror : null;
    setState(() {
      if (phone != null) {
        _phone = phone.name;
        _iphone = phone.platform == 'ios';
      }
      _mirror = mirror;
    });
  }

  /// "2026-11-02 05.35.12": now, for a file's name.
  static String _stamp() {
    final now = DateTime.now();
    String two(int n) => n.toString().padLeft(2, '0');
    return '${now.year}-${two(now.month)}-${two(now.day)} '
        '${two(now.hour)}.${two(now.minute)}.${two(now.second)}';
  }

  void _tell(String text) {
    if (!mounted) return;
    ScaffoldMessenger.maybeOf(context)
      ?..removeCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(text)));
  }

  /// Saves the newest frame as a PNG with received files.
  Future<void> _screenshot() async {
    try {
      final shot = await widget.channel.invokeMethod<List<Object?>>(
        'screenshot',
      );
      if (shot == null) return _tell('There’s no picture yet');
      final done = Completer<ui.Image>();
      decodeImageFromPixels(
        shot[2]! as Uint8List,
        shot[0]! as int,
        shot[1]! as int,
        ui.PixelFormat.rgba8888,
        done.complete,
      );
      final image = await done.future;
      final png = await image.toByteData(format: ui.ImageByteFormat.png);
      image.dispose();
      final path =
          '${await desktopFilesDir()}${Platform.pathSeparator}'
          'Tawam screenshot ${_stamp()}.png';
      final file = await File(path).create(recursive: true, exclusive: true);
      await file.writeAsBytes(png!.buffer.asUint8List());
      _tell('Saved $path');
    } on Exception catch (e) {
      _tell('The screenshot couldn’t be saved: $e');
    }
  }

  /// Starts or stops saving the screen to a file; tawamd says where, here or
  /// in a notification if the session ends first.
  Future<void> _record(bool start) async {
    try {
      if (start) {
        await startMirrorRecording(stamp: _stamp());
      } else {
        final path = await stopMirrorRecording();
        if (path.isNotEmpty) _tell('Saved $path');
      }
    } on AnyhowException catch (e) {
      _tell(e.message);
    }
  }

  Future<dynamic> _fromRunner(MethodCall call) async {
    switch (call.method) {
      case 'size':
        final size = (call.arguments as List).cast<int>();
        setState(() => _size = Size(size[0].toDouble(), size[1].toDouble()));
        // The window takes the picture's shape: upright, or on its side
        // when the phone turns.
        final bar = (_mirror?.control.isNotEmpty ?? false) ? _barHeight : 0;
        widget.channel
            .invokeMethod<void>('fit', [...size, bar.toInt()])
            .catchError((_) {});
      // A stream ended before any picture (the phone said no) isn't one.
      case 'error' when _mirror?.state == 'running':
        setState(
          () => _error = 'The video couldn’t be decoded: ${call.arguments}',
        );
      case 'soundError':
        setState(() => _soundError = '${call.arguments}');
    }
  }

  Future<void> _begin() async {
    if (_starting) return;
    setState(() {
      _starting = true;
      _error = null;
      _size = null;
      _texture = null;
    });
    try {
      final fd = await widget.start(widget.id);
      final texture = await widget.channel.invokeMethod<int>('start', fd);
      if (mounted) setState(() => _texture = texture);
      await _beginSound();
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

  /// The picture goes on if the sound can't.
  Future<void> _beginSound() async {
    try {
      setState(() => _soundError = null);
      final fd = await widget.startSound();
      await widget.channel.invokeMethod<void>('startSound', fd);
      if (_muted) await widget.channel.invokeMethod<void>('soundMuted', true);
    } on AnyhowException catch (e) {
      if (mounted) setState(() => _soundError = e.message);
    } on PlatformException catch (e) {
      if (mounted) setState(() => _soundError = e.message ?? e.code);
    } on MissingPluginException catch (e) {
      if (mounted) setState(() => _soundError = e.message);
    }
  }

  void _mute(bool muted) {
    setState(() => _muted = muted);
    widget.channel
        .invokeMethod<void>('soundMuted', muted)
        .catchError((Object _) {});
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

  bool get _control => _mirror?.control == 'ready';

  void _send(Future<void> Function() call) {
    _sent = _sent.then((_) => call()).catchError((Object _) {});
  }

  /// [local] in a picture of [size], as fractions of it.
  static Offset _fraction(Offset local, Size size) => Offset(
    (local.dx / size.width).clamp(0.0, 1.0),
    (local.dy / size.height).clamp(0.0, 1.0),
  );

  void _pointer(String action, Offset at) =>
      _send(() => mirrorPointer(action: action, x: at.dx, y: at.dy));

  void _down(PointerDownEvent e, Size size) {
    _focus.requestFocus();
    if (!_control) return;
    if (e.buttons & kSecondaryMouseButton != 0) {
      _button('back');
    } else if (e.buttons & kMiddleMouseButton != 0) {
      _button('home');
    } else if (e.buttons & kPrimaryButton != 0) {
      _touching = true;
      _pointer('down', _fraction(e.localPosition, size));
    }
  }

  void _moved(PointerMoveEvent e, Size size) {
    if (!_touching) return;
    final queued = _move != null;
    _move = _fraction(e.localPosition, size);
    if (queued) return;
    _send(() {
      final at = _move!;
      _move = null;
      return mirrorPointer(action: 'move', x: at.dx, y: at.dy);
    });
  }

  void _up(PointerEvent e, Size size, {bool cancel = false}) {
    if (!_touching) return;
    _touching = false;
    _pointer(cancel ? 'cancel' : 'up', _fraction(e.localPosition, size));
  }

  void _signal(PointerSignalEvent e, Size size) {
    if (!_control || e is! PointerScrollEvent) return;
    final at = _fraction(e.localPosition, size);
    // Pixels a wheel notch: about 53 from Flutter's Linux embedder, 40 a
    // line from its macOS one.
    final notch = _macos ? 40 : 53;
    final dx = e.scrollDelta.dx / notch;
    final dy = e.scrollDelta.dy / notch;
    _send(() => mirrorScroll(x: at.dx, y: at.dy, dx: dx, dy: dy));
  }

  void _button(String name) => _send(() => mirrorButton(name: name));

  static final _keys = {
    LogicalKeyboardKey.enter: 'enter',
    LogicalKeyboardKey.numpadEnter: 'enter',
    LogicalKeyboardKey.backspace: 'backspace',
    LogicalKeyboardKey.delete: 'delete',
    LogicalKeyboardKey.arrowLeft: 'left',
    LogicalKeyboardKey.arrowRight: 'right',
  };

  KeyEventResult _key(FocusNode node, KeyEvent e) {
    if (!_control || e is KeyUpEvent) return KeyEventResult.ignored;
    final keyboard = HardwareKeyboard.instance;
    final key = _keys[e.logicalKey];
    if (key != null) {
      _send(() => mirrorKey(name: key));
      return KeyEventResult.handled;
    }
    final paste = _macos ? keyboard.isMetaPressed : keyboard.isControlPressed;
    if (paste && e.logicalKey == LogicalKeyboardKey.keyV) {
      _send(() async {
        final text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
        if (text != null && text.isNotEmpty) await mirrorText(text: text);
      });
      return KeyEventResult.handled;
    }
    final character = e.character;
    if (character == null ||
        keyboard.isControlPressed ||
        keyboard.isAltPressed ||
        keyboard.isMetaPressed ||
        character.runes.any((c) => c < 0x20 || c == 0x7f)) {
      return KeyEventResult.ignored;
    }
    _send(() => mirrorText(text: character));
    return KeyEventResult.handled;
  }

  /// The phone's buttons, under the picture.
  static const _barHeight = 48.0;

  static String _sentence(String s) =>
      s.isEmpty ? s : '${s[0].toUpperCase()}${s.substring(1)}.';

  @override
  Widget build(BuildContext context) {
    final state = _mirror?.state ?? '';
    final texture = _texture;
    final size = _size;
    if (_error == null &&
        state == 'running' &&
        texture != null &&
        size != null) {
      final picture = ColoredBox(
        color: Colors.black,
        child: Center(
          child: AspectRatio(
            aspectRatio: size.width / size.height,
            child: LayoutBuilder(
              builder: (context, box) {
                final shown = box.biggest;
                return Listener(
                  key: const Key('mirror-picture'),
                  onPointerDown: (e) => _down(e, shown),
                  onPointerMove: (e) => _moved(e, shown),
                  onPointerUp: (e) => _up(e, shown),
                  onPointerCancel: (e) => _up(e, shown, cancel: true),
                  onPointerSignal: (e) => _signal(e, shown),
                  child: Texture(textureId: texture),
                );
              },
            ),
          ),
        ),
      );
      return Focus(
        focusNode: _focus,
        autofocus: true,
        onKeyEvent: _key,
        child: Column(
          children: [
            Expanded(
              child: Stack(
                fit: StackFit.expand,
                children: [
                  picture,
                  Positioned(
                    top: 8,
                    right: 8,
                    child: MirrorHealth(stats: widget.stats),
                  ),
                ],
              ),
            ),
            if (_mirror?.control case final control? when control.isNotEmpty)
              _bar(context, control),
          ],
        ),
      );
    }
    return Scaffold(body: Center(child: _message(context, state)));
  }

  /// The phone's buttons, or why there are none.
  Widget _bar(BuildContext context, String control) {
    final dimmed = _mirror?.dimmed ?? false;
    final scheme = Theme.of(context).colorScheme;
    final hint = switch (control) {
      'ready' => null,
      'off' =>
        'To control $_phone from here, turn on “Let your desktop control '
            'this screen” in Tawam on it.',
      _ =>
        'To control $_phone from here, turn on “Tawam control” in its '
            'accessibility settings.',
    };
    Widget button(String name, IconData icon, String tooltip) => IconButton(
      key: Key('mirror-$name'),
      visualDensity: VisualDensity.compact,
      icon: Icon(icon),
      tooltip: tooltip,
      onPressed: () => _button(name),
    );
    final recording = _mirror?.recording ?? false;
    final soundError = _soundError;
    final sound = _mirror?.sound ?? '';
    final soundOff = switch (sound) {
      'on' when soundError != null => 'The sound can’t play here: $soundError',
      'off' => 'No sound: “Send the phone’s sound” is off in Tawam on $_phone',
      'not-allowed' =>
        'No sound: Tawam needs Android’s permission on $_phone. Allow it in '
            'Tawam’s App info, under Microphone',
      'unsupported' => 'No sound: $_phone needs Android 10 or newer',
      'failed' => 'No sound: $_phone couldn’t capture it',
      _ => null,
    };
    final captures = [
      if (soundOff != null)
        Tooltip(
          message: soundOff,
          child: Icon(
            Icons.volume_off_rounded,
            key: const Key('mirror-no-sound'),
            color: scheme.outline,
          ),
        )
      else if (sound == 'on')
        IconButton(
          key: const Key('mirror-mute'),
          visualDensity: VisualDensity.compact,
          isSelected: _muted,
          icon: const Icon(Icons.volume_up_rounded),
          selectedIcon: const Icon(Icons.volume_off_rounded),
          tooltip: _muted
              ? 'Play the phone’s sound'
              : 'Silence the phone’s sound',
          onPressed: () => _mute(!_muted),
        ),
      IconButton(
        key: const Key('mirror-screenshot'),
        visualDensity: VisualDensity.compact,
        icon: const Icon(Icons.photo_camera_rounded),
        tooltip: 'Save a screenshot',
        onPressed: _screenshot,
      ),
      IconButton(
        key: const Key('mirror-record'),
        visualDensity: VisualDensity.compact,
        isSelected: recording,
        icon: const Icon(Icons.fiber_manual_record_outlined),
        selectedIcon: Icon(Icons.stop_circle_rounded, color: scheme.error),
        tooltip: recording
            ? 'Stop recording'
            : sound == 'on'
            ? 'Record the screen and its sound'
            : 'Record the screen',
        onPressed: () => _record(!recording),
      ),
    ];
    return Material(
      color: scheme.surfaceContainer,
      child: SizedBox(
        height: _barHeight,
        child: hint != null
            ? Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12),
                child: Row(
                  children: [
                    Icon(Icons.touch_app_rounded, color: scheme.outline),
                    const SizedBox(width: 8),
                    Expanded(
                      // A phone's window is narrow: all of it on hover.
                      child: Tooltip(
                        message: hint,
                        child: Text(
                          hint,
                          key: const Key('mirror-control-hint'),
                          maxLines: 3,
                          overflow: TextOverflow.ellipsis,
                          style: Theme.of(context).textTheme.bodySmall,
                        ),
                      ),
                    ),
                    ...captures,
                  ],
                ),
              )
            : Row(
                mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                children: [
                  button('back', Icons.arrow_back_rounded, 'Back'),
                  button('home', Icons.circle_rounded, 'Home'),
                  button('recents', Icons.crop_square_rounded, 'Recent apps'),
                  button(
                    'notifications',
                    Icons.notifications_rounded,
                    'Notifications',
                  ),
                  IconButton(
                    key: const Key('mirror-dim'),
                    isSelected: dimmed,
                    icon: const Icon(Icons.brightness_low_rounded),
                    selectedIcon: const Icon(Icons.brightness_3_rounded),
                    tooltip: dimmed
                        ? 'Brighten the phone'
                        : 'Dim the phone (this picture stays bright)',
                    visualDensity: VisualDensity.compact,
                    onPressed: () => _send(() => mirrorDim(dim: !dimmed)),
                  ),
                  ...captures,
                ],
              ),
      ),
    );
  }

  Widget _message(BuildContext context, String state) {
    final textTheme = Theme.of(context).textTheme;
    final error = _error;
    final (String title, String? detail, bool again) = switch (state) {
      _ when error != null => ('Can’t show the screen', error, true),
      'stopped' => ('Screen sharing stopped', _mirror?.detail, true),
      'running' => ('Waiting for the picture…', null, false),
      'asking' when _iphone => (
        'Accept on $_phone',
        'Open Tawam on your iPhone, tap “Continue”, then “Start Broadcast”.',
        false,
      ),
      'asking' => (
        'Accept on $_phone',
        'Tap “Show screen” in the notification on your phone, then let '
            'Android start recording.',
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
            Icons.smartphone_rounded,
            size: 48,
            color: Theme.of(context).colorScheme.primary,
          ),
          const SizedBox(height: 16),
          Text(
            title,
            key: const Key('mirror-title'),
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
              key: const Key('mirror-again'),
              onPressed: _starting ? null : _begin,
              child: const Text('Try again'),
            ),
          ],
        ],
      ),
    );
  }
}
