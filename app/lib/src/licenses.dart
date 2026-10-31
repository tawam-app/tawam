import 'package:flutter/foundation.dart';

/// The Rust crates' notices for the licenses page, from
/// assets/licenses/rust.txt (`just licenses`, scripts/licenses/rust.hbs): one
/// entry per notice, under the names of the crates it applies to.
Iterable<LicenseEntry> rustLicenses(String notices) sync* {
  final rule = '=' * 80;
  final dashes = '-' * 80;
  // The first part is the file's own header.
  for (final part in notices.split('\n$rule\n').skip(1)) {
    final split = part.indexOf('\n$dashes\n');
    if (split < 0 || !part.startsWith('Crates: ')) continue;
    final crates = part
        .substring('Crates: '.length, part.indexOf('\n'))
        .split(', ')
        // "name version": the page groups by name, so versions of one crate share it.
        .map((crate) => crate.split(' ').first)
        .toSet();
    final text = part.substring(split + dashes.length + 2).trim();
    yield LicenseEntryWithLineBreaks(crates.toList(), text);
  }
}
