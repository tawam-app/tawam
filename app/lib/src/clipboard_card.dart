import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/rust/api/phone.dart' show ClipboardSettings;
import 'package:tawam/src/ui.dart';

/// Clipboard sync switches, one per direction, for copies going by
/// themselves; "Send clipboard" works either way. Used on both devices:
/// [load] and [save] reach this device's settings, [changes] says when to
/// load them again (the other device changed them: they follow each other),
/// [here] and [there] name the devices ("phone", "desktop").
class ClipboardCard extends StatefulWidget {
  const ClipboardCard({
    super.key,
    required this.load,
    required this.save,
    required this.here,
    required this.there,
    this.changes,
    this.hint,
  });

  final Future<ClipboardSettings> Function() load;
  final Future<void> Function(ClipboardSettings) save;
  final String here;
  final String there;
  final Stream<Object?>? changes;

  /// Shown under the switches, e.g. how to send while the app is closed.
  final String? hint;

  @override
  State<ClipboardCard> createState() => _ClipboardCardState();
}

class _ClipboardCardState extends State<ClipboardCard> {
  ClipboardSettings? _settings;
  String? _error;
  StreamSubscription<Object?>? _changes;

  @override
  void initState() {
    super.initState();
    _load();
    _changes = widget.changes?.listen((_) => _load());
  }

  @override
  void dispose() {
    _changes?.cancel();
    super.dispose();
  }

  void _load() {
    widget.load().then(
      (s) => mounted ? setState(() => _settings = s) : null,
      onError: (Object e) => mounted ? setState(() => _error = '$e') : null,
    );
  }

  Future<void> _change(ClipboardSettings next) async {
    final before = _settings;
    setState(() => _settings = next);
    try {
      await widget.save(next);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _settings = before);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final s = _settings;
    return Card(
      key: const Key('clipboard-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.content_paste_rounded, 'Clipboard'),
            if (s == null)
              Padding(
                padding: const EdgeInsets.all(16),
                child: Text(_error ?? 'Loading…', style: textTheme.bodySmall),
              )
            else if (!s.available)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
                child: Text(
                  'This desktop doesn’t let apps use the clipboard in the '
                  'background, so clipboard sync is off here.',
                  style: textTheme.bodyMedium,
                ),
              )
            else ...[
              SwitchListTile(
                key: const Key('clipboard-send'),
                title: const Text('Send copies automatically'),
                subtitle: Text(
                  'What you copy here goes to your ${widget.there} by itself',
                ),
                value: s.send,
                onChanged: (v) => _change(
                  ClipboardSettings(
                    send: v,
                    receive: s.receive,
                    available: s.available,
                  ),
                ),
              ),
              SwitchListTile(
                key: const Key('clipboard-receive'),
                title: const Text('Receive copies automatically'),
                subtitle: Text(
                  'What you copy on your ${widget.there} lands here by itself',
                ),
                value: s.receive,
                onChanged: (v) => _change(
                  ClipboardSettings(
                    send: s.send,
                    receive: v,
                    available: s.available,
                  ),
                ),
              ),
              CardHint(
                'With these off, “Send clipboard” still sends a copy either '
                'way. Your ${widget.there} follows these switches.',
              ),
              if (widget.hint != null) CardHint(widget.hint!),
            ],
          ],
        ),
      ),
    );
  }
}
