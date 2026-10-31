import 'dart:ui' show AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/rust/api/desktop.dart';

/// Whether [text] looks like a number to call: digits with the separators
/// people write, at least a few of them. tawamd checks it properly.
bool looksLikeNumber(String text) {
  final t = text.trim();
  return RegExp(
        r'^(tel:)?\+?[\d\s\-.()/]+$',
        caseSensitive: false,
      ).hasMatch(t) &&
      RegExp(r'\d').allMatches(t).length >= 3;
}

/// Asks for a number and sends it to a phone, which shows it to tap and
/// fills in its dialer. Filled in from [number], else from the clipboard
/// when that holds one. With more than one phone, it asks which.
class CallDialog extends StatefulWidget {
  const CallDialog({
    super.key,
    required this.phones,
    this.id,
    this.number,
    this.close,
  });

  /// The confirmed phones to pick from.
  final List<PairedPhone> phones;

  /// The phone picked to begin with; else a connected one.
  final String? id;

  final String? number;

  /// In a window of its own ([CallWindow]): fills it, and this closes it,
  /// true once sent. Otherwise a dialog that pops with that.
  final void Function(bool sent)? close;

  @override
  State<CallDialog> createState() => _CallDialogState();
}

class _CallDialogState extends State<CallDialog> {
  final _number = TextEditingController();
  String? _picked;
  String? _error;
  var _sending = false;

  @override
  void initState() {
    super.initState();
    final number = widget.number;
    if (number != null) {
      // A clicked link may be percent-encoded ("tel:+1%20555…").
      final bare = number.replaceFirst(
        RegExp('^tel:', caseSensitive: false),
        '',
      );
      try {
        _number.text = Uri.decodeComponent(bare);
      } on ArgumentError {
        _number.text = bare;
      }
      return;
    }
    Clipboard.getData(Clipboard.kTextPlain).then((data) {
      final text = data?.text?.trim() ?? '';
      if (mounted && _number.text.isEmpty && looksLikeNumber(text)) {
        _number.text = text;
      }
    }, onError: (Object _) {});
  }

  @override
  void dispose() {
    _number.dispose();
    super.dispose();
  }

  PairedPhone? get _phone {
    final phones = widget.phones;
    final id = _picked ?? widget.id;
    return phones.where((p) => p.id == id).firstOrNull ??
        phones.where((p) => p.connected).firstOrNull ??
        phones.firstOrNull;
  }

  Future<void> _send() async {
    final phone = _phone;
    final number = _number.text.trim();
    if (phone == null || number.isEmpty) return;
    setState(() {
      _sending = true;
      _error = null;
    });
    try {
      await sendLinkToPhone(id: phone.id, url: 'tel:$number');
      if (mounted) _close(true);
    } on AnyhowException catch (e) {
      if (mounted) {
        setState(() {
          _sending = false;
          _error = e.message.contains('phone number')
              ? 'That isn’t a number to call'
              : e.message;
        });
      }
    }
  }

  void _close(bool sent) {
    final close = widget.close;
    close == null ? Navigator.pop(context, sent) : close(sent);
  }

  @override
  Widget build(BuildContext context) {
    final inWindow = widget.close != null;
    final textTheme = Theme.of(context).textTheme;
    final phone = _phone;
    final phones = widget.phones;
    return AlertDialog(
      // In its own window it is the window: no card, no margin.
      insetPadding: inWindow ? EdgeInsets.zero : null,
      backgroundColor: inWindow ? Theme.of(context).colorScheme.surface : null,
      shape: inWindow ? const RoundedRectangleBorder() : null,
      elevation: inWindow ? 0 : null,
      title: Text(
        phone == null || phones.length > 1
            ? 'Call on your phone'
            : 'Call on ${phone.name}',
      ),
      content: phone == null
          ? const Text('Pair a phone with Tawam first.')
          : Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                if (phones.length > 1) ...[
                  DropdownButtonFormField<String>(
                    key: const Key('call-phone'),
                    initialValue: phone.id,
                    decoration: const InputDecoration(labelText: 'Phone'),
                    items: [
                      for (final p in phones)
                        DropdownMenuItem(value: p.id, child: Text(p.name)),
                    ],
                    onChanged: (id) => setState(() => _picked = id),
                  ),
                  const SizedBox(height: 12),
                ],
                TextField(
                  key: const Key('call-number'),
                  controller: _number,
                  autofocus: true,
                  keyboardType: TextInputType.phone,
                  decoration: InputDecoration(
                    hintText: '+1 555 010 0199',
                    errorText: _error,
                    errorMaxLines: 3,
                  ),
                  onSubmitted: (_) => _send(),
                ),
                const SizedBox(height: 8),
                Text(
                  phone.connected
                      ? 'It shows on the phone as a notification. Tap Call '
                            'there to fill in the dialer.'
                      : '${phone.name} gets it when it connects.',
                  style: textTheme.bodySmall,
                ),
              ],
            ),
      actions: [
        TextButton(
          onPressed: () => _close(false),
          child: Text(phone == null ? 'Close' : 'Cancel'),
        ),
        if (phone != null)
          FilledButton(
            key: const Key('call-submit'),
            onPressed: _sending ? null : _send,
            child: const Text('Send to phone'),
          ),
      ],
    );
  }
}

/// The whole of a call window: `tawam --call ID` (the tray's "Call on
/// phone…") or `tawam tel:NUMBER` (a phone number clicked anywhere on this
/// desktop, with Tawam as the tel: handler). [CallDialog] filling the window.
class CallWindow extends StatelessWidget {
  const CallWindow({super.key, this.id, this.number, this.close = _exit});

  /// The phone's device ID; none means pick one.
  final String? id;

  final String? number;

  /// Closes the window; tests replace it.
  final void Function() close;

  static void _exit() =>
      ServicesBinding.instance.exitApplication(AppExitType.required);

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: StreamBuilder<DesktopState>(
        stream: watchDesktopState(),
        builder: (context, snapshot) {
          if (!snapshot.hasData) return const SizedBox.shrink();
          final phones = snapshot.data!.phones
              .where((p) => p.confirmed)
              .toList();
          return Center(
            child: CallDialog(
              phones: phones,
              id: id,
              number: number,
              close: (_) => close(),
            ),
          );
        },
      ),
    );
  }
}
