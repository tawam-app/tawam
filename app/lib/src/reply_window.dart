import 'dart:async';
import 'dart:ui' show AppExitResponse, AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/rust/api/desktop.dart';

/// The whole of a reply window (`tawam --reply ID`): tawamd opens one when
/// Reply is pressed on a phone's notification on a desktop without inline
/// reply. Shows the message and a box for the answer; closes once it's sent
/// or cancelled.
class ReplyWindow extends StatefulWidget {
  const ReplyWindow({super.key, required this.id, this.close = _exit});

  /// The `ReplyRequest` to answer.
  final String id;

  /// Closes the window; tests replace it.
  final void Function() close;

  static void _exit() =>
      ServicesBinding.instance.exitApplication(AppExitType.required);

  @override
  State<ReplyWindow> createState() => _ReplyWindowState();
}

class _ReplyWindowState extends State<ReplyWindow> {
  final _text = TextEditingController();
  StreamSubscription<DesktopState>? _states;
  late final AppLifecycleListener _lifecycle;
  ReplyRequest? _request;

  /// Sent, cancelled, or no longer waiting: nothing left to tell tawamd.
  var _done = false;

  /// The first state didn't have it: answered elsewhere, or tawamd restarted.
  var _gone = false;

  @override
  void initState() {
    super.initState();
    _states = watchDesktopState().listen(_state);
    // Closed with the window's own button: the reply isn't wanted.
    _lifecycle = AppLifecycleListener(onExitRequested: _exitRequested);
  }

  @override
  void dispose() {
    _states?.cancel();
    _lifecycle.dispose();
    _text.dispose();
    super.dispose();
  }

  void _state(DesktopState state) {
    if (!state.running || _request != null) return;
    final request = state.replies.where((r) => r.id == widget.id).firstOrNull;
    setState(() {
      _request = request;
      _gone = request == null;
    });
  }

  Future<AppExitResponse> _exitRequested() async {
    await _cancel();
    return AppExitResponse.exit;
  }

  Future<void> _cancel() async {
    if (_done || _request == null) return;
    _done = true;
    try {
      await cancelDesktopReply(id: widget.id);
    } on AnyhowException {
      // Gone already.
    }
  }

  Future<void> _send() async {
    final text = _text.text.trim();
    if (text.isEmpty || _done) return;
    _done = true;
    try {
      await sendDesktopReply(id: widget.id, text: text);
    } on AnyhowException catch (e) {
      _done = false;
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.message)));
      }
      return;
    }
    widget.close();
  }

  Future<void> _cancelAndClose() async {
    await _cancel();
    widget.close();
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final r = _request;
    return Scaffold(
      body: Padding(
        padding: const EdgeInsets.all(16),
        child: r == null
            ? Center(
                child: Text(
                  _gone ? 'This reply is no longer waiting.' : 'Loading…',
                  style: textTheme.bodyMedium,
                ),
              )
            : Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Text(
                    r.title.isEmpty ? r.app : r.title,
                    style: textTheme.titleMedium,
                  ),
                  Text('${r.app} on ${r.phone}', style: textTheme.bodySmall),
                  if (r.text.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    Flexible(
                      child: SingleChildScrollView(
                        child: Text(r.text, style: textTheme.bodyMedium),
                      ),
                    ),
                  ],
                  const SizedBox(height: 12),
                  TextField(
                    key: const Key('reply-text'),
                    controller: _text,
                    autofocus: true,
                    minLines: 1,
                    maxLines: 4,
                    maxLength: 4096,
                    textInputAction: TextInputAction.send,
                    decoration: const InputDecoration(
                      hintText: 'Reply…',
                      counterText: '',
                    ),
                    onSubmitted: (_) => _send(),
                  ),
                  const SizedBox(height: 12),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.end,
                    children: [
                      TextButton(
                        onPressed: _cancelAndClose,
                        child: const Text('Cancel'),
                      ),
                      const SizedBox(width: 8),
                      FilledButton(
                        key: const Key('reply-send'),
                        onPressed: _send,
                        child: const Text('Send'),
                      ),
                    ],
                  ),
                ],
              ),
      ),
    );
  }
}
