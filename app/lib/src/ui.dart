import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/tawam_mark.dart';

/// The widest the main column gets on a big window.
const contentWidth = 720.0;

/// A small round light: how a device's link is doing.
class StatusDot extends StatelessWidget {
  const StatusDot({super.key, required this.color, this.size = 8});

  final Color color;
  final double size;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(color: color, shape: BoxShape.circle),
    );
  }
}

/// A heading over a group of cards, with an optional action at its end.
class SectionHeader extends StatelessWidget {
  const SectionHeader(this.text, {super.key, this.trailing});

  final String text;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsetsDirectional.fromSTEB(
        Space.xs,
        Space.xl,
        0,
        Space.s,
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              text,
              style: theme.textTheme.titleSmall?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
          ),
          ?trailing,
        ],
      ),
    );
  }
}

/// Marks a settings page of one feature's switches: the page's bar names
/// the feature, so the card's own [CardTitle] stays out of the way.
class InSettingsPage extends InheritedWidget {
  const InSettingsPage({super.key, required super.child});

  static bool of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<InSettingsPage>() != null;

  @override
  bool updateShouldNotify(InSettingsPage oldWidget) => false;
}

/// The title row inside a settings card: an icon in a tinted square, then
/// the feature's name. Left out on the feature's own settings page.
class CardTitle extends StatelessWidget {
  const CardTitle(this.icon, this.text, {super.key});

  final IconData icon;
  final String text;

  @override
  Widget build(BuildContext context) {
    if (InSettingsPage.of(context)) return const SizedBox(height: Space.xs);
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    return Padding(
      padding: const EdgeInsets.fromLTRB(Space.l, Space.s, Space.l, Space.xs),
      child: Row(
        children: [
          Container(
            width: 32,
            height: 32,
            decoration: BoxDecoration(
              color: scheme.primaryContainer,
              borderRadius: BorderRadius.circular(Corners.small),
            ),
            child: Icon(icon, size: 18, color: scheme.onPrimaryContainer),
          ),
          const SizedBox(width: Space.m),
          Expanded(child: Text(text, style: theme.textTheme.titleMedium)),
        ],
      ),
    );
  }
}

/// Small print under a card's switches.
class CardHint extends StatelessWidget {
  const CardHint(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(Space.l, Space.xs, Space.l, Space.s),
      child: Text(
        text,
        style: theme.textTheme.bodySmall?.copyWith(
          color: theme.colorScheme.onSurfaceVariant,
        ),
      ),
    );
  }
}

/// The big mark with a title and a line under it: first run and empty
/// screens, the only places the mark is large.
class MarkHero extends StatefulWidget {
  const MarkHero({
    super.key,
    required this.title,
    required this.message,
    this.state,
  });

  final String title;
  final String message;

  /// The live state, if any; debug builds without one can preview each.
  final TawamMarkState? state;

  @override
  State<MarkHero> createState() => _MarkHeroState();
}

class _MarkHeroState extends State<MarkHero> {
  var _preview = TawamMarkState.idle;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final live = widget.state;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        TawamMark(size: 112, state: live ?? _preview, animateIn: true),
        const SizedBox(height: Space.l),
        Text(
          widget.title,
          textAlign: TextAlign.center,
          style: theme.textTheme.headlineSmall,
        ),
        const SizedBox(height: Space.s),
        ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 400),
          child: Text(
            widget.message,
            textAlign: TextAlign.center,
            style: theme.textTheme.bodyLarge?.copyWith(
              color: theme.colorScheme.onSurfaceVariant,
            ),
          ),
        ),
        if (kDebugMode && live == null) ...[
          const SizedBox(height: Space.xxl),
          Wrap(
            spacing: Space.s,
            children: [
              for (final preview in TawamMarkState.values)
                ChoiceChip(
                  label: Text(preview.name),
                  selected: _preview == preview,
                  onSelected: (_) => setState(() => _preview = preview),
                ),
            ],
          ),
        ],
      ],
    );
  }
}

/// Gives a little under the finger: [child] shrinks a touch while pressed and
/// springs back, with a light tap of haptics. Doesn't take the tap itself, so
/// it wraps buttons and tiles alike.
class Pressable extends StatefulWidget {
  const Pressable({super.key, required this.child, this.enabled = true});

  final Widget child;
  final bool enabled;

  @override
  State<Pressable> createState() => _PressableState();
}

class _PressableState extends State<Pressable> {
  var _down = false;

  void _press(bool down) {
    if (!widget.enabled || down == _down) return;
    if (down) HapticFeedback.lightImpact();
    setState(() => _down = down);
  }

  @override
  Widget build(BuildContext context) {
    return Listener(
      onPointerDown: (_) => _press(true),
      onPointerUp: (_) => _press(false),
      onPointerCancel: (_) => _press(false),
      child: AnimatedScale(
        scale: _down ? 0.96 : 1,
        duration: Duration(milliseconds: _down ? 90 : 260),
        curve: _down ? Curves.easeOut : Curves.easeOutBack,
        child: widget.child,
      ),
    );
  }
}

/// A command to run on the desktop, with a copy button.
class CommandLine extends StatelessWidget {
  const CommandLine({super.key, required this.label, required this.command});

  final String label;
  final String command;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.only(top: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(label, style: theme.textTheme.labelMedium),
          Row(
            children: [
              Expanded(
                child: SelectableText(
                  command,
                  style: theme.textTheme.bodySmall?.copyWith(
                    fontFamily: 'monospace',
                  ),
                ),
              ),
              IconButton(
                tooltip: 'Copy',
                icon: const Icon(Icons.copy_rounded, size: 18),
                onPressed: () async {
                  final messenger = ScaffoldMessenger.of(context);
                  await Clipboard.setData(ClipboardData(text: command));
                  messenger.showSnackBar(
                    const SnackBar(content: Text('Command copied')),
                  );
                },
              ),
            ],
          ),
        ],
      ),
    );
  }
}
