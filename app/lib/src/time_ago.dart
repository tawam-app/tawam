import 'dart:async';

import 'package:flutter/widgets.dart';

/// "just now", "5 min ago", "3 h ago", "2 days ago": for last-seen times.
String timeAgo(DateTime when, {DateTime? now}) {
  final elapsed = (now ?? DateTime.now()).difference(when);
  if (elapsed.inMinutes < 1) return 'just now';
  if (elapsed.inHours < 1) return '${elapsed.inMinutes} min ago';
  if (elapsed.inDays < 1) return '${elapsed.inHours} h ago';
  if (elapsed.inDays == 1) return 'yesterday';
  return '${elapsed.inDays} days ago';
}

/// Rebuilds [builder] every [every], so "5 min ago" doesn't go stale while
/// nothing else changes on screen.
class Refreshing extends StatefulWidget {
  const Refreshing({
    super.key,
    this.every = const Duration(seconds: 30),
    required this.builder,
  });

  final Duration every;
  final WidgetBuilder builder;

  @override
  State<Refreshing> createState() => _RefreshingState();
}

class _RefreshingState extends State<Refreshing> {
  late final Timer _timer;

  @override
  void initState() {
    super.initState();
    _timer = Timer.periodic(widget.every, (_) => setState(() {}));
  }

  @override
  void dispose() {
    _timer.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.builder(context);
}
