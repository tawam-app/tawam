import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/appearance.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/call_dialog.dart';
import 'package:tawam/src/camera_window.dart';
import 'package:tawam/src/connection.dart';
import 'package:tawam/src/desktop.dart';
import 'package:tawam/src/desktop_setup.dart';
import 'package:tawam/src/licenses.dart';
import 'package:tawam/src/links_card.dart';
import 'package:tawam/src/mirror_window.dart';
import 'package:tawam/src/onboarding.dart';
import 'package:tawam/src/pair_band.dart';
import 'package:tawam/src/reply_window.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/rust/frb_generated.dart';
import 'package:tawam/src/settings.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/tawam_mark.dart';
import 'package:tawam/src/ui.dart';

/// iOS and macOS link the Rust static library into the Runner, so FRB looks
/// symbols up in this process. Other platforms open the shared library as usual.
Future<void> initRustLib() {
  if (Platform.isIOS || Platform.isMacOS) {
    return RustLib.init(
      externalLibrary: ExternalLibrary.process(iKnowHowToUseIt: true),
    );
  }
  return RustLib.init();
}

Future<void> main(List<String> args) async {
  WidgetsFlutterBinding.ensureInitialized();
  await initRustLib();
  await Appearance.instance.load();
  LicenseRegistry.addLicense(() async* {
    yield LicenseEntryWithLineBreaks([
      'Rubik',
    ], await rootBundle.loadString('assets/fonts/OFL.txt'));
    yield* Stream.fromIterable(
      rustLicenses(await rootBundle.loadString('assets/licenses/rust.txt')),
    );
  });
  // tawamd runs `tawam --reply ID` when Reply is pressed on a phone's
  // notification and the desktop can't reply inline: a small window of its own.
  if (args.length == 2 && args[0] == '--reply') {
    runApp(
      MaterialApp(
        title: 'Reply',
        theme: tawamTheme(Brightness.light),
        darkTheme: tawamTheme(Brightness.dark),
        themeMode: Appearance.instance.value,
        home: ReplyWindow(id: args[1]),
      ),
    );
    return;
  }
  // `tawam --mirror ID` (the main window's "Show screen"): a phone's screen.
  if (args.length == 2 && args[0] == '--mirror') {
    runApp(
      MaterialApp(
        title: 'Phone screen',
        theme: tawamTheme(Brightness.light),
        darkTheme: tawamTheme(Brightness.dark),
        themeMode: Appearance.instance.value,
        home: MirrorWindow(id: args[1]),
      ),
    );
    return;
  }
  // `tawam --camera ID` (the main window's "Use its camera"): a phone's
  // camera, also handed to the Tawam camera device for other apps.
  if (args.length == 2 && args[0] == '--camera') {
    runApp(
      MaterialApp(
        title: 'Phone camera',
        theme: tawamTheme(Brightness.light),
        darkTheme: tawamTheme(Brightness.dark),
        themeMode: Appearance.instance.value,
        home: CameraWindow(id: args[1]),
      ),
    );
    return;
  }
  // `tawam --send-link ID` (the tray's "Send a link…"): a link box of its own.
  if (args.length == 2 && args[0] == '--send-link') {
    runApp(
      MaterialApp(
        title: 'Send a link',
        theme: tawamTheme(Brightness.light),
        darkTheme: tawamTheme(Brightness.dark),
        themeMode: Appearance.instance.value,
        home: SendLinkWindow(id: args[1]),
      ),
    );
    return;
  }
  // `tawam --call ID` (the tray's "Call on phone…"), `tawam --call-number
  // NUMBER` (a number clicked anywhere, with several phones to pick from) or
  // `tawam tel:NUMBER` (clicked while tawamd is away): a number box of its own.
  final call = args.length == 2 && args[0] == '--call';
  final pick = args.length == 2 && args[0] == '--call-number';
  final tel = args.length == 1 && args[0].toLowerCase().startsWith('tel:');
  if (call || pick || tel) {
    runApp(
      MaterialApp(
        title: 'Call on phone',
        theme: tawamTheme(Brightness.light),
        darkTheme: tawamTheme(Brightness.dark),
        themeMode: Appearance.instance.value,
        home: CallWindow(
          id: call ? args[1] : null,
          number: tel ? args[0] : (pick ? args[1] : null),
        ),
      ),
    );
    return;
  }
  runApp(const TawamApp());
}

/// Which side of the pair this app is.
enum DeviceRole {
  /// Android or iPhone: talks to the phone core that the platform started
  /// in this process.
  phone,

  /// Linux: a window onto tawamd, over D-Bus.
  desktop;

  static DeviceRole get current => Platform.isAndroid || Platform.isIOS
      ? DeviceRole.phone
      : DeviceRole.desktop;
}

class TawamApp extends StatelessWidget {
  const TawamApp({super.key, this.role});

  /// Defaults to [DeviceRole.current]; tests set it.
  final DeviceRole? role;

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder(
      valueListenable: Appearance.instance,
      builder: (context, mode, _) => MaterialApp(
        title: 'Tawam',
        theme: tawamTheme(Brightness.light),
        darkTheme: tawamTheme(Brightness.dark),
        themeMode: mode,
        home: HomePage(role: role ?? DeviceRole.current),
      ),
    );
  }
}

class HomePage extends StatefulWidget {
  const HomePage({super.key, required this.role});

  final DeviceRole role;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  late final AppLifecycleListener _lifecycle;

  /// Phone: whether the first run is done; read once the core has started.
  bool? _onboarded;
  bool? _desktopOnboarded;

  @override
  void initState() {
    super.initState();
    // Opening the app is a hint to retry now rather than after the backoff.
    _lifecycle = AppLifecycleListener(
      onResume: widget.role == DeviceRole.phone ? nudge : null,
    );
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return switch (widget.role) {
      DeviceRole.phone => StreamBuilder<PhoneState>(
        stream: _phoneStates,
        initialData: phoneState(),
        builder: (context, snapshot) {
          final state = snapshot.requireData;
          if (!state.started) return _page(null, null, const _NoCore());
          final onboarded = _onboarded ??= _readOnboarded();
          if (!onboarded) {
            return _page(
              null,
              null,
              PhoneOnboarding(
                state: state,
                onDone: () => setState(() => _onboarded = true),
              ),
            );
          }
          final paired = state.desktops.isNotEmpty;
          return _page(
            paired ? const _Title() : null,
            () => const PhoneSettingsPage(),
            ConnectionPanel(state: state),
            // Paired, the home opens with the twins' band.
            band: paired,
          );
        },
      ),
      DeviceRole.desktop => StreamBuilder<DesktopState>(
        stream: _desktopStates,
        builder: (context, snapshot) {
          final state = snapshot.data;
          final running = state != null && state.running;
          // First run: before any phone, what Tawam is and this desktop's
          // setup; then the panel, which opens pairing.
          if (running &&
              state.phones.isEmpty &&
              !(_desktopOnboarded ??= DesktopSetup.instance.onboarded)) {
            return _page(
              null,
              null,
              DesktopOnboarding(
                onDone: () => setState(() => _desktopOnboarded = true),
              ),
            );
          }
          final page = _page(
            const _Title(),
            running ? () => DesktopSettingsPage(state: state) : null,
            state == null
                ? const SizedBox.shrink()
                : DesktopPanel(state: state),
            // Like the phone's home: the window opens with the twins' band.
            band: state != null,
          );
          return running ? DesktopDropTarget(state: state, child: page) : page;
        },
      ),
    };
  }

  static bool _readOnboarded() {
    try {
      return onboarded();
    } catch (_) {
      return true; // Can't tell: don't hold the user up.
    }
  }

  /// The scaffold around [body], with [title] in the bar (none on pages
  /// that show the big mark) and a Settings button when [settings] says what
  /// to open. With [band], [body] starts with a [PairBand] that runs under
  /// the app bar, and lays itself out edge to edge.
  Widget _page(
    Widget? title,
    Widget Function()? settings,
    Widget body, {
    bool band = false,
  }) {
    final bandColors = BandColors.of(context);
    return Scaffold(
      extendBodyBehindAppBar: band,
      appBar: AppBar(
        title: title,
        // Room for the mark at a size it reads at.
        toolbarHeight: band ? 72 : null,
        // Clear over the band; the band's own color once the page scrolls
        // under it, so the title stays readable.
        backgroundColor: band
            ? WidgetStateColor.resolveWith(
                (states) => states.contains(WidgetState.scrolledUnder)
                    ? bandColors.background
                    : Colors.transparent,
              )
            : null,
        foregroundColor: band ? bandColors.foreground : null,
        titleTextStyle: band
            ? Theme.of(context).appBarTheme.titleTextStyle
                  ?.copyWith(color: bandColors.foreground)
            : null,
        systemOverlayStyle: band ? SystemUiOverlayStyle.light : null,
        actions: [
          const AppearanceButton(),
          if (settings != null)
            IconButton(
              key: const Key('open-settings'),
              tooltip: 'Settings',
              icon: const Icon(Icons.settings_rounded),
              onPressed: () => Navigator.push(
                context,
                MaterialPageRoute<void>(builder: (_) => settings()),
              ),
            ),
          const SizedBox(width: Space.s),
        ],
      ),
      body: band
          ? SingleChildScrollView(child: body)
          : SafeArea(
              top: false,
              child: LayoutBuilder(
                builder: (context, constraints) => SingleChildScrollView(
                  padding: const EdgeInsets.fromLTRB(
                    Space.l,
                    Space.s,
                    Space.l,
                    Space.xl,
                  ),
                  child: ConstrainedBox(
                    // Pages showing the big mark (no title) center it in the
                    // window; the rest start at the top.
                    constraints: BoxConstraints(
                      minHeight: title == null
                          ? constraints.maxHeight - Space.s - Space.xl
                          : 0,
                    ),
                    child: Align(
                      alignment: title == null
                          ? Alignment.center
                          : Alignment.topCenter,
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(
                          maxWidth: contentWidth,
                        ),
                        child: body,
                      ),
                    ),
                  ),
                ),
              ),
            ),
    );
  }

  late final Stream<PhoneState> _phoneStates = watchPhoneState();
  late final Stream<DesktopState> _desktopStates = watchDesktopState();
}

/// The title bar's name: the mark, drawn for the band, and "Tawam".
class _Title extends StatelessWidget {
  const _Title();

  @override
  Widget build(BuildContext context) {
    // Shrinks rather than overflows with large text on a narrow phone.
    return FittedBox(
      fit: BoxFit.scaleDown,
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          const TawamMark(size: 46, onBand: true),
          const SizedBox(width: Space.m),
          Text(
            'Tawam',
            style: DefaultTextStyle.of(context).style
                .copyWith(fontSize: 24, letterSpacing: -0.5),
          ),
        ],
      ),
    );
  }
}

/// No phone core and no daemon (a desktop build run as the phone, tests):
/// the mark and tagline alone; or, on Android, why the core didn't start.
class _NoCore extends StatefulWidget {
  const _NoCore();

  @override
  State<_NoCore> createState() => _NoCoreState();
}

class _NoCoreState extends State<_NoCore> {
  /// Why the phone core didn't start (say the Android Keystore failed).
  String? _error;

  @override
  void initState() {
    super.initState();
    AndroidSystem.startError().then((error) {
      if (mounted && error != null) setState(() => _error = error);
    });
  }

  @override
  Widget build(BuildContext context) {
    final error = _error;
    if (error != null) {
      return MarkHero(title: 'Tawam couldn\'t start', message: error);
    }
    return const MarkHero(
      title: 'Tawam',
      message: 'Your phone and desktop, twinned.',
    );
  }
}
