import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// The phone's switches for screen mirroring, for control from the desktop's
/// mirror window, and for the camera as the desktop's webcam. An iPhone
/// can't be controlled, so it has no control switch.
class PhoneMirrorCard extends StatefulWidget {
  const PhoneMirrorCard({super.key, required this.desktopId});

  /// The desktop these switches are about.
  final String desktopId;

  @override
  State<PhoneMirrorCard> createState() => _PhoneMirrorCardState();
}

class _PhoneMirrorCardState extends State<PhoneMirrorCard>
    with WidgetsBindingObserver {
  String get _desktop => widget.desktopId;

  bool? _enabled;
  bool? _sound;
  bool? _control;
  bool? _camera;

  /// Tawam's accessibility service is on in Android's settings; null when
  /// unknown (not Android).
  bool? _serviceOn;

  /// Android refused the camera, or the sound's "microphone", for good:
  /// the switch shows off, with the way to allow it.
  var _cameraBlocked = false;
  var _soundBlocked = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    screenMirrorEnabled(desktopId: _desktop).then(
      (v) => mounted ? setState(() => _enabled = v) : null,
      onError: (Object _) {},
    );
    screenSoundEnabled(desktopId: _desktop).then(
      (v) => mounted ? setState(() => _sound = v) : null,
      onError: (Object _) {},
    );
    screenControlEnabled(desktopId: _desktop).then(
      (v) => mounted ? setState(() => _control = v) : null,
      onError: (Object _) {},
    );
    cameraEnabled(desktopId: _desktop).then(
      (v) => mounted ? setState(() => _camera = v) : null,
      onError: (Object _) {},
    );
    _checkService();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  // Back from Android's settings.
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) _checkService();
  }

  Future<void> _checkService() async {
    final (on, camera, sound, iosCamera) = await (
      AndroidSystem.isControlServiceOn(),
      AndroidSystem.permissionState(AndroidPermission.camera),
      AndroidSystem.permissionState(AndroidPermission.sound),
      AndroidSystem.iosCameraBlocked(),
    ).wait;
    if (!mounted) return;
    setState(() {
      _serviceOn = on;
      _cameraBlocked = camera == PermissionState.blocked || iosCamera == true;
      _soundBlocked = sound == PermissionState.blocked;
    });
  }

  Future<void> _set(bool v) async {
    setState(() => _enabled = v);
    try {
      await setScreenMirrorEnabled(desktopId: _desktop, enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _enabled = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  Future<void> _setSound(bool v) async {
    setState(() => _sound = v);
    try {
      await setScreenSoundEnabled(desktopId: _desktop, enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _sound = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  Future<void> _setCamera(bool v) async {
    setState(() => _camera = v);
    try {
      await setCameraEnabled(desktopId: _desktop, enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _camera = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  Future<void> _setControl(bool v) async {
    if (v && !await _explain()) return;
    setState(() => _control = v);
    try {
      await setScreenControlEnabled(desktopId: _desktop, enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _control = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
      return;
    }
    if (v && _serviceOn == false) {
      await AndroidSystem.openAccessibilitySettings();
    }
  }

  /// What control means, before it's turned on. True to go ahead.
  Future<bool> _explain() async {
    final go = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Let your desktop control this phone?'),
        content: const SingleChildScrollView(
          child: Text(
            'While you show this screen on your desktop, its mirror window can '
            'tap, swipe, press Back and Home, and type into the field you’re '
            'in, as if you were using the phone.\n\n'
            'For that, Tawam uses an Android accessibility service, '
            '“Tawam control”, which you turn on in Android’s settings next. '
            'It acts only on what your desktop sends while screen sharing '
            'runs, reads only the field being typed into (to put the text at '
            'the cursor), and keeps nothing.\n\n'
            'Turn it off here or in Android’s settings at any time.',
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const Key('phone-control-agree'),
            onPressed: () => Navigator.pop(context, true),
            child: const Text('Turn on'),
          ),
        ],
      ),
    );
    return go ?? false;
  }

  @override
  Widget build(BuildContext context) {
    final mirror = phoneHas(PhoneFeature.mirror);
    final needsService =
        !phoneOnIos &&
        (_enabled ?? false) &&
        (_control ?? false) &&
        _serviceOn == false;
    return Card(
      key: const Key('phone-mirror-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            mirror
                ? const CardTitle(
                    Icons.screen_share_rounded,
                    'Screen and camera',
                  )
                : const CardTitle(Icons.videocam_rounded, 'Camera'),
            if (mirror) ..._mirrorSwitches(needsService),
            if (phoneHas(PhoneFeature.webcam)) ..._cameraSwitch(),
          ],
        ),
      ),
    );
  }

  List<Widget> _mirrorSwitches(bool needsService) => [
    SwitchListTile(
      key: const Key('phone-mirror'),
      title: const Text('Let your desktop show this screen'),
      subtitle: Text(
        phoneOnIos
            ? 'Your desktop asks first, and you say yes here each time'
            : 'Your desktop asks first, and Android asks you each time',
      ),
      value: _enabled ?? false,
      onChanged: _enabled == null ? null : _set,
    ),
    SwitchListTile(
      key: const Key('phone-sound'),
      title: const Text('Send the phone’s sound'),
      subtitle: Text(
        phoneOnIos
            ? 'What apps are playing, while you show this screen. Never the '
                  'microphone.'
            : 'What apps are playing, while you show this screen. Android 10 '
                  'or newer. Android calls its permission “microphone”, but '
                  'Tawam never uses the microphone.',
      ),
      value: (_enabled ?? false) && (_sound ?? false) && !_soundBlocked,
      onChanged: _sound == null || !(_enabled ?? false) || _soundBlocked
          ? null
          : _setSound,
    ),
    if ((_enabled ?? false) && (_sound ?? false) && _soundBlocked)
      const _Blocked(
        key: Key('phone-sound-blocked'),
        text:
            'Android doesn’t allow it: Tawam needs the permission '
            'Android calls “microphone” (in App info, Permissions).',
      ),
    if (!phoneOnIos)
      SwitchListTile(
        key: const Key('phone-control'),
        title: const Text('Let your desktop control this screen'),
        subtitle: const Text(
          'Tap, swipe and type from the mirror window while you show it',
        ),
        value: (_enabled ?? false) && (_control ?? false),
        onChanged: _control == null || !(_enabled ?? false)
            ? null
            : _setControl,
      ),
    if (needsService)
      ListTile(
        key: const Key('phone-control-service'),
        leading: const Icon(Icons.accessibility_new_rounded),
        title: const Text('Turn on “Tawam control”'),
        subtitle: const Text(
          'In Android’s accessibility settings (under Downloaded or '
          'Installed apps). If it’s greyed out, allow restricted '
          'settings in Tawam’s App info first.',
        ),
        onTap: AndroidSystem.openAccessibilitySettings,
      ),
  ];

  List<Widget> _cameraSwitch() => [
    SwitchListTile(
      key: const Key('phone-camera'),
      title: const Text('Let your desktop use this camera'),
      subtitle: Text(
        phoneOnIos
            ? 'As a webcam for its video calls, while Tawam is open; you say '
                  'yes here each time'
            : 'As a webcam for its video calls; you say yes here each time',
      ),
      value: (_camera ?? false) && !_cameraBlocked,
      onChanged: _camera == null || _cameraBlocked ? null : _setCamera,
    ),
    if ((_camera ?? false) && _cameraBlocked)
      _Blocked(
        key: const Key('phone-camera-blocked'),
        text: phoneOnIos
            ? 'iOS doesn’t allow the camera. Allow it in Settings, under '
                  'Tawam.'
            : 'Android doesn’t allow the camera. Allow it in App info, '
                  'under Permissions.',
      ),
  ];
}

/// A feature that's on, but the phone refused its permission for good.
class _Blocked extends StatelessWidget {
  const _Blocked({super.key, required this.text});

  final String text;

  @override
  Widget build(BuildContext context) => ListTile(
    leading: const Icon(Icons.block_rounded),
    subtitle: Text(text),
    trailing: const TextButton(
      onPressed: AndroidSystem.openAppInfo,
      child: Text('Allow'),
    ),
  );
}
