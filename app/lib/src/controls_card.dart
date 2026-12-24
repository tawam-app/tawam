import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import 'package:tawam/src/brand.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// Settings on the phone: whether the desktop may ring it and set its
/// controls, and Android's permission for brightness.
class PhoneControlsCard extends StatefulWidget {
  const PhoneControlsCard({super.key, required this.desktopId});

  /// The desktop these switches are about.
  final String desktopId;

  @override
  State<PhoneControlsCard> createState() => _PhoneControlsCardState();
}

class _PhoneControlsCardState extends State<PhoneControlsCard>
    with WidgetsBindingObserver {
  String get _desktop => widget.desktopId;

  bool? _enabled;
  bool? _brightness;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    phoneControlsEnabled(desktopId: _desktop).then(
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
      await setPhoneControlsEnabled(desktopId: _desktop, enabled: v);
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
              subtitle: Text(
                phoneHas(PhoneFeature.ringer)
                    ? 'Ring it to find it, and set its ringer, volume, '
                          'flashlight and brightness'
                    : 'Ring it to find it, and set its flashlight and '
                          'brightness, while Tawam is open',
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
    final scheme = Theme.of(context).colorScheme;
    final brightness = c.brightness;
    final find = _ControlTile(
      key: Key('find-${widget.id}'),
      icon: c.ringing
          ? Icons.notifications_active_rounded
          : Icons.ring_volume_rounded,
      title: c.ringing ? 'Ringing…' : 'Find my phone',
      detail: c.ringing
          ? 'Stops by itself after a minute'
          : c.ringer == null
          ? 'Rings for a minute, while Tawam is open on it'
          : 'Rings loudly, even on silent, for a minute',
      detailLines: 2,
      active: c.ringing,
      trailing: FilledButton(
        key: Key('ring-${widget.id}'),
        style: c.ringing
            ? FilledButton.styleFrom(
                backgroundColor: scheme.onSecondaryContainer,
                foregroundColor: scheme.secondaryContainer,
              )
            : null,
        onPressed: () => _send('ring', c.ringing ? 0 : 1),
        child: Text(c.ringing ? 'Stop' : 'Ring'),
      ),
    );
    final torch = !c.torchAvailable
        ? null
        : _ControlTile(
            key: Key('torch-${widget.id}'),
            icon: c.torch
                ? Icons.flashlight_on_rounded
                : Icons.flashlight_off_rounded,
            title: 'Flashlight',
            detail: c.torch ? 'On' : 'Off',
            active: c.torch,
            toggle: true,
            onTap: () => _send('torch', c.torch ? 0 : 1),
          );
    final ringer = c.ringer;
    final mediaVolume = c.mediaVolume;
    final volume = mediaVolume == null
        ? null
        : _Level(
            sliderKey: Key('media-volume-${widget.id}'),
            icon: Icons.music_note_rounded,
            label: 'Media volume',
            value: _volume ?? mediaVolume.toDouble(),
            onChanged: (v) => setState(() => _volume = v),
            onChangeEnd: (v) {
              setState(() => _volume = null);
              _send('media-volume', v.round());
            },
          );
    final light = brightness == null
        ? null
        : _Level(
            sliderKey: Key('brightness-${widget.id}'),
            icon: Icons.brightness_6_rounded,
            label: 'Brightness',
            value: _brightness ?? brightness.toDouble(),
            onChanged: (v) => setState(() => _brightness = v),
            onChangeEnd: (v) {
              setState(() => _brightness = null);
              _send('brightness', v.round());
            },
          );
    return LayoutBuilder(
      key: Key('controls-${widget.id}'),
      builder: (context, constraints) {
        final wide = constraints.maxWidth >= 560;
        final first = volume ?? light;
        final levels = first == null
            ? null
            : _pair(
                wide,
                first,
                volume == null ? null : light,
                gap: wide ? Space.xxl : Space.s,
              );
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            const SectionHeader('Phone controls'),
            // Two and one of the action tiles' three columns.
            _pair(wide, find, torch, gap: Space.m, flex: 2),
            if (levels != null || ringer != null) ...[
              const SizedBox(height: Space.m),
              Card(
                margin: EdgeInsets.zero,
                child: Padding(
                  // Less at the bottom: the sliders bring their own.
                  padding: const EdgeInsets.fromLTRB(
                    Space.l,
                    Space.l,
                    Space.l,
                    Space.xs,
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      if (ringer != null)
                        _RingerPicker(
                          key: Key('ringer-${widget.id}'),
                          ringer: ringer,
                          onPick: (mode) => _send('ringer', mode),
                        ),
                      if (ringer != null && levels != null)
                        const SizedBox(height: Space.l),
                      ?levels,
                    ],
                  ),
                ),
              ),
            ],
            const SizedBox(height: Space.s),
          ],
        );
      },
    );
  }

  /// [first] and [second] side by side when there's room, else one over the
  /// other; [first] alone when there's no second.
  static Widget _pair(
    bool wide,
    Widget first,
    Widget? second, {
    required double gap,
    int flex = 1,
  }) {
    if (second == null) return first;
    if (!wide) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          first,
          SizedBox(height: gap),
          second,
        ],
      );
    }
    return LayoutBuilder(
      builder: (context, constraints) {
        final column = (constraints.maxWidth - gap * flex) / (flex + 1);
        return IntrinsicHeight(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(child: first),
              SizedBox(width: gap),
              SizedBox(width: column, child: second),
            ],
          ),
        );
      },
    );
  }
}

/// A flat tile: an icon in a tinted square, a name and a line beside it, and
/// maybe a button at its end. Mint while [active], like the action tiles.
class _ControlTile extends StatelessWidget {
  const _ControlTile({
    super.key,
    required this.icon,
    required this.title,
    required this.detail,
    this.detailLines = 1,
    this.active = false,
    this.toggle = false,
    this.trailing,
    this.onTap,
  });

  final IconData icon;
  final String title;
  final String detail;
  final int detailLines;
  final bool active;

  /// Pressing it turns something on or off, [active] being on.
  final bool toggle;
  final Widget? trailing;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final content = Padding(
      padding: const EdgeInsets.all(Space.l),
      child: Row(
        children: [
          Container(
            width: 40,
            height: 40,
            decoration: ShapeDecoration(
              color: active ? scheme.secondary : scheme.primaryContainer,
              shape: RoundedSuperellipseBorder(
                borderRadius: BorderRadius.circular(Corners.small),
              ),
            ),
            child: Icon(
              icon,
              color: active ? scheme.onSecondary : scheme.onPrimaryContainer,
            ),
          ),
          const SizedBox(width: Space.m),
          Expanded(
            child: Column(
              mainAxisAlignment: MainAxisAlignment.center,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.textTheme.titleSmall,
                ),
                const SizedBox(height: 2),
                Text(
                  detail,
                  maxLines: detailLines,
                  overflow: TextOverflow.ellipsis,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: active
                        ? scheme.onSecondaryContainer
                        : scheme.onSurfaceVariant,
                  ),
                ),
              ],
            ),
          ),
          if (trailing case final trailing?) ...[
            const SizedBox(width: Space.m),
            trailing,
          ],
        ],
      ),
    );
    final card = Card(
      margin: EdgeInsets.zero,
      color: active ? scheme.secondaryContainer : null,
      child: onTap == null ? content : InkWell(onTap: onTap, child: content),
    );
    if (onTap == null) return card;
    return MergeSemantics(
      child: Semantics(
        button: true,
        toggled: toggle ? active : null,
        child: Pressable(child: card),
      ),
    );
  }
}

/// Sound, vibrate or silent: a track with the phone's mode lifted out of it.
class _RingerPicker extends StatelessWidget {
  const _RingerPicker({super.key, required this.ringer, required this.onPick});

  /// The phone's mode; none is marked for one this doesn't know.
  final String ringer;

  /// Given the mode as `set_phone_control` takes it.
  final ValueChanged<int> onPick;

  static const _modes = [
    ('normal', 1, Icons.volume_up_rounded, 'Sound'),
    ('vibrate', 2, Icons.vibration_rounded, 'Vibrate'),
    ('silent', 3, Icons.volume_off_rounded, 'Silent'),
  ];

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final dark = scheme.brightness == Brightness.dark;
    return Container(
      padding: const EdgeInsets.all(Space.xs),
      decoration: ShapeDecoration(
        color: dark ? scheme.surface : scheme.surfaceContainer,
        shape: RoundedSuperellipseBorder(
          borderRadius: BorderRadius.circular(Corners.small + Space.xs),
        ),
      ),
      child: Row(
        children: [
          for (final (mode, value, icon, label) in _modes)
            Expanded(
              child: _segment(
                theme,
                dark: dark,
                icon: icon,
                label: label,
                chosen: mode == ringer,
                onTap: () => onPick(value),
              ),
            ),
        ],
      ),
    );
  }

  Widget _segment(
    ThemeData theme, {
    required bool dark,
    required IconData icon,
    required String label,
    required bool chosen,
    required VoidCallback onTap,
  }) {
    final scheme = theme.colorScheme;
    final color = chosen ? scheme.onSurface : scheme.onSurfaceVariant;
    return Semantics(
      button: true,
      selected: chosen,
      inMutuallyExclusiveGroup: true,
      child: Material(
        color: !chosen
            ? Colors.transparent
            : dark
            ? scheme.surfaceContainerHighest
            : scheme.surfaceContainerLowest,
        elevation: chosen && !dark ? 2 : 0,
        shadowColor: theme.cardTheme.shadowColor,
        shape: RoundedSuperellipseBorder(
          borderRadius: BorderRadius.circular(Corners.small),
        ),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: Space.s,
              vertical: Space.m,
            ),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.center,
              children: [
                Icon(icon, size: 20, color: chosen ? scheme.primary : color),
                const SizedBox(width: Space.s),
                Flexible(
                  child: Text(
                    label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.labelLarge?.copyWith(color: color),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// A percentage to drag: its name and figure over a slider as wide as them.
class _Level extends StatelessWidget {
  const _Level({
    required this.sliderKey,
    required this.icon,
    required this.label,
    required this.value,
    required this.onChanged,
    required this.onChangeEnd,
  });

  final Key sliderKey;
  final IconData icon;
  final String label;
  final double value;
  final ValueChanged<double> onChanged;
  final ValueChanged<double> onChangeEnd;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        // The slider says both to a screen reader.
        ExcludeSemantics(
          child: Row(
            children: [
              Icon(icon, size: 20, color: scheme.onSurfaceVariant),
              const SizedBox(width: Space.s),
              Expanded(
                child: Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.textTheme.titleSmall,
                ),
              ),
              Text(
                '${value.round()} %',
                style: theme.textTheme.bodyMedium?.copyWith(
                  color: scheme.onSurfaceVariant,
                  fontFeatures: const [FontFeature.tabularFigures()],
                ),
              ),
            ],
          ),
        ),
        SliderTheme(
          data: SliderThemeData(
            trackHeight: 8,
            inactiveTrackColor: scheme.surfaceContainerHighest,
            overlayShape: const RoundSliderOverlayShape(overlayRadius: 18),
          ),
          child: Semantics(
            label: label,
            child: Slider(
              key: sliderKey,
              padding: const EdgeInsets.symmetric(vertical: Space.m),
              max: 100,
              value: value,
              semanticFormatterCallback: (v) => '${v.round()} percent',
              onChanged: onChanged,
              onChangeEnd: onChangeEnd,
            ),
          ),
        ),
      ],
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

/// On the phone's home screen, under the send tiles: lock, sleep and wake the
/// desktop.
class DesktopPowerActions extends StatelessWidget {
  const DesktopPowerActions({
    super.key,
    required this.desktopId,
    required this.desktop,
    required this.canControl,
    required this.canWake,
  });

  final String desktopId;

  /// The desktop's name.
  final String desktop;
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
    if (!canControl) {
      if (!canWake) return const SizedBox.shrink();
      return _ControlTile(
        key: const Key('wake-desktop'),
        icon: Icons.power_settings_new_rounded,
        title: 'Wake $desktop',
        detail: 'If it’s asleep on this network',
        onTap: () => _run(
          context,
          'Sent a wake-up',
          () => wakeDesktop(desktopId: desktopId),
        ),
      );
    }
    return Row(
      children: [
        Expanded(
          child: _ControlTile(
            key: const Key('lock-desktop'),
            icon: Icons.lock_rounded,
            title: 'Lock',
            detail: desktop,
            onTap: () => _run(
              context,
              'Asked it to lock',
              () => lockDesktop(desktopId: desktopId),
            ),
          ),
        ),
        const SizedBox(width: Space.m),
        Expanded(
          child: _ControlTile(
            key: const Key('sleep-desktop'),
            icon: Icons.bedtime_rounded,
            title: 'Sleep',
            detail: desktop,
            onTap: () => _run(
              context,
              'Asked it to sleep',
              () => sleepDesktop(desktopId: desktopId),
            ),
          ),
        ),
      ],
    );
  }
}
