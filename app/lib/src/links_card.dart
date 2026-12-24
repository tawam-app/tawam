import 'dart:ui' show AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/ui.dart';

/// What the desktop does with links phones send. Asking first is the
/// default: a paired phone in the wrong hands shouldn't open pages unseen.
class DesktopLinksCard extends StatefulWidget {
  const DesktopLinksCard({super.key});

  @override
  State<DesktopLinksCard> createState() => _DesktopLinksCardState();
}

class _DesktopLinksCardState extends State<DesktopLinksCard> {
  LinkChoice? _choice;

  @override
  void initState() {
    super.initState();
    desktopLinks().then(
      (v) => mounted ? setState(() => _choice = v) : null,
      onError: (Object _) {},
    );
  }

  Future<void> _set(LinkChoice? choice) async {
    if (choice == null) return;
    final before = _choice;
    setState(() => _choice = choice);
    try {
      await setDesktopLinks(choice: choice);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _choice = before);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final enabled = _choice != null;
    return Card(
      key: const Key('links-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.link_rounded, 'Links from your phone'),
            RadioGroup<LinkChoice>(
              groupValue: _choice ?? LinkChoice.ask,
              onChanged: _set,
              child: Column(
                children: [
                  RadioListTile(
                    key: const Key('links-ask'),
                    value: LinkChoice.ask,
                    enabled: enabled,
                    title: const Text('Ask first'),
                    subtitle: const Text(
                      'A notification shows where it leads, with Open',
                    ),
                  ),
                  RadioListTile(
                    key: const Key('links-open'),
                    value: LinkChoice.open,
                    enabled: enabled,
                    title: const Text('Open right away'),
                    subtitle: const Text(
                      'In your browser. Links that waited while the phone was '
                      'away still ask.',
                    ),
                  ),
                  RadioListTile(
                    key: const Key('links-off'),
                    value: LinkChoice.off,
                    enabled: enabled,
                    title: const Text('Off'),
                  ),
                ],
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
              child: Text(
                'On the phone, share a link to “Send to desktop”. Only web '
                'and email links open.',
                style: textTheme.bodySmall,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The phone's link setting: whether links from the desktop show as
/// notifications to tap, and how to send one.
class PhoneLinksCard extends StatefulWidget {
  const PhoneLinksCard({super.key, required this.desktopId});

  /// The desktop these switches are about.
  final String desktopId;

  @override
  State<PhoneLinksCard> createState() => _PhoneLinksCardState();
}

class _PhoneLinksCardState extends State<PhoneLinksCard> {
  String get _desktop => widget.desktopId;

  bool? _receive;

  @override
  void initState() {
    super.initState();
    linksEnabled(desktopId: _desktop).then(
      (v) => mounted ? setState(() => _receive = v) : null,
      onError: (Object _) {},
    );
  }

  Future<void> _set(bool v) async {
    setState(() => _receive = v);
    try {
      await setLinksEnabled(desktopId: _desktop, enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _receive = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    return Card(
      key: const Key('phone-links-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.link_rounded, 'Links'),
            SwitchListTile(
              key: const Key('phone-links-receive'),
              title: const Text('Links from your desktop'),
              subtitle: Text(
                phoneOnIos
                    ? 'Opened while Tawam is in front; otherwise offered '
                          'when you come back'
                    : 'And numbers to call. Shown as a notification: tap to open, '
                          'or to fill in the dialer',
              ),
              value: _receive ?? true,
              onChanged: _receive == null ? null : _set,
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
              child: Text(
                phoneOnIos
                    ? 'To open a page on your desktop, use Send a link, or '
                          'share it from any app to Tawam.'
                    : 'To open a page on your desktop, share it from any app to '
                          '“Send to desktop”.',
                style: textTheme.bodySmall,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Asks for a link and sends it to the phone `id`, filled in from the
/// clipboard when that holds one.
class SendLinkDialog extends StatefulWidget {
  const SendLinkDialog({
    super.key,
    required this.id,
    required this.phone,
    this.close,
  });

  final String id;
  final String phone;

  /// In a window of its own ([SendLinkWindow]): fills it, and this closes
  /// it, true once sent. Otherwise a dialog that pops with that.
  final void Function(bool sent)? close;

  @override
  State<SendLinkDialog> createState() => _SendLinkDialogState();
}

class _SendLinkDialogState extends State<SendLinkDialog> {
  final _url = TextEditingController();
  String? _error;
  var _sending = false;

  @override
  void initState() {
    super.initState();
    Clipboard.getData(Clipboard.kTextPlain).then((data) {
      final text = data?.text?.trim() ?? '';
      final uri = Uri.tryParse(text);
      if (mounted &&
          _url.text.isEmpty &&
          uri != null &&
          (uri.scheme == 'http' || uri.scheme == 'https')) {
        _url.text = text;
      }
    }, onError: (Object _) {});
  }

  @override
  void dispose() {
    _url.dispose();
    super.dispose();
  }

  Future<void> _send() async {
    var url = _url.text.trim();
    if (url.isEmpty) return;
    // "example.com" means the website.
    if (!url.contains(':')) url = 'https://$url';
    setState(() {
      _sending = true;
      _error = null;
    });
    try {
      await sendLinkToPhone(id: widget.id, url: url);
      if (mounted) _close(true);
    } on AnyhowException catch (e) {
      if (mounted) {
        setState(() {
          _sending = false;
          _error = e.message;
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
    return AlertDialog(
      // In its own window it is the window: no card, no margin.
      insetPadding: inWindow ? EdgeInsets.zero : null,
      backgroundColor: inWindow ? Theme.of(context).colorScheme.surface : null,
      shape: inWindow ? const RoundedRectangleBorder() : null,
      elevation: inWindow ? 0 : null,
      title: Text('Send a link to ${widget.phone}'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          TextField(
            key: const Key('send-link-url'),
            controller: _url,
            autofocus: true,
            keyboardType: TextInputType.url,
            decoration: InputDecoration(
              hintText: 'https://…',
              errorText: _error,
              errorMaxLines: 3,
            ),
            onSubmitted: (_) => _send(),
          ),
          const SizedBox(height: 8),
          Text(
            'It shows on the phone as a notification to tap.',
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ],
      ),
      actions: [
        TextButton(onPressed: () => _close(false), child: const Text('Cancel')),
        FilledButton(
          key: const Key('send-link-submit'),
          onPressed: _sending ? null : _send,
          child: const Text('Send'),
        ),
      ],
    );
  }
}

/// The whole of a send-a-link window (`tawam --send-link ID`), which the
/// tray's "Send a link…" opens: [SendLinkDialog] filling the window.
class SendLinkWindow extends StatelessWidget {
  const SendLinkWindow({super.key, required this.id, this.close = _exit});

  /// The phone's device ID.
  final String id;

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
          final phones = snapshot.data?.phones ?? const [];
          final name = phones.where((p) => p.id == id).firstOrNull?.name;
          return Center(
            child: SendLinkDialog(
              id: id,
              phone: name ?? 'your phone',
              close: (_) => close(),
            ),
          );
        },
      ),
    );
  }
}
