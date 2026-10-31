import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/rust/api/phone.dart' show ClipboardSettings;
import 'package:tawam/src/ui.dart';

/// Clipboard sync switches, one per direction. Used on both devices: [load]
/// and [save] reach this device's settings, [here] and [there] name the
/// devices ("phone", "desktop").
class ClipboardCard extends StatefulWidget {
  const ClipboardCard({
    super.key,
    required this.load,
    required this.save,
    required this.here,
    required this.there,
    this.hint,
  });

  final Future<ClipboardSettings> Function() load;
  final Future<void> Function(ClipboardSettings) save;
  final String here;
  final String there;

  /// Shown under the switches, e.g. how to send while the app is closed.
  final String? hint;

  @override
  State<ClipboardCard> createState() => _ClipboardCardState();
}

class _ClipboardCardState extends State<ClipboardCard> {
  ClipboardSettings? _settings;
  String? _error;

  @override
  void initState() {
    super.initState();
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
                title: Text('Send this ${widget.here}’s copies'),
                subtitle: Text(
                  'What you copy here goes to your ${widget.there}',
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
                title: Text('Receive your ${widget.there}’s copies'),
                subtitle: Text(
                  'What you copy there lands on this ${widget.here}',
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
              if (widget.hint != null)
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
                  child: Text(widget.hint!, style: textTheme.bodySmall),
                ),
            ],
          ],
        ),
      ),
    );
  }
}
