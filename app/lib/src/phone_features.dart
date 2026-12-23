import 'dart:io';

import 'package:flutter/foundation.dart';

/// Features that exist on Android today. Hidden on iPhone until they are built,
/// so Settings and the home screen don't show controls that do nothing.
@visibleForTesting
bool? debugPhoneFeaturesReady;

bool get phoneFeaturesReady => debugPhoneFeaturesReady ?? !Platform.isIOS;
