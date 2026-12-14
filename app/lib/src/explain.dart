import 'package:flutter/material.dart';
import 'package:tawam/src/system.dart';

/// Why Tawam asks Android for something: the same words in the first run and
/// wherever it's asked again later, as Play's disclosure rule wants
/// (docs/onboarding.md). Each ends in its affirmative button, beside a "Not
/// now" of equal weight.
class Explanation {
  const Explanation({
    required this.title,
    required this.body,
    this.action = 'Allow',
  });

  final String title;
  final List<String> body;
  final String action;

  /// Tawam's own notifications (Android 13+ asks).
  static const notify = Explanation(
    title: 'Show that Tawam is connected',
    body: [
      'Tawam keeps a quiet notification while it’s running, with a button to '
          'send your clipboard. File transfers show their progress there, and '
          'links and numbers from your desktop wait there for a tap.',
      'Android asks you to allow notifications. Without them Tawam still '
          'connects, but can’t show you what arrives.',
    ],
  );

  /// Tawam's notifications are off for good: Android's page for them.
  static const notifyBlocked = Explanation(
    title: 'Notifications are off',
    body: [
      'Tawam still connects, but can’t show its status, file transfers, or '
          'the links and numbers your desktop sends.',
      'Android won’t ask again: turn on Tawam’s notifications in its '
          'settings.',
    ],
    action: 'Open settings',
  );

  /// Notification access: the prominent disclosure.
  static Explanation access({
    required String desktop,
    required bool mayRestrict,
  }) => Explanation(
    title: 'Your notifications on $desktop',
    body: [
      'See, answer and dismiss your phone’s notifications from your desktop. '
          'For that, Tawam reads the notifications your apps show: the app, '
          'the title, the text and its reply buttons.',
      'They go only to your paired desktop, over your own network, encrypted. '
          'Tawam keeps none of them and sends them nowhere else. Password '
          'managers, banking apps and one-time codes stay hidden unless you '
          'show them.',
      if (mayRestrict)
        'Android asks you to let Tawam read notifications. Greyed out? Open '
            'App info, tap ⋮, choose “Allow restricted settings”, then try '
            'again.'
      else
        'Android asks you to let Tawam read notifications.',
      'Not now turns this off. Turn it on in Settings any time, and off there '
          'or in Android’s settings.',
    ],
  );

  /// Running in the background (the battery exemption).
  static const battery = Explanation(
    title: 'Keep the connection open',
    body: [
      'Android may pause Tawam to save battery, which drops the connection. '
          'Keeping one connection open uses very little.',
      'Some phones need more than this; the tips say what. Not now: Tawam '
          'connects while you use it, and Settings asks again.',
    ],
  );

  /// The camera, to scan the pairing QR code.
  static const scan = Explanation(
    title: 'Scan with the camera',
    body: [
      'Tawam reads the QR code on your desktop’s screen with this phone’s '
          'camera. Nothing it sees is kept or sent anywhere.',
      'Android asks you for the camera next. Rather not? Pair by code '
          'instead.',
    ],
  );

  /// The camera was refused for good.
  static const scanBlocked = Explanation(
    title: 'The camera is off for Tawam',
    body: [
      'Android won’t ask for the camera again. Allow it in App info, under '
          'Permissions, or pair by code instead.',
    ],
    action: 'App info',
  );
}

/// [explanation] in a dialog; true if the user goes ahead.
Future<bool> explain(BuildContext context, Explanation explanation) async {
  final go = await showDialog<bool>(
    context: context,
    builder: (context) => AlertDialog(
      title: Text(explanation.title),
      content: SingleChildScrollView(
        child: Text(explanation.body.join('\n\n')),
      ),
      actions: [
        TextButton(
          key: const Key('explain-not-now'),
          onPressed: () => Navigator.pop(context, false),
          child: const Text('Not now'),
        ),
        FilledButton(
          key: const Key('explain-go'),
          onPressed: () => Navigator.pop(context, true),
          child: Text(explanation.action),
        ),
      ],
    ),
  );
  return go ?? false;
}

/// From Settings or the home screen: the explanation, then Android's dialog
/// for Tawam's notifications, or its settings page once it won't ask.
Future<void> askForNotifications(BuildContext context) async {
  final state = await AndroidSystem.notificationState();
  if (!context.mounted || state == null || state == PermissionState.granted) {
    return;
  }
  final blocked = state == PermissionState.blocked;
  if (!await explain(
    context,
    blocked ? Explanation.notifyBlocked : Explanation.notify,
  )) {
    return;
  }
  if (blocked) {
    await AndroidSystem.openNotificationSettings();
  } else {
    await AndroidSystem.requestNotificationPermission();
  }
}

/// From Settings: the disclosure, then Android's notification access page.
/// False if the user said not now.
Future<bool> askForNotificationAccess(
  BuildContext context, {
  required String desktop,
}) async {
  final mayRestrict = await AndroidSystem.mayRestrictSettings() ?? false;
  if (!context.mounted) return false;
  if (!await explain(
    context,
    Explanation.access(desktop: desktop, mayRestrict: mayRestrict),
  )) {
    return false;
  }
  await AndroidSystem.requestNotificationAccess();
  return true;
}

/// From Settings or the home screen: the explanation, then Android's
/// battery dialog.
Future<void> askToRunInBackground(BuildContext context) async {
  if (await explain(context, Explanation.battery)) {
    await AndroidSystem.requestBatteryExemption();
  }
}
