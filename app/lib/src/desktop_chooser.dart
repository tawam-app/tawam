import 'package:flutter/material.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/desktop_guard.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/system.dart';

/// Which desktop to send to: the only one paired, without asking; else the
/// one picked in a sheet. Null if none is paired or the user backs out.
Future<DesktopInfo?> chooseDesktop(
  BuildContext context, {
  required String title,
}) async {
  final paired = phoneState().desktops;
  if (paired.length < 2) return paired.firstOrNull?.info;
  final last = await AndroidSystem.lastDesktop();
  if (!context.mounted) return null;
  return showModalBottomSheet<DesktopInfo>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: true,
    // Room left above it to tap away, however long the list.
    constraints: BoxConstraints(
      maxWidth: 560,
      maxHeight: MediaQuery.sizeOf(context).height * 0.85,
    ),
    builder: (_) => _Chooser(
      title: title,
      order: chooserOrder(phoneState().desktops, last),
    ),
  );
}

/// Connected desktops first, then the others; in each, [last] on top and the
/// rest as paired.
List<String> chooserOrder(List<PairedDesktop> desktops, String? last) {
  List<String> group(bool connected) {
    final ids = [
      for (final d in desktops)
        if ((d.link == LinkState.connected) == connected) d.info.id,
    ];
    if (ids.remove(last)) ids.insert(0, last!);
    return ids;
  }

  return [...group(true), ...group(false)];
}

class _Chooser extends StatelessWidget {
  const _Chooser({required this.title, required this.order});

  final String title;

  /// Fixed while open, so rows don't move under a finger.
  final List<String> order;

  @override
  Widget build(BuildContext context) => PhoneStateBuilder(
    builder: (context, state) {
      final byId = {for (final d in state.desktops) d.info.id: d};
      final desktops = [for (final id in order) ?byId[id]];
      if (desktops.isEmpty) {
        // All unpaired meanwhile: nothing left to choose.
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (context.mounted && ModalRoute.of(context)!.isCurrent) {
            Navigator.pop(context);
          }
        });
      }
      return ListView(
        key: const Key('desktop-chooser'),
        shrinkWrap: true,
        padding: const EdgeInsets.only(bottom: Space.l),
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(Space.xl, 0, Space.xl, Space.s),
            child: Semantics(
              header: true,
              child: Text(title, style: Theme.of(context).textTheme.titleLarge),
            ),
          ),
          for (final d in desktops)
            ListTile(
              key: Key('choose-${d.info.id}'),
              contentPadding: const EdgeInsets.symmetric(horizontal: Space.xl),
              leading: Icon(
                d.link == LinkState.connected
                    ? Icons.computer_rounded
                    : Icons.schedule_send_rounded,
              ),
              title: Text(
                d.info.name,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
              subtitle: Text(switch (d.link) {
                LinkState.connected => 'Connected',
                LinkState.refused =>
                  'Didn’t accept this phone · goes if it does',
                LinkState.searching ||
                LinkState.idle => 'Away · goes when it’s back',
              }),
              onTap: () => Navigator.pop(context, d.info),
            ),
        ],
      );
    },
  );
}
