import 'package:flutter/material.dart';
import 'package:tawam/src/rust/api/phone.dart';

/// Rebuilds with the phone's state as it changes.
class PhoneStateBuilder extends StatefulWidget {
  const PhoneStateBuilder({super.key, required this.builder});

  final Widget Function(BuildContext, PhoneState) builder;

  @override
  State<PhoneStateBuilder> createState() => _PhoneStateBuilderState();
}

class _PhoneStateBuilderState extends State<PhoneStateBuilder> {
  // Kept: each call to the core opens another stream.
  final _states = watchPhoneState();

  @override
  Widget build(BuildContext context) => StreamBuilder<PhoneState>(
    stream: _states,
    initialData: phoneState(),
    builder: (context, snapshot) =>
        widget.builder(context, snapshot.requireData),
  );
}

/// Whether the desktop `id` is still paired.
bool isPaired(String id) => phoneState().desktops.any((d) => d.info.id == id);

/// A page about one desktop. Either side can unpair while it's open: then the
/// page, and anything opened over it, closes, so no switch or button on it is
/// left to act on a desktop that's gone.
class WhilePaired extends StatefulWidget {
  const WhilePaired({
    super.key,
    required this.desktopId,
    required this.builder,
  });

  final String desktopId;
  final Widget Function(BuildContext, PairedDesktop) builder;

  @override
  State<WhilePaired> createState() => _WhilePairedState();
}

class _WhilePairedState extends State<WhilePaired> {
  /// As last seen, to draw the page with while it closes.
  PairedDesktop? _desktop;
  var _leaving = false;

  void _leave() {
    if (!mounted) return;
    final route = ModalRoute.of(context);
    if (route == null || !route.isActive) return;
    final name = _desktop?.info.name;
    final messenger = ScaffoldMessenger.maybeOf(context);
    Navigator.of(context)
      ..popUntil((r) => r == route)
      ..pop();
    if (name != null) {
      messenger
        ?..removeCurrentSnackBar()
        ..showSnackBar(SnackBar(content: Text('$name is no longer paired')));
    }
  }

  @override
  Widget build(BuildContext context) => PhoneStateBuilder(
    builder: (context, state) {
      final now = state.desktops
          .where((d) => d.info.id == widget.desktopId)
          .firstOrNull;
      _desktop = now ?? _desktop;
      if (now == null && !_leaving) {
        _leaving = true;
        WidgetsBinding.instance.addPostFrameCallback((_) => _leave());
      }
      final desktop = _desktop;
      if (desktop == null) return const SizedBox.shrink();
      return IgnorePointer(
        ignoring: now == null,
        child: widget.builder(context, desktop),
      );
    },
  );
}
