import 'dart:io';

import 'package:flutter/foundation.dart';

/// Features that exist on Android today. Hidden on iPhone until they are built,
/// so Settings and the home screen don't show controls that do nothing.
@visibleForTesting
bool? debugPhoneFeaturesReady;

@visibleForTesting
bool? debugPhoneControlsReady;

@visibleForTesting
bool? debugPhoneDesktopPowerReady;

bool get phoneFeaturesReady => debugPhoneFeaturesReady ?? !Platform.isIOS;

/// Ring, flashlight and brightness. iPhone has no ringer or media volume.
bool get phoneControlsReady =>
    debugPhoneControlsReady ?? debugPhoneFeaturesReady ?? true;

/// Lock and sleep the desktop from the phone. Wake stays off on iPhone
/// until the multicast entitlement exists.
bool get phoneDesktopPowerReady =>
    debugPhoneDesktopPowerReady ?? debugPhoneFeaturesReady ?? true;

/// Wake-on-LAN. Hidden on iPhone: this build has no multicast entitlement.
bool get phoneWakeDesktopReady => phoneDesktopPowerReady && !Platform.isIOS;

/// Setting the ringer and media volume. No iPhone app may.
bool get phoneRingerReady => phoneControlsReady && !Platform.isIOS;
