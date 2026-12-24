import 'dart:io';

import 'package:flutter/foundation.dart';

/// Features that exist on Android today. On iPhone each one shows only when
/// it is built, so Settings and the home screen don't show controls that
/// do nothing.
enum PhoneFeature {
  clipboard,
  files,
  links,
  notifications,
  media,
  mirror,

  /// The camera as the desktop's webcam.
  webcam,
  controls,

  /// Setting the ringer and media volume. No iPhone app may.
  ringer,
  desktopPower,

  /// Wake-on-LAN. An iPhone needs Apple's multicast entitlement for it.
  wakeDesktop,
}

/// When set, every feature is on (`true`) or off (`false`), for tests.
@visibleForTesting
bool? debugPhoneFeaturesReady;

/// Pretend this host is an iPhone, for tests of the per-feature list.
@visibleForTesting
bool? debugPhoneOnIos;

bool get phoneOnIos => debugPhoneOnIos ?? Platform.isIOS;

/// Whether `feature` is built on this phone.
bool phoneHas(PhoneFeature feature) {
  if (debugPhoneFeaturesReady == false) return false;
  if (debugPhoneFeaturesReady == true) return true;
  if (!phoneOnIos) return true;
  return switch (feature) {
    PhoneFeature.clipboard ||
    PhoneFeature.files ||
    PhoneFeature.links ||
    PhoneFeature.mirror ||
    PhoneFeature.webcam ||
    PhoneFeature.controls ||
    PhoneFeature.desktopPower => true,
    _ => false,
  };
}

/// Whether any phone feature is built. Kept for screens that used to hide
/// everything on iPhone at once.
bool get phoneFeaturesReady =>
    debugPhoneFeaturesReady ?? PhoneFeature.values.any(phoneHas);
