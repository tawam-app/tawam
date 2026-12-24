import 'package:flutter/material.dart';

/// Asks for a link to open on a desktop; pops with what was typed. Named
/// after the desktop where there's more than one to mean.
class LinkDialog extends StatefulWidget {
  const LinkDialog({super.key, this.desktop});

  final String? desktop;

  @override
  State<LinkDialog> createState() => _LinkDialogState();
}

class _LinkDialogState extends State<LinkDialog> {
  // The dialog's own: it outlives the pop, while the dialog fades out.
  final _url = TextEditingController();

  @override
  void dispose() {
    _url.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final desktop = widget.desktop;
    return AlertDialog(
      scrollable: true,
      title: Text(desktop == null ? 'Send a link' : 'Send a link to $desktop'),
      content: TextField(
        key: const Key('send-link-url'),
        controller: _url,
        autofocus: true,
        keyboardType: TextInputType.url,
        decoration: const InputDecoration(hintText: 'https://…'),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('send-link-submit'),
          onPressed: () => Navigator.pop(context, _url.text),
          child: const Text('Send'),
        ),
      ],
    );
  }
}
