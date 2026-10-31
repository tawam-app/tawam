import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

/// Tawam brand colors. Keep in sync with `scripts/brand.py` and `docs/brand.md`.
abstract final class TawamColors {
  /// Primary. 5.1:1 with white text.
  static const blue = Color(0xFF1F66E5);

  /// Second dot on blue or dark backgrounds. Never text on light backgrounds.
  static const mint = Color(0xFF8CE8C8);

  /// Second dot and accents on light backgrounds (3.1:1 on white).
  static const mintDeep = Color(0xFF12A57C);

  /// Text and dark backgrounds.
  static const ink = Color(0xFF071A33);

  /// Blue for dark backgrounds (7.2:1 on ink).
  static const sky = Color(0xFF6EA8FF);
}

/// What a link's state looks like: the dot next to a device, the tint of
/// its status card. Mint means the twins are together.
@immutable
class TawamStatusColors extends ThemeExtension<TawamStatusColors> {
  const TawamStatusColors({
    required this.connected,
    required this.searching,
    required this.offline,
    required this.attention,
  });

  final Color connected;
  final Color searching;
  final Color offline;

  /// Something for the user to do (allow a phone, battery restricted).
  final Color attention;

  static const light = TawamStatusColors(
    connected: TawamColors.mintDeep,
    searching: TawamColors.blue,
    offline: Color(0xFF8592A8),
    attention: Color(0xFFB86E00),
  );

  static const dark = TawamStatusColors(
    connected: TawamColors.mint,
    searching: TawamColors.sky,
    offline: Color(0xFF6E80A0),
    attention: Color(0xFFF2B451),
  );

  static TawamStatusColors of(BuildContext context) =>
      Theme.of(context).extension<TawamStatusColors>()!;

  @override
  TawamStatusColors copyWith({
    Color? connected,
    Color? searching,
    Color? offline,
    Color? attention,
  }) => TawamStatusColors(
    connected: connected ?? this.connected,
    searching: searching ?? this.searching,
    offline: offline ?? this.offline,
    attention: attention ?? this.attention,
  );

  @override
  TawamStatusColors lerp(TawamStatusColors? other, double t) {
    if (other == null) return this;
    return TawamStatusColors(
      connected: Color.lerp(connected, other.connected, t)!,
      searching: Color.lerp(searching, other.searching, t)!,
      offline: Color.lerp(offline, other.offline, t)!,
      attention: Color.lerp(attention, other.attention, t)!,
    );
  }
}

/// Spacing steps; use these rather than other numbers.
abstract final class Space {
  static const xs = 4.0;
  static const s = 8.0;
  static const m = 12.0;
  static const l = 16.0;
  static const xl = 24.0;
  static const xxl = 32.0;
}

/// Corner radii by what's rounded: small parts, cards, dialogs and sheets.
/// Drawn as continuous corners ([RoundedSuperellipseBorder]).
abstract final class Corners {
  static const small = 12.0;
  static const card = 22.0;
  static const sheet = 28.0;
}

const _light = ColorScheme(
  brightness: Brightness.light,
  primary: TawamColors.blue,
  onPrimary: Colors.white,
  primaryContainer: Color(0xFFDCE7FC),
  onPrimaryContainer: Color(0xFF0B2A66),
  secondary: TawamColors.mintDeep,
  onSecondary: Colors.white,
  secondaryContainer: Color(0xFFD3F5E8),
  onSecondaryContainer: Color(0xFF06402F),
  tertiary: Color(0xFF5B5BD6),
  onTertiary: Colors.white,
  error: Color(0xFFC62F3A),
  onError: Colors.white,
  errorContainer: Color(0xFFFCE3E4),
  onErrorContainer: Color(0xFF5C0C12),
  // Cool, faintly blue whites; cards are pure white on them.
  surface: Color(0xFFF4F6FB),
  onSurface: TawamColors.ink,
  onSurfaceVariant: Color(0xFF4A5872),
  surfaceDim: Color(0xFFD5DDEA),
  surfaceBright: Colors.white,
  surfaceContainerLowest: Colors.white,
  surfaceContainerLow: Color(0xFFEEF2F9),
  surfaceContainer: Color(0xFFE8EDF6),
  surfaceContainerHigh: Color(0xFFE2E8F3),
  surfaceContainerHighest: Color(0xFFDBE3EF),
  outline: Color(0xFF8592A8),
  outlineVariant: Color(0xFFD5DDE9),
  inverseSurface: TawamColors.ink,
  onInverseSurface: Colors.white,
  inversePrimary: TawamColors.sky,
  shadow: Colors.black,
  scrim: Colors.black,
  surfaceTint: Colors.transparent,
);

const _dark = ColorScheme(
  brightness: Brightness.dark,
  primary: TawamColors.sky,
  onPrimary: TawamColors.ink,
  primaryContainer: Color(0xFF15427F),
  onPrimaryContainer: Color(0xFFD6E5FF),
  secondary: TawamColors.mint,
  onSecondary: Color(0xFF003828),
  secondaryContainer: Color(0xFF0F5A45),
  onSecondaryContainer: Color(0xFFC5F7E4),
  tertiary: Color(0xFFB4B4FF),
  onTertiary: Color(0xFF1E1E6B),
  error: Color(0xFFFF8A8F),
  onError: Color(0xFF4A0A10),
  errorContainer: Color(0xFF7A1D25),
  onErrorContainer: Color(0xFFFFDADC),
  // Ink, and lighter inks above it: never neutral gray.
  surface: TawamColors.ink,
  onSurface: Color(0xFFE8EEF8),
  onSurfaceVariant: Color(0xFFA7B6CE),
  surfaceDim: TawamColors.ink,
  surfaceBright: Color(0xFF1E3C66),
  surfaceContainerLowest: Color(0xFF04122A),
  surfaceContainerLow: Color(0xFF0C2241),
  surfaceContainer: Color(0xFF10284A),
  surfaceContainerHigh: Color(0xFF152F55),
  surfaceContainerHighest: Color(0xFF1B3760),
  outline: Color(0xFF6E80A0),
  outlineVariant: Color(0xFF233B5E),
  inverseSurface: Color(0xFFE8EEF8),
  onInverseSurface: TawamColors.ink,
  inversePrimary: TawamColors.blue,
  shadow: Colors.black,
  scrim: Colors.black,
  surfaceTint: Colors.transparent,
);

ThemeData tawamTheme(Brightness brightness) {
  final dark = brightness == Brightness.dark;
  final scheme = dark ? _dark : _light;
  final base = ThemeData(
    colorScheme: scheme,
    brightness: brightness,
    // Bundled: rounded like the mark, and it writes Arabic too.
    fontFamily: 'Rubik',
  );
  // Tight tracking, the way Apple sets type: Material's wide letter
  // spacing is what makes text read "Android". Big text tighter still.
  TextStyle? tight(TextStyle? style, double spacing, [FontWeight? weight]) =>
      style?.copyWith(letterSpacing: spacing, fontWeight: weight, height: 1.3);
  final t = base.textTheme;
  final text = t.copyWith(
    displaySmall: tight(t.displaySmall, -0.8, FontWeight.w600),
    headlineMedium: tight(t.headlineMedium, -0.6, FontWeight.w600),
    headlineSmall: tight(t.headlineSmall, -0.5, FontWeight.w600),
    titleLarge: tight(t.titleLarge, -0.4, FontWeight.w600),
    titleMedium: tight(t.titleMedium, -0.2, FontWeight.w600),
    titleSmall: tight(t.titleSmall, -0.1, FontWeight.w600),
    bodyLarge: tight(t.bodyLarge, -0.2),
    bodyMedium: tight(t.bodyMedium, -0.1),
    bodySmall: tight(t.bodySmall, 0),
    labelLarge: tight(t.labelLarge, -0.1, FontWeight.w600),
    labelMedium: tight(t.labelMedium, 0),
    labelSmall: tight(t.labelSmall, 0),
  );
  // Continuous (squircle) corners, as on Apple's devices and icons.
  final small = RoundedSuperellipseBorder(
    borderRadius: BorderRadius.circular(Corners.small),
  );
  const buttonPadding = EdgeInsets.symmetric(horizontal: 20, vertical: 12);
  return base.copyWith(
    textTheme: text,
    scaffoldBackgroundColor: scheme.surface,
    // A press dims a little; no ink ripple spreading from the finger.
    splashFactory: NoSplash.splashFactory,
    highlightColor: scheme.onSurface.withValues(alpha: 0.06),
    // Pages slide in from the side and can be swiped back, everywhere.
    pageTransitionsTheme: PageTransitionsTheme(
      builders: {
        for (final platform in TargetPlatform.values)
          platform: const CupertinoPageTransitionsBuilder(),
      },
    ),
    extensions: [dark ? TawamStatusColors.dark : TawamStatusColors.light],
    appBarTheme: AppBarTheme(
      backgroundColor: scheme.surface,
      foregroundColor: scheme.onSurface,
      surfaceTintColor: Colors.transparent,
      scrolledUnderElevation: 0,
      centerTitle: false,
      titleTextStyle: text.titleLarge?.copyWith(color: scheme.onSurface),
    ),
    cardTheme: CardThemeData(
      // Light cards float on a soft shadow rather than sitting in a line;
      // on ink, a lighter ink is depth enough.
      elevation: dark ? 0 : 2,
      shadowColor: const Color(0xFF0B2A66).withValues(alpha: 0.10),
      color: dark ? scheme.surfaceContainerLow : scheme.surfaceContainerLowest,
      margin: const EdgeInsets.symmetric(vertical: 6),
      clipBehavior: Clip.antiAlias,
      shape: RoundedSuperellipseBorder(
        borderRadius: BorderRadius.circular(Corners.card),
      ),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        padding: buttonPadding,
        textStyle: text.labelLarge,
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        padding: buttonPadding,
        textStyle: text.labelLarge,
        side: BorderSide(color: scheme.outlineVariant),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(textStyle: text.labelLarge),
    ),
    listTileTheme: ListTileThemeData(
      iconColor: scheme.onSurfaceVariant,
      subtitleTextStyle: text.bodyMedium?.copyWith(
        color: scheme.onSurfaceVariant,
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(Corners.small),
      ),
    ),
    dialogTheme: DialogThemeData(
      backgroundColor: dark ? scheme.surfaceContainerHigh : Colors.white,
      shape: RoundedSuperellipseBorder(
        borderRadius: BorderRadius.circular(Corners.sheet),
      ),
    ),
    popupMenuTheme: PopupMenuThemeData(
      color: scheme.surfaceContainerHigh,
      shape: small,
    ),
    snackBarTheme: SnackBarThemeData(
      behavior: SnackBarBehavior.floating,
      shape: small,
    ),
    tooltipTheme: TooltipThemeData(
      waitDuration: const Duration(milliseconds: 400),
      decoration: BoxDecoration(
        color: scheme.inverseSurface,
        borderRadius: BorderRadius.circular(6),
      ),
      textStyle: text.bodySmall?.copyWith(color: scheme.onInverseSurface),
    ),
    dividerTheme: DividerThemeData(color: scheme.outlineVariant, space: 1),
  );
}
