import 'dart:async';

import 'package:flutter/material.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/connection.dart';
import 'package:tawam/src/desktop_setup.dart';
import 'package:tawam/src/explain.dart';
import 'package:tawam/src/maker_settings.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/qr_view.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/setup_card.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/tawam_mark.dart';

/// First-run steps on the phone, in order. Pairing is skipped once paired,
/// and each permission step when Android already allows it (or isn't
/// Android).
enum OnboardingStep {
  welcome,
  pair,
  notify,
  access,
  battery,
  maker,
  features,
  done,
}

/// The phone's first run: what Tawam is, pairing, each permission explained
/// on its own, then which features are on. Every step can be put off, pairing
/// too, so each explanation can be read without a desktop. Saying no to a
/// feature's permission turns that feature off; it's turned back on in
/// Settings. See docs/onboarding.md.
class PhoneOnboarding extends StatefulWidget {
  const PhoneOnboarding({super.key, required this.state, required this.onDone});

  final PhoneState state;

  /// Called once the user finishes (or puts off pairing).
  final VoidCallback onDone;

  @override
  State<PhoneOnboarding> createState() => _PhoneOnboardingState();
}

class _PhoneOnboardingState extends State<PhoneOnboarding> {
  var _step = OnboardingStep.welcome;
  late final AppLifecycleListener _lifecycle;

  /// Android 13+ may grey out notification access for installs not from Play.
  var _mayRestrict = false;

  /// Phone maker, lower case, for the maker step's wording.
  String? _maker;

  @override
  void initState() {
    super.initState();
    // Back from Android's settings or a permission dialog: move on if allowed.
    _lifecycle = AppLifecycleListener(onResume: _skipAllowed);
    AndroidSystem.manufacturer().then((maker) {
      if (mounted) setState(() => _maker = maker);
    }, onError: (_) {});
    AndroidSystem.mayRestrictSettings().then((may) {
      if (mounted && (may ?? false)) setState(() => _mayRestrict = true);
    }, onError: (_) {});
  }

  /// The desktop just paired; null while pairing is put off.
  DesktopInfo? get _desktop => widget.state.desktops.lastOrNull?.info;

  @override
  void didUpdateWidget(PhoneOnboarding old) {
    super.didUpdateWidget(old);
    if (_step == OnboardingStep.pair && _desktop != null ||
        // Unpaired from its side: the switches have nothing to be about.
        _step == OnboardingStep.features && _desktop == null) {
      _next();
    }
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    super.dispose();
  }

  /// Whether `step` has nothing left to ask: paired, or Android already
  /// allows it; null off Android.
  Future<bool?> _allowed(OnboardingStep step) => switch (step) {
    OnboardingStep.pair => Future.value(_desktop != null),
    OnboardingStep.notify => AndroidSystem.hasNotificationPermission(),
    OnboardingStep.access => AndroidSystem.hasNotificationAccess(),
    OnboardingStep.battery => AndroidSystem.isBatteryUnrestricted(),
    OnboardingStep.maker => MakerSettings.needed().then((needed) => !needed),
    OnboardingStep.features => Future.value(
      !phoneFeaturesReady || _desktop == null,
    ),
    _ => Future.value(false),
  };

  /// Goes to the next step that still needs the user.
  Future<void> _next() async {
    var step = OnboardingStep.values[_step.index + 1];
    while (step != OnboardingStep.done && (await _allowed(step) ?? true)) {
      step = OnboardingStep.values[step.index + 1];
    }
    if (mounted) setState(() => _step = step);
  }

  Future<void> _skipAllowed() async {
    final step = _step;
    if (const {
      OnboardingStep.welcome,
      OnboardingStep.pair,
      OnboardingStep.features,
      OnboardingStep.done,
    }.contains(step)) {
      return;
    }
    if (await _allowed(step) ?? true) {
      if (mounted && _step == step) await _next();
    }
  }

  /// "Not now" to notification access: the feature goes off rather than
  /// waiting on a permission that isn't there.
  Future<void> _declineAccess() async {
    try {
      // With pairing put off there's no desktop to turn it off for.
      if (_desktop case final desktop?) {
        await setNotificationsEnabled(desktopId: desktop.id, enabled: false);
      }
    } catch (_) {
      // Left on: Settings then shows it needs Android's permission.
    }
    await _next();
  }

  Future<void> _finish() async {
    try {
      await finishOnboarding();
    } catch (_) {
      // Not saved: it asks again next time, which is harmless.
    }
    widget.onDone();
  }

  @override
  Widget build(BuildContext context) {
    final paired = _desktop;
    final desktop = paired?.name ?? 'your desktop';
    final page = switch (_step) {
      OnboardingStep.welcome => _Page(
        key: const Key('onboarding-welcome'),
        title: 'Your phone and your computer, as one',
        body: [
          if (phoneHas(PhoneFeature.notifications))
            'Copy on one, paste on the other. Send files and links, see your '
                'notifications, call from your desktop.'
          else if (phoneFeaturesReady)
            'Copy on one, paste on the other. Send files and links while '
                'Tawam is open.'
          else
            'Pair this iPhone with Tawam on your desktop. They talk directly '
                'on your own network.',
          'Everything goes straight between your phone and your computer on '
              'your own network, encrypted. Nothing goes to us or anyone else.',
        ],
        action: 'Get started',
        onAction: _next,
      ),
      OnboardingStep.pair => _Page(
        key: const Key('onboarding-pair'),
        title: 'Pair with your desktop',
        body: const [
          'Install Tawam on your Linux, Windows or Mac desktop and open it. It shows a QR '
              'code and a 6-digit code.',
          'Scan the QR code, or choose the desktop here and type the code.',
        ],
        action: 'Pair',
        onAction: () => showDialog<void>(
          context: context,
          builder: (_) => const PairDialog(askNotifications: false),
        ),
        skip: 'Not now',
        onSkip: _next,
      ),
      OnboardingStep.notify => _Page.explaining(
        Explanation.notify,
        key: const Key('onboarding-notify'),
        onAction: AndroidSystem.requestNotificationPermission,
        skip: 'Not now',
        onSkip: _next,
      ),
      OnboardingStep.access => _Page.explaining(
        Explanation.access(desktop: desktop, mayRestrict: _mayRestrict),
        key: const Key('onboarding-access'),
        onAction: AndroidSystem.requestNotificationAccess,
        extra: _mayRestrict
            ? const TextButton(
                onPressed: AndroidSystem.openAppInfo,
                child: Text('App info'),
              )
            : null,
        skip: 'Not now',
        onSkip: _declineAccess,
      ),
      OnboardingStep.battery => _Page.explaining(
        Explanation.battery,
        key: const Key('onboarding-battery'),
        onAction: () async {
          await AndroidSystem.requestBatteryExemption();
          await _skipAllowed();
        },
        extra: const TextButton(
          onPressed: openBatteryTips,
          child: Text('Tips for this phone'),
        ),
        skip: 'Not now',
        onSkip: _next,
      ),
      OnboardingStep.maker => _Page(
        key: const Key('onboarding-maker'),
        title: 'One more setting on this phone',
        body: [
          'This phone has its own battery saver on top of Android’s. It can '
              'stop Tawam a few minutes after the screen goes off, even though '
              'Android allows it.',
          MakerSettings.steps(_maker),
          'Tawam can’t see this setting, so tap Done once it’s on.',
        ],
        action: 'Open settings',
        onAction: AndroidSystem.openMakerSettings,
        extra: TextButton(
          key: const Key('onboarding-maker-done'),
          onPressed: () async {
            await MakerSettings.markDone();
            await _next();
          },
          child: const Text('Done'),
        ),
        skip: 'Not now',
        onSkip: _next,
      ),
      OnboardingStep.features => _Page(
        key: const Key('onboarding-features'),
        title: 'What’s on',
        body: const [
          'These need nothing from Android now. Turn off what you don’t '
              'want; Settings has them all.',
        ],
        content: paired == null
            ? null
            : _Features(key: ValueKey(paired.id), desktopId: paired.id),
        action: 'Continue',
        onAction: _next,
      ),
      OnboardingStep.done => _Page(
        key: const Key('onboarding-done'),
        title: 'You’re set',
        body: [
          if (phoneOnIos && phoneFeaturesReady)
            'Share files, links or text from any app to Tawam. They go when '
                'Tawam is open.'
          else if (phoneFeaturesReady)
            'Share files, links or text from any app to “Send to desktop”.',
          'Anything you put off is in Settings, ready when you are.',
        ],
        action: 'Done',
        onAction: _finish,
      ),
    };
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        TawamMark(
          size: 96,
          state: _step == OnboardingStep.done || paired != null
              ? TawamMarkState.connected
              : TawamMarkState.idle,
          animateIn: true,
        ),
        const SizedBox(height: Space.xl),
        if (_step != OnboardingStep.done) ...[
          _Steps(
            key: const Key('onboarding-progress'),
            at: _step.index,
            count: OnboardingStep.values.length - 1,
          ),
          const SizedBox(height: Space.l),
        ],
        AnimatedSwitcher(
          duration: const Duration(milliseconds: 200),
          child: page,
        ),
      ],
    );
  }
}

/// Where the phone app is: the website's download section, with the store
/// links. Printed as a QR code in the desktop's first run.
const downloadUrl = 'https://tawam.app/#download';

/// The desktop's first run, before any phone is paired: what Tawam is,
/// where to get the phone app, and this desktop's setup. Then [onDone], and
/// the window opens pairing. Every step can be left for later; the setup is
/// in Settings too.
class DesktopOnboarding extends StatefulWidget {
  const DesktopOnboarding({super.key, required this.onDone});

  final VoidCallback onDone;

  @override
  State<DesktopOnboarding> createState() => _DesktopOnboardingState();
}

enum _DesktopStep { welcome, phone, setup }

class _DesktopOnboardingState extends State<DesktopOnboarding> {
  var _step = _DesktopStep.welcome;

  void _next() => setState(() => _step = _DesktopStep.values[_step.index + 1]);

  void _finish() {
    DesktopSetup.instance.finishOnboarding();
    widget.onDone();
  }

  @override
  Widget build(BuildContext context) {
    final page = switch (_step) {
      _DesktopStep.welcome => _Page(
        key: const Key('desktop-onboarding-welcome'),
        title: 'Your phone and this computer, as one',
        body: const [
          'Copy on one, paste on the other. Send files and links, see your '
              'phone’s notifications here, and call from this desktop.',
          'Everything goes straight between your phone and this computer on '
              'your own network, encrypted. Nothing goes to us or anyone else.',
        ],
        action: 'Get started',
        onAction: _next,
      ),
      _DesktopStep.phone => _Page(
        key: const Key('desktop-onboarding-phone'),
        title: 'Get Tawam on your phone',
        body: const [
          'Scan this with your phone’s camera, or go to tawam.app. Install '
              'Tawam and open it; it walks you through the rest.',
          'Your phone and this computer need to be on the same Wi‑Fi.',
        ],
        content: const Padding(
          padding: EdgeInsets.only(top: Space.s),
          child: QrView(
            key: Key('download-qr'),
            data: downloadUrl,
            size: 180,
            label: 'QR code for tawam.app',
          ),
        ),
        action: 'It’s on my phone',
        onAction: _next,
      ),
      _DesktopStep.setup => _Page(
        key: const Key('desktop-onboarding-setup'),
        title: 'Set up this desktop',
        body: const ['Change any of it later in Settings.'],
        content: const DesktopSetupCard(titled: false),
        action: 'Pair your phone',
        onAction: _finish,
      ),
    };
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        const TawamMark(size: 96, state: TawamMarkState.idle, animateIn: true),
        const SizedBox(height: Space.xl),
        _Steps(
          key: const Key('desktop-onboarding-progress'),
          at: _step.index,
          count: _DesktopStep.values.length,
        ),
        const SizedBox(height: Space.l),
        AnimatedSwitcher(
          duration: const Duration(milliseconds: 200),
          child: page,
        ),
      ],
    );
  }
}

class _Page extends StatelessWidget {
  const _Page({
    super.key,
    required this.title,
    required this.body,
    required this.action,
    required this.onAction,
    this.content,
    this.extra,
    this.skip = 'Skip',
    this.onSkip,
  });

  /// A permission's page: the words Settings uses too (explain.dart).
  _Page.explaining(
    Explanation explanation, {
    super.key,
    required this.onAction,
    this.extra,
    this.skip = 'Skip',
    this.onSkip,
  }) : title = explanation.title,
       body = explanation.body,
       action = explanation.action,
       content = null;

  final String title;
  final List<String> body;
  final String action;
  final VoidCallback onAction;

  /// Shown under the text, e.g. the feature switches.
  final Widget? content;

  /// A secondary button, e.g. "App info".
  final Widget? extra;
  final String skip;
  final VoidCallback? onSkip;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final textTheme = theme.textTheme;
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 420),
      child: Column(
        children: [
          Text(
            title,
            textAlign: TextAlign.center,
            style: textTheme.headlineSmall,
          ),
          const SizedBox(height: 12),
          for (final paragraph in body)
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: Text(
                paragraph,
                textAlign: TextAlign.center,
                style: textTheme.bodyLarge?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
            ),
          if (content != null) ...[const SizedBox(height: Space.s), content!],
          const SizedBox(height: Space.xl),
          FilledButton(
            key: const Key('onboarding-action'),
            style: FilledButton.styleFrom(
              minimumSize: const Size.fromHeight(52),
            ),
            onPressed: onAction,
            child: Text(action),
          ),
          const SizedBox(height: Space.s),
          ?extra,
          if (onSkip != null)
            TextButton(
              key: const Key('onboarding-skip'),
              onPressed: onSkip,
              child: Text(skip),
            ),
        ],
      ),
    );
  }
}

/// Where the first run is: one bar per step, filled up to this one.
class _Steps extends StatelessWidget {
  const _Steps({super.key, required this.at, required this.count});

  final int at;
  final int count;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Semantics(
      label: 'Step ${at + 1} of $count',
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (var i = 0; i < count; i++)
            AnimatedContainer(
              duration: const Duration(milliseconds: 200),
              margin: const EdgeInsets.symmetric(horizontal: 3),
              width: i == at ? 28 : 16,
              height: 6,
              decoration: BoxDecoration(
                color: i <= at ? scheme.primary : scheme.outlineVariant,
                borderRadius: BorderRadius.circular(3),
              ),
            ),
        ],
      ),
    );
  }
}

/// The features that need no permission at first run, each with its switch.
/// Screen control isn't here: it's turned on only from the screen card, after
/// its own explanation.
class _Features extends StatefulWidget {
  const _Features({super.key, required this.desktopId});

  final String desktopId;

  @override
  State<_Features> createState() => _FeaturesState();
}

class _FeaturesState extends State<_Features> {
  String get _desktop => widget.desktopId;

  StreamSubscription<ClipboardSettings>? _changes;
  ClipboardSettings? _clipboard;
  bool? _files;
  bool? _links;
  bool? _screen;
  bool? _camera;

  @override
  void initState() {
    super.initState();
    _load();
    // The desktop's switches change the phone's to match.
    _changes = watchClipboardSettings(desktopId: _desktop)
        .listen((s) => setState(() => _clipboard = s), onError: (Object _) {});
  }

  @override
  void dispose() {
    _changes?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final (clipboard, files, links, screen, camera) = await (
        clipboardSettings(desktopId: _desktop),
        filesReceiveEnabled(desktopId: _desktop),
        linksEnabled(desktopId: _desktop),
        screenMirrorEnabled(desktopId: _desktop),
        cameraEnabled(desktopId: _desktop),
      ).wait;
      if (!mounted) return;
      setState(() {
        _clipboard = clipboard;
        _files = files;
        _links = links;
        _screen = screen;
        _camera = camera;
      });
    } catch (_) {
      // Left unset: the switches stay disabled, and Settings has them.
    }
  }

  /// Shows `value` at once, then saves it; back to `old` if saving fails.
  Future<void> _set<T>(
    T value,
    T? old,
    void Function(T?) show,
    Future<void> Function(T) save,
  ) async {
    setState(() => show(value));
    try {
      await save(value);
    } catch (_) {
      if (mounted) setState(() => show(old));
    }
  }

  @override
  Widget build(BuildContext context) {
    final clipboard = _clipboard;
    return Column(
      children: [
        SwitchListTile(
          key: const Key('onboarding-clipboard-send'),
          title: const Text('Send this phone’s copies'),
          subtitle: const Text('What you copy here goes to your desktop'),
          value: clipboard?.send ?? false,
          onChanged: clipboard == null
              ? null
              : (v) => _set(
                  ClipboardSettings(
                    send: v,
                    receive: clipboard.receive,
                    available: clipboard.available,
                  ),
                  clipboard,
                  (c) => _clipboard = c,
                  (c) => setClipboardSettings(desktopId: _desktop, settings: c),
                ),
        ),
        SwitchListTile(
          key: const Key('onboarding-clipboard-receive'),
          title: const Text('Receive your desktop’s copies'),
          subtitle: const Text('What you copy there lands on this phone'),
          value: clipboard?.receive ?? false,
          onChanged: clipboard == null
              ? null
              : (v) => _set(
                  ClipboardSettings(
                    send: clipboard.send,
                    receive: v,
                    available: clipboard.available,
                  ),
                  clipboard,
                  (c) => _clipboard = c,
                  (c) => setClipboardSettings(desktopId: _desktop, settings: c),
                ),
        ),
        SwitchListTile(
          key: const Key('onboarding-files'),
          title: const Text('Receive files from your desktop'),
          subtitle: const Text('Saved in Download/Tawam'),
          value: _files ?? false,
          onChanged: _files == null
              ? null
              : (v) => _set(
                  v,
                  _files,
                  (x) => _files = x,
                  (x) =>
                      setFilesReceiveEnabled(desktopId: _desktop, enabled: x),
                ),
        ),
        SwitchListTile(
          key: const Key('onboarding-links'),
          title: const Text('Links from your desktop'),
          subtitle: const Text('And numbers to call; you tap to open them'),
          value: _links ?? false,
          onChanged: _links == null
              ? null
              : (v) => _set(
                  v,
                  _links,
                  (x) => _links = x,
                  (x) => setLinksEnabled(desktopId: _desktop, enabled: x),
                ),
        ),
        if (phoneHas(PhoneFeature.mirror))
          SwitchListTile(
            key: const Key('onboarding-screen'),
            title: const Text('Let your desktop show this screen'),
            subtitle: Text(
              phoneOnIos
                  ? 'You say yes here each time your desktop wants it'
                  : 'Android asks you each time your desktop wants it',
            ),
            value: _screen ?? false,
            onChanged: _screen == null
                ? null
                : (v) => _set(
                    v,
                    _screen,
                    (x) => _screen = x,
                    (x) =>
                        setScreenMirrorEnabled(desktopId: _desktop, enabled: x),
                  ),
          ),
        if (phoneHas(PhoneFeature.webcam))
          SwitchListTile(
            key: const Key('onboarding-camera'),
            title: const Text('Let your desktop use this camera'),
            subtitle: Text(
              phoneOnIos
                  ? 'As a webcam, while Tawam is open; you say yes each time'
                  : 'As a webcam; Android asks for the camera the first time',
            ),
            value: _camera ?? false,
            onChanged: _camera == null
                ? null
                : (v) => _set(
                    v,
                    _camera,
                    (x) => _camera = x,
                    (x) => setCameraEnabled(desktopId: _desktop, enabled: x),
                  ),
          ),
      ],
    );
  }
}
