import 'package:camera/camera.dart';
import 'package:flutter/material.dart';
import 'package:tawam/src/explain.dart';
import 'package:tawam/src/rust/api/qr.dart';
import 'package:tawam/src/system.dart';

/// Opens the camera until it sees a Tawam pairing QR code; returns its link,
/// or null if the user backs out or would rather pair by code. Before
/// Android asks for the camera, it says why; once Android won't ask again,
/// it points to App info.
///
/// Frames are read in Rust (`decode_qr`, with rqrr): no scanner library, so
/// no Google ML Kit, nothing sent anywhere, and F-Droid can build it.
Future<String?> scanPairingCode(BuildContext context) => Navigator.push<String>(
  context,
  MaterialPageRoute(builder: (_) => const _ScanScreen()),
);

/// Why there's no picture.
enum _Problem { denied, noCamera }

class _ScanScreen extends StatefulWidget {
  const _ScanScreen();

  @override
  State<_ScanScreen> createState() => _ScanScreenState();
}

class _ScanScreenState extends State<_ScanScreen> {
  CameraController? _camera;
  _Problem? _problem;
  late final AppLifecycleListener _lifecycle;

  /// Why the camera is wanted, while Android hasn't allowed it.
  Explanation? _explaining;

  /// A frame is being read; frames that arrive meanwhile are dropped.
  var _decoding = false;
  var _done = false;
  var _wrongCode = false;

  @override
  void initState() {
    super.initState();
    // Android takes the camera away in the background: let go, then reopen.
    _lifecycle = AppLifecycleListener(onHide: _close, onShow: _open);
    _open();
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    _close();
    super.dispose();
  }

  Future<void> _open() async {
    if (_camera != null || _done) return;
    final permission = await AndroidSystem.permissionState(
      AndroidPermission.camera,
    );
    if (!mounted) return;
    if (permission == PermissionState.ask ||
        permission == PermissionState.blocked) {
      setState(
        () => _explaining = permission == PermissionState.blocked
            ? Explanation.scanBlocked
            : Explanation.scan,
      );
      return;
    }
    setState(() => _explaining = null);
    try {
      final cameras = await availableCameras();
      if (cameras.isEmpty) {
        if (mounted) setState(() => _problem = _Problem.noCamera);
        return;
      }
      final back = cameras.firstWhere(
        (c) => c.lensDirection == CameraLensDirection.back,
        orElse: () => cameras.first,
      );
      // Medium (about 720×480) is plenty for a code on a screen, and quick to read.
      final camera = CameraController(
        back,
        ResolutionPreset.medium,
        enableAudio: false,
        imageFormatGroup: ImageFormatGroup.yuv420,
      );
      await camera.initialize();
      if (!mounted || _done) {
        await camera.dispose();
        return;
      }
      await camera.startImageStream(_onFrame);
      setState(() {
        _camera = camera;
        _problem = null;
      });
    } on CameraException catch (e) {
      if (!mounted) return;
      setState(
        () => _problem = e.code.contains('Denied') || e.code.contains('denied')
            ? _Problem.denied
            : _Problem.noCamera,
      );
    }
  }

  /// The explanation's button: Android's dialog, or App info.
  Future<void> _allow() async {
    if (_explaining == Explanation.scanBlocked) {
      // Back from App info, _open looks again.
      await AndroidSystem.openAppInfo();
      return;
    }
    await AndroidSystem.requestPermission(AndroidPermission.camera);
    await _open();
  }

  Future<void> _close() async {
    final camera = _camera;
    _camera = null;
    if (camera == null) return;
    if (mounted) setState(() {});
    await camera.dispose();
  }

  Future<void> _onFrame(CameraImage frame) async {
    if (_decoding || _done || frame.planes.isEmpty) return;
    _decoding = true;
    try {
      // YUV's first plane is brightness: all a QR code needs.
      final luma = frame.planes.first;
      final text = await decodeQr(
        width: frame.width,
        height: frame.height,
        rowStride: luma.bytesPerRow,
        luma: luma.bytes,
      );
      if (text == null || !mounted || _done) return;
      if (text.startsWith('tawam://pair?')) {
        _done = true;
        await _close();
        if (mounted) Navigator.pop(context, text);
      } else if (!_wrongCode) {
        setState(() => _wrongCode = true);
      }
    } finally {
      _decoding = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final camera = _camera;
    final problem = _problem;
    return Scaffold(
      appBar: AppBar(title: const Text('Scan the QR code')),
      body: Column(
        children: [
          Expanded(
            child: Center(
              child: _explaining != null
                  ? _Explaining(
                      explanation: _explaining!,
                      onAllow: _allow,
                      onByCode: () => Navigator.pop(context),
                    )
                  : problem != null
                  ? Padding(
                      padding: const EdgeInsets.all(24),
                      child: Text(
                        problem == _Problem.denied
                            ? 'Tawam needs the camera to scan the code. Allow '
                                  'it in Android’s settings, or go back and '
                                  'type the code instead.'
                            : 'The camera isn’t available. Go back and type '
                                  'the code instead.',
                        textAlign: TextAlign.center,
                        style: theme.textTheme.bodyMedium,
                      ),
                    )
                  : camera == null
                  ? const CircularProgressIndicator()
                  : CameraPreview(camera),
            ),
          ),
          if (_explaining == null)
            Padding(
              padding: const EdgeInsets.all(24),
              child: Text(
                _wrongCode
                    ? 'That’s not a Tawam code. On the desktop, open Tawam and '
                          'click “Pair a phone”.'
                    : 'Point the camera at the code in the Tawam window on your '
                          'desktop.',
                textAlign: TextAlign.center,
                style: theme.textTheme.bodyMedium,
              ),
            ),
        ],
      ),
    );
  }
}

/// What the camera is for, in place of the picture, with the way out.
class _Explaining extends StatelessWidget {
  const _Explaining({
    required this.explanation,
    required this.onAllow,
    required this.onByCode,
  });

  final Explanation explanation;
  final VoidCallback onAllow;
  final VoidCallback onByCode;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return SingleChildScrollView(
      padding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 420),
        child: Column(
          key: const Key('scan-explain'),
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              Icons.qr_code_scanner_rounded,
              size: 48,
              color: theme.colorScheme.primary,
            ),
            const SizedBox(height: 16),
            Text(
              explanation.title,
              textAlign: TextAlign.center,
              style: theme.textTheme.headlineSmall,
            ),
            const SizedBox(height: 12),
            for (final paragraph in explanation.body)
              Padding(
                padding: const EdgeInsets.only(bottom: 8),
                child: Text(
                  paragraph,
                  textAlign: TextAlign.center,
                  style: theme.textTheme.bodyLarge?.copyWith(
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                ),
              ),
            const SizedBox(height: 16),
            FilledButton(
              key: const Key('scan-allow'),
              style: FilledButton.styleFrom(
                minimumSize: const Size.fromHeight(52),
              ),
              onPressed: onAllow,
              child: Text(explanation.action),
            ),
            const SizedBox(height: 8),
            TextButton(
              key: const Key('scan-by-code'),
              onPressed: onByCode,
              child: const Text('Pair by code'),
            ),
          ],
        ),
      ),
    );
  }
}
