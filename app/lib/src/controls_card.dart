import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import 'package:tawam/src/brand.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// Settings on the phone: whether the desktop may ring it and set its
/// controls, and Android's permission for brightness.
class PhoneControlsCard extends StatefulWidget {
  const PhoneControlsCard({super.key});

  @override
  State<PhoneControlsCard> createState() => _PhoneControlsCardState();
}

class _PhoneControlsCardState extends State<PhoneControlsCard>
    with WidgetsBindingObserver {
  bool? _enabled;
  bool? _brightness;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    phoneControlsEnabled().then(
      (v) => mounted ? setState(() => _enabled = v) : null,
      onError: (Object _) {},
    );
    _checkBrightness();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  // Back from Android's settings.
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) _checkBrightness();
  }

  Future<void> _checkBrightness() async {
    final can = await AndroidSystem.canSetBrightness();
    if (mounted) setState(() => _brightness = can);
  }

  Future<void> _set(bool v) async {
    setState(() => _enabled = v);
    try {
      await setPhoneControlsEnabled(enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _enabled = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final on = _enabled ?? false;
    return Card(
      key: const Key('phone-controls-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.tune_rounded, 'Phone controls'),
            SwitchListTile(
              key: const Key('phone-controls'),
              title: const Text(
                'Let your desktop control this phone’s settings',
              ),
              subtitle: const Text(
                'Ring it to find it, and set its ringer, volume, flashlight '
                'and brightness',
              ),
              value: on,
              onChanged: _enabled == null ? null : _set,
            ),
            if (on && _brightness == false)
              ListTile(
                key: const Key('phone-controls-brightness'),
                leading: const Icon(Icons.brightness_6_rounded),
                title: const Text('Allow brightness'),
                subtitle: const Text(
                  'Android asks you to allow “Modify system settings” first',
                ),
                onTap: AndroidSystem.openBrightnessSettings,
              ),
          ],
        ),
      ),
    );
  }
}

/// On the desktop: find a connected phone, and set its controls.
class DesktopPhoneControls extends StatefulWidget {
  const DesktopPhoneControls({
    super.key,
    required this.id,
    required this.controls,
  });

  final String id;
  final PhoneControlsState controls;

  @override
  State<DesktopPhoneControls> createState() => _DesktopPhoneControlsState();
}

class _DesktopPhoneControlsState extends State<DesktopPhoneControls> {
  /// While a slider is being dragged; the phone's word otherwise.
  double? _volume;
  double? _brightness;

  Future<void> _send(String control, int value) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await setPhoneControl(id: widget.id, control: control, value: value);
    } on AnyhowException catch (e) {
      messenger.showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.controls;
    final brightness = c.brightness;
    return Card(
      key: Key('controls-${widget.id}'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.tune_rounded, 'Phone controls'),
            ListTile(
              leading: Icon(
                c.ringing
                    ? Icons.notifications_active_rounded
                    : Icons.travel_explore_rounded,
              ),
              title: Text(c.ringing ? 'Ringing…' : 'Find my phone'),
              subtitle: const Text(
                'Rings loudly, even on silent, for a minute',
              ),
              trailing: FilledButton.tonal(
                key: Key('ring-${widget.id}'),
                onPressed: () => _send('ring', c.ringing ? 0 : 1),
                child: Text(c.ringing ? 'Stop' : 'Ring'),
              ),
            ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
              child: SegmentedButton<String>(
                key: Key('ringer-${widget.id}'),
                segments: const [
                  ButtonSegment(
                    value: 'normal',
                    icon: Icon(Icons.volume_up_rounded),
                    label: Text('Sound'),
                  ),
                  ButtonSegment(
                    value: 'vibrate',
                    icon: Icon(Icons.vibration_rounded),
                    label: Text('Vibrate'),
                  ),
                  ButtonSegment(
                    value: 'silent',
                    icon: Icon(Icons.volume_off_rounded),
                    label: Text('Silent'),
                  ),
                ],
                selected: {c.ringer},
                emptySelectionAllowed: true,
                onSelectionChanged: (picked) {
                  if (picked.isEmpty) return;
                  _send(
                    'ringer',
                    const {
                      'normal': 1,
                      'vibrate': 2,
                      'silent': 3,
                    }[picked.first]!,
                  );
                },
              ),
            ),
            ListTile(
              leading: const Icon(Icons.music_note_rounded),
              title: Slider(
                key: Key('media-volume-${widget.id}'),
                label: 'Media volume',
                max: 100,
                value: _volume ?? c.mediaVolume.toDouble(),
                onChanged: (v) => setState(() => _volume = v),
                onChangeEnd: (v) {
                  setState(() => _volume = null);
                  _send('media-volume', v.round());
                },
              ),
            ),
            if (brightness != null)
              ListTile(
                leading: const Icon(Icons.brightness_6_rounded),
                title: Slider(
                  key: Key('brightness-${widget.id}'),
                  label: 'Brightness',
                  max: 100,
                  value: _brightness ?? brightness.toDouble(),
                  onChanged: (v) => setState(() => _brightness = v),
                  onChangeEnd: (v) {
                    setState(() => _brightness = null);
                    _send('brightness', v.round());
                  },
                ),
              ),
            if (c.torchAvailable)
              SwitchListTile(
                key: Key('torch-${widget.id}'),
                secondary: const Icon(Icons.flashlight_on_rounded),
                title: const Text('Flashlight'),
                value: c.torch,
                onChanged: (on) => _send('torch', on ? 1 : 0),
              ),
          ],
        ),
      ),
    );
  }
}

/// Settings on the desktop: whether phones may lock it and put it to sleep.
class DesktopPowerCard extends StatefulWidget {
  const DesktopPowerCard({super.key});

  @override
  State<DesktopPowerCard> createState() => _DesktopPowerCardState();
}

class _DesktopPowerCardState extends State<DesktopPowerCard> {
  bool? _enabled;

  @override
  void initState() {
    super.initState();
    desktopPowerControl().then(
      (v) => mounted ? setState(() => _enabled = v) : null,
      onError: (Object _) {},
    );
  }

  Future<void> _set(bool v) async {
    setState(() => _enabled = v);
    try {
      await setDesktopPowerControl(enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _enabled = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    return Card(
      key: const Key('desktop-power-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.power_settings_new_rounded, 'Power'),
            SwitchListTile(
              key: const Key('desktop-power'),
              title: const Text(
                'Let your phone lock this desktop and put it to sleep',
              ),
              subtitle: const Text(
                'Waking it needs Wake-on-LAN turned on in this computer’s '
                'BIOS, and usually a network cable',
              ),
              value: _enabled ?? false,
              onChanged: _enabled == null ? null : _set,
            ),
          ],
        ),
      ),
    );
  }
}

/// On the phone's home screen: lock, sleep and wake the desktop.
class DesktopPowerActions extends StatelessWidget {
  const DesktopPowerActions({
    super.key,
    required this.canControl,
    required this.canWake,
  });

  final bool canControl;
  final bool canWake;

  Future<void> _run(
    BuildContext context,
    String done,
    Future<void> Function() action,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      await action();
      messenger.showSnackBar(SnackBar(content: Text(done)));
    } on AnyhowException catch (e) {
      messenger.showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    return Wrap(
      spacing: Space.s,
      children: [
        if (canControl) ...[
          ActionChip(
            key: const Key('lock-desktop'),
            avatar: const Icon(Icons.lock_rounded, size: 18),
            label: const Text('Lock desktop'),
            onPressed: () => _run(context, 'Asked it to lock', lockDesktop),
          ),
          ActionChip(
            key: const Key('sleep-desktop'),
            avatar: const Icon(Icons.bedtime_rounded, size: 18),
            label: const Text('Sleep'),
            onPressed: () => _run(context, 'Asked it to sleep', sleepDesktop),
          ),
        ],
        if (canWake && !canControl)
          ActionChip(
            key: const Key('wake-desktop'),
            avatar: const Icon(Icons.power_settings_new_rounded, size: 18),
            label: const Text('Wake desktop'),
            onPressed: () => _run(context, 'Sent a wake-up', wakeDesktop),
          ),
      ],
    );
  }
}
