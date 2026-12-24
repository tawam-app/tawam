import 'package:tawam/src/rust/api/phone.dart';

/// The ID of the first paired desktop, which the phone's screens are about
/// while they show only one; empty with none paired, which the core refuses.
String get firstDesktopId => phoneState().desktops.firstOrNull?.info.id ?? '';
