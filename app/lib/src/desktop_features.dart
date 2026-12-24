import 'package:flutter/material.dart';
import 'package:tawam/src/clipboard_card.dart';
import 'package:tawam/src/controls_card.dart';
import 'package:tawam/src/files_card.dart';
import 'package:tawam/src/links_card.dart';
import 'package:tawam/src/media_card.dart';
import 'package:tawam/src/mirror_card.dart';
import 'package:tawam/src/notifications_card.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/settings.dart';

/// The switches about one desktop, as entries of a settings list. With
/// [appRules] the notifications page also holds the phone-wide app list,
/// which Settings shows apart when several desktops are paired.
List<Widget> desktopFeatureEntries(
  DesktopInfo desktop, {
  required bool appRules,
}) {
  final id = desktop.id;
  return [
    if (phoneHas(PhoneFeature.notifications))
      SettingsEntry(
        key: const Key('settings-notifications'),
        desktop: desktop,
        icon: Icons.notifications_rounded,
        title: 'Notifications',
        summary: appRules
            ? 'Which apps, Do Not Disturb'
            : 'Sending them, Do Not Disturb',
        page: () => PhoneNotificationsCard(desktopId: id, appRules: appRules),
      ),
    if (phoneHas(PhoneFeature.clipboard))
      SettingsEntry(
        key: const Key('settings-clipboard'),
        desktop: desktop,
        icon: Icons.content_paste_rounded,
        title: 'Clipboard',
        summary: 'Copy here, paste on your desktop',
        page: () => PhoneClipboardCard(desktopId: id),
      ),
    if (phoneHas(PhoneFeature.files))
      SettingsEntry(
        key: const Key('settings-files'),
        desktop: desktop,
        icon: Icons.folder_rounded,
        title: 'Files',
        summary: 'Taking files your desktop sends',
        page: () => PhoneFilesCard(desktopId: id),
      ),
    if (phoneHas(PhoneFeature.links))
      SettingsEntry(
        key: const Key('settings-links'),
        desktop: desktop,
        icon: Icons.link_rounded,
        title: 'Links',
        summary: 'Links your desktop sends',
        page: () => PhoneLinksCard(desktopId: id),
      ),
    if (phoneHas(PhoneFeature.media))
      SettingsEntry(
        key: const Key('settings-media'),
        desktop: desktop,
        icon: Icons.music_note_rounded,
        title: 'Music and calls',
        summary: 'What’s playing, shown on your desktop',
        page: () => PhoneMediaCard(desktopId: id),
      ),
    if (phoneHas(PhoneFeature.mirror))
      SettingsEntry(
        key: const Key('settings-mirror'),
        desktop: desktop,
        icon: Icons.screen_share_rounded,
        title: 'Screen and camera',
        summary: 'Mirroring, the camera as a webcam',
        page: () => PhoneMirrorCard(desktopId: id),
      )
    else if (phoneHas(PhoneFeature.webcam))
      SettingsEntry(
        key: const Key('settings-mirror'),
        desktop: desktop,
        icon: Icons.videocam_rounded,
        title: 'Camera',
        summary: 'The camera as a webcam',
        page: () => PhoneMirrorCard(desktopId: id),
      ),
    if (phoneHas(PhoneFeature.controls))
      SettingsEntry(
        key: const Key('settings-controls'),
        desktop: desktop,
        icon: Icons.tune_rounded,
        title: 'Phone controls',
        summary: phoneHas(PhoneFeature.ringer)
            ? 'Ring, volume, flashlight'
            : 'Ring, flashlight, brightness',
        page: () => PhoneControlsCard(desktopId: id),
      ),
  ];
}
