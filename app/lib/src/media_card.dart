import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/ui.dart';

/// What the desktop does with its media while a phone rings or is in a call.
enum _OnCall { pause, turnDown, nothing }

/// The desktop's media switches (docs/media.md): pausing or turning down for
/// the phone's calls, and showing what plays here on the phone.
class DesktopMediaCard extends StatefulWidget {
  const DesktopMediaCard({super.key, this.macos});

  /// Whether this is a Mac, which can't see or pause its own players; tests
  /// set it.
  final bool? macos;

  @override
  State<DesktopMediaCard> createState() => _DesktopMediaCardState();
}

class _DesktopMediaCardState extends State<DesktopMediaCard> {
  DesktopMediaSettings? _settings;

  /// The slider while it's dragged, saved when let go.
  double? _dragging;

  @override
  void initState() {
    super.initState();
    desktopMediaSettings().then(
      (s) => mounted ? setState(() => _settings = s) : null,
      onError: (Object _) {},
    );
  }

  Future<void> _save(DesktopMediaSettings next) async {
    final before = _settings;
    setState(() => _settings = next);
    try {
      await setDesktopMediaSettings(settings: next);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _settings = before);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  void _change({
    bool? pauseForCalls,
    bool? resumeAfterCall,
    bool? turnDown,
    int? callVolume,
    bool? share,
  }) {
    final s = _settings!;
    _save(
      DesktopMediaSettings(
        pauseForCalls: pauseForCalls ?? s.pauseForCalls,
        resumeAfterCall: resumeAfterCall ?? s.resumeAfterCall,
        turnDown: turnDown ?? s.turnDown,
        callVolume: callVolume ?? s.callVolume,
        turnDownAvailable: s.turnDownAvailable,
        share: share ?? s.share,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final macos = widget.macos ?? Platform.isMacOS;
    final s = _settings;
    final onCall = s == null || !s.pauseForCalls
        ? (s == null ? _OnCall.pause : _OnCall.nothing)
        : (s.turnDown ? _OnCall.turnDown : _OnCall.pause);
    final volume = _dragging ?? (s?.callVolume ?? 20).toDouble();
    return Card(
      key: const Key('desktop-media-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.music_note_rounded, 'Music and calls'),
            if (macos)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
                child: Text(
                  'Tawam can’t see what this Mac’s apps play: macOS has no '
                  'public way to. So it can’t pause them for calls or show '
                  'them on your phone, only turn the Mac down.',
                  key: const Key('desktop-media-macos'),
                  style: textTheme.bodyMedium,
                ),
              ),
            Padding(
              padding: const EdgeInsetsDirectional.fromSTEB(16, 4, 16, 0),
              child: Text(
                'When your phone rings',
                style: textTheme.titleMedium,
              ),
            ),
            Padding(
              padding: const EdgeInsetsDirectional.fromSTEB(16, 2, 16, 8),
              child: Text(
                'What music and videos playing here do, for phone calls and '
                'WhatsApp and other call apps alike',
                style: textTheme.bodyMedium,
              ),
            ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: SizedBox(
                width: double.infinity,
                child: SegmentedButton<_OnCall>(
                  key: const Key('desktop-media-on-call'),
                  showSelectedIcon: false,
                  segments: [
                    ButtonSegment(
                      value: _OnCall.pause,
                      enabled: !macos,
                      icon: const Icon(Icons.pause_rounded),
                      label: const Text(
                        'Pause',
                        key: Key('desktop-media-pause'),
                      ),
                    ),
                    const ButtonSegment(
                      value: _OnCall.turnDown,
                      icon: Icon(Icons.volume_down_rounded),
                      label: Text(
                        'Turn down',
                        key: Key('desktop-media-turn-down'),
                      ),
                    ),
                    const ButtonSegment(
                      value: _OnCall.nothing,
                      icon: Icon(Icons.music_note_rounded),
                      label: Text(
                        'Keep playing',
                        key: Key('desktop-media-nothing'),
                      ),
                    ),
                  ],
                  selected: {onCall},
                  onSelectionChanged: s == null
                      ? null
                      : (picked) => switch (picked.single) {
                          _OnCall.pause => _change(
                            pauseForCalls: true,
                            turnDown: false,
                          ),
                          _OnCall.turnDown => _change(
                            pauseForCalls: true,
                            turnDown: true,
                          ),
                          _OnCall.nothing => _change(pauseForCalls: false),
                        },
                ),
              ),
            ),
            const SizedBox(height: 4),
            if (onCall == _OnCall.pause && macos)
              Padding(
                padding: const EdgeInsetsDirectional.fromSTEB(16, 4, 16, 8),
                child: Text(
                  'A Mac can’t pause other apps, so nothing happens: pick '
                  'Turn down.',
                  key: const Key('desktop-media-no-pause'),
                  style: textTheme.bodySmall,
                ),
              )
            else if (onCall == _OnCall.pause)
              SwitchListTile(
                key: const Key('desktop-media-resume'),
                title: const Text('Play again after the call'),
                subtitle: const Text(
                  'Only what Tawam paused, and only if you didn’t play or '
                  'stop it yourself',
                ),
                value: s?.resumeAfterCall ?? true,
                onChanged: s == null
                    ? null
                    : (v) => _change(resumeAfterCall: v),
              ),
            if (onCall == _OnCall.turnDown && s != null) ...[
              Padding(
                padding: const EdgeInsetsDirectional.fromSTEB(16, 8, 16, 0),
                child: Row(
                  children: [
                    Expanded(
                      child: Text(
                        'Volume during calls',
                        style: textTheme.bodyLarge,
                      ),
                    ),
                    Text(
                      '${volume.round()} %',
                      key: const Key('desktop-media-volume-value'),
                      style: textTheme.bodyLarge,
                    ),
                  ],
                ),
              ),
              Slider(
                key: const Key('desktop-media-volume'),
                value: volume,
                min: 5,
                max: 90,
                divisions: 17,
                label: '${volume.round()} %',
                semanticFormatterCallback: (v) => '${v.round()} percent',
                onChanged: (v) => setState(() => _dragging = v),
                onChangeEnd: (v) {
                  setState(() => _dragging = null);
                  _change(callVolume: v.round());
                },
              ),
              Padding(
                padding: const EdgeInsetsDirectional.fromSTEB(16, 0, 16, 8),
                child: Text(
                  macos && s.turnDownAvailable
                      ? 'Once you answer, not while it rings. Of the Mac’s '
                            'whole volume, and back up after the call. If you '
                            'change it meanwhile, it stays where you put it.'
                      : macos
                      ? 'Tawam can’t reach this Mac’s output volume.'
                      : s.turnDownAvailable
                      ? 'Once you answer, not while it rings. Of each '
                            'app’s own volume, and back up after the call. An '
                            'app you turn up or down meanwhile stays where '
                            'you put it.'
                      : Platform.isWindows
                      ? 'Tawam can’t reach Windows’ app volumes, so it '
                            'pauses instead.'
                      : 'Tawam can’t reach this desktop’s sound server '
                            '(pactl is missing), so it pauses instead.',
                  key: const Key('desktop-media-volume-note'),
                  style: textTheme.bodySmall,
                ),
              ),
            ],
            SwitchListTile(
              key: const Key('desktop-media-share'),
              title: const Text('Show what’s playing here on your phone'),
              subtitle: Text(
                macos
                    ? 'Not on a Mac: Tawam can’t see what its apps play'
                    : 'A media notification on the phone, with play, pause '
                          'and skip',
              ),
              value: !macos && (s?.share ?? true),
              onChanged: s == null || macos ? null : (v) => _change(share: v),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
              child: Text(
                macos
                    ? 'What your phone plays shows in Control Center’s Now '
                          'Playing, with play, pause, skip and seek.'
                    : 'What your phone plays shows here as a player of its '
                          'own: your media keys and the desktop’s media '
                          'controls reach it.',
                style: textTheme.bodySmall,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The phone's media switch: whether what it plays shows on the desktop.
class PhoneMediaCard extends StatefulWidget {
  const PhoneMediaCard({super.key, required this.desktopId});

  /// The desktop these switches are about.
  final String desktopId;

  @override
  State<PhoneMediaCard> createState() => _PhoneMediaCardState();
}

class _PhoneMediaCardState extends State<PhoneMediaCard> {
  String get _desktop => widget.desktopId;

  bool? _share;

  @override
  void initState() {
    super.initState();
    mediaShareEnabled(desktopId: _desktop).then(
      (v) => mounted ? setState(() => _share = v) : null,
      onError: (Object _) {},
    );
  }

  Future<void> _set(bool v) async {
    setState(() => _share = v);
    try {
      await setMediaShareEnabled(desktopId: _desktop, enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _share = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    return Card(
      key: const Key('phone-media-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.music_note_rounded, 'Music and calls'),
            SwitchListTile(
              key: const Key('phone-media-share'),
              title: const Text('Show what’s playing on your desktop'),
              subtitle: const Text(
                'Pause and skip it with the desktop’s media keys and controls',
              ),
              value: _share ?? true,
              onChanged: _share == null ? null : _set,
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
              child: Text(
                'When a call rings, your desktop pauses or turns down its '
                'music, and brings it back after. What your desktop plays shows here as a '
                'media notification. Both need notification access.',
                style: textTheme.bodySmall,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
