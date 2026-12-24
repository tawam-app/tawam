import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/tawam_mark.dart';
import 'package:tawam/src/time_ago.dart';

/// The most desktops one phone pairs with (`MAX_DESKTOPS` in the core).
const maxDesktops = 8;

/// Searching this many times without success reads as "offline".
const _offlineAfterAttempts = 3;

/// How the mark shows a link state.
TawamMarkState markStateFor(PairedDesktop desktop) => switch (desktop.link) {
  LinkState.idle => TawamMarkState.idle,
  LinkState.connected => TawamMarkState.connected,
  LinkState.searching when desktop.attempt >= _offlineAfterAttempts =>
    TawamMarkState.offline,
  LinkState.searching => TawamMarkState.searching,
  LinkState.refused => TawamMarkState.offline,
};

/// "Last together 5 min ago", if it has been since the core started.
String? lastTogether(int? ms) => ms == null
    ? null
    : 'Last together ${timeAgo(DateTime.fromMillisecondsSinceEpoch(ms))}.';

/// How the link to one desktop is, as a title and the line under it.
(String, String) linkWords(PairedDesktop paired) {
  final name = paired.info.name;
  final last = lastTogether(paired.lastConnectedMs?.toInt());
  // A refusal is no proof the desktop unpaired this phone (anyone on the
  // network can send one), so the pairing stays until the user forgets it.
  if (paired.link == LinkState.refused) {
    return (
      '$name didn’t accept this phone',
      'If it was unpaired there, forget it here and pair again. Until '
          'then, Tawam keeps trying.',
    );
  }
  return switch (markStateFor(paired)) {
    TawamMarkState.connected => (
      'Together with $name',
      [
        if (paired.rttMs != null) '${paired.rttMs} ms',
        if (paired.address != null) paired.address!,
      ].join(' · '),
    ),
    TawamMarkState.offline => (
      '$name is away',
      [
        ?last,
        'Tawam keeps trying in the background. Both need to be on the same '
            'network.',
      ].join(' '),
    ),
    _ => ('Looking for $name…', last ?? ''),
  };
}

/// Several desktops summed up for the home screen's band: how the dots
/// stand, the title, and the line under it.
(TawamMarkState, String, String) summaryWords(List<PairedDesktop> desktops) {
  final count = desktops.length;
  final connected = desktops.where((d) => d.link == LinkState.connected).length;
  if (connected > 0) {
    return (
      TawamMarkState.connected,
      switch (connected) {
        2 when count == 2 => 'Together with both desktops',
        _ when connected == count => 'Together with all $count desktops',
        _ => 'Together with $connected of $count desktops',
      },
      '',
    );
  }
  final times = [for (final d in desktops) ?d.lastConnectedMs?.toInt()];
  final last = lastTogether(
    times.isEmpty ? null : times.reduce((a, b) => a > b ? a : b),
  );
  if (desktops.any((d) => markStateFor(d) == TawamMarkState.searching)) {
    return (TawamMarkState.searching, 'Looking for your desktops…', last ?? '');
  }
  if (desktops.every((d) => d.link == LinkState.refused)) {
    return (
      TawamMarkState.offline,
      'Your desktops didn’t accept this phone',
      'Open one below to see what to do.',
    );
  }
  return (
    TawamMarkState.offline,
    'Your desktops are away',
    [
      ?last,
      'Tawam keeps trying in the background. A desktop needs to be on the '
          'same network.',
    ].join(' '),
  );
}
