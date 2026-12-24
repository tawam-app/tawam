import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/brand.dart';
import 'package:tawam/src/rust/api/desktop.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/phone_features.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// The desktop's transfers either way, with their progress; nothing while
/// there are none.
class DesktopTransfersCard extends StatefulWidget {
  const DesktopTransfersCard({super.key, required this.phoneNames});

  /// Phone ID → name, to say who a transfer is with.
  final Map<String, String> phoneNames;

  @override
  State<DesktopTransfersCard> createState() => _DesktopTransfersCardState();
}

class _DesktopTransfersCardState extends State<DesktopTransfersCard> {
  late final Stream<List<DesktopTransfer>> _transfers = watchDesktopTransfers();

  /// Finished transfers stay a little while, then leave the list, the way a
  /// download bar clears itself; ones already finished when the window
  /// opened aren't shown.
  final _leaving = <String, Timer>{};
  final _gone = <String>{};
  var _seenAny = false;

  static const _lingerDone = Duration(seconds: 8);

  /// Long enough to read why.
  static const _lingerFailed = Duration(seconds: 30);

  @override
  void dispose() {
    for (final timer in _leaving.values) {
      timer.cancel();
    }
    super.dispose();
  }

  Future<void> _call(Future<void> Function() call) async {
    try {
      await call();
    } on AnyhowException catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  /// [list] less the transfers that finished a while ago.
  List<DesktopTransfer> _showing(List<DesktopTransfer> list) {
    for (final t in list) {
      if (t.state == 'active') {
        _leaving.remove(t.id)?.cancel();
        _gone.remove(t.id);
      } else if (!_seenAny) {
        _gone.add(t.id);
      } else if (!_gone.contains(t.id) && !_leaving.containsKey(t.id)) {
        _leaving[t.id] = Timer(
          t.state == 'done' ? _lingerDone : _lingerFailed,
          () {
            if (!mounted) return;
            setState(() {
              _leaving.remove(t.id);
              _gone.add(t.id);
            });
          },
        );
      }
    }
    _seenAny = true;
    return [
      for (final t in list)
        if (!_gone.contains(t.id)) t,
    ];
  }

  @override
  Widget build(BuildContext context) {
    return StreamBuilder<List<DesktopTransfer>>(
      stream: _transfers,
      builder: (context, snapshot) {
        final list = snapshot.hasData
            ? _showing(snapshot.data!)
            : const <DesktopTransfer>[];
        return AnimatedSize(
          duration: const Duration(milliseconds: 300),
          curve: Curves.easeOutCubic,
          alignment: Alignment.topCenter,
          child: list.isEmpty
              ? const SizedBox(width: double.infinity)
              : Card(
                  key: const Key('transfers-card'),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 8),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        const CardTitle(Icons.swap_vert_rounded, 'Transfers'),
                        for (final t in list) _tile(context, t),
                      ],
                    ),
                  ),
                ),
        );
      },
    );
  }

  Widget _tile(BuildContext context, DesktopTransfer t) {
    final phone = widget.phoneNames[t.phoneId] ?? 'your phone';
    final what = t.files > 1 ? '${t.name} and ${t.files - 1} more' : t.name;
    final active = t.state == 'active';
    final String status;
    if (active) {
      status = [
        '${formatBytes(t.done)} of ${formatBytes(t.total)}',
        // "Waiting for the phone to come back"
        if (t.detail.isNotEmpty) t.detail,
      ].join(' · ');
    } else if (t.detail.isNotEmpty) {
      status = t.detail;
    } else {
      status = t.incoming ? 'Received from $phone' : 'Sent to $phone';
    }
    return ListTile(
      key: Key('transfer-${t.id}'),
      leading: Icon(t.incoming ? Icons.download_rounded : Icons.upload_rounded),
      title: Text(what, maxLines: 1, overflow: TextOverflow.ellipsis),
      subtitle: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (active) ...[
            const SizedBox(height: 4),
            LinearProgressIndicator(
              value: t.total == 0 ? null : t.done / t.total,
            ),
            const SizedBox(height: 4),
          ],
          Text(status),
        ],
      ),
      trailing: active
          ? IconButton(
              key: Key('cancel-${t.id}'),
              tooltip: 'Cancel',
              icon: const Icon(Icons.close_rounded),
              onPressed: () => _call(() => cancelDesktopTransfer(id: t.id)),
            )
          : Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (t.incoming && t.state == 'done')
                  IconButton(
                    key: Key('show-${t.id}'),
                    tooltip: 'Show in folder',
                    icon: const Icon(Icons.folder_open_rounded),
                    onPressed: () => _call(() => showDesktopTransfer(id: t.id)),
                  ),
                const SizedBox(width: Space.xs),
                _Finished(
                  key: Key('finished-${t.id}'),
                  ok: t.state == 'done',
                  linger: t.state == 'done' ? _lingerDone : _lingerFailed,
                ),
              ],
            ),
    );
  }
}

/// A finished transfer's mark: a check (or a "!" when it failed) popping in
/// inside a ring that runs down until the row leaves the list.
class _Finished extends StatefulWidget {
  const _Finished({super.key, required this.ok, required this.linger});

  final bool ok;

  /// How long the row stays: the ring empties over it.
  final Duration linger;

  @override
  State<_Finished> createState() => _FinishedState();
}

class _FinishedState extends State<_Finished>
    with SingleTickerProviderStateMixin {
  late final _left = AnimationController(
    vsync: this,
    duration: widget.linger,
    value: 1,
  )..reverse();

  @override
  void dispose() {
    _left.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final color = widget.ok
        ? TawamStatusColors.of(context).connected
        : scheme.error;
    return Semantics(
      label: widget.ok ? 'Done' : 'Didn’t go through',
      child: SizedBox.square(
        dimension: 28,
        child: AnimatedBuilder(
          animation: _left,
          builder: (context, child) => CustomPaint(
            painter: _RingPainter(
              left: _left.value,
              color: color,
              track: color.withValues(alpha: 0.18),
            ),
            child: child,
          ),
          child: Center(
            // The mark pops in once, with a little overshoot.
            child: TweenAnimationBuilder<double>(
              tween: Tween(begin: 0, end: 1),
              duration: const Duration(milliseconds: 420),
              curve: Curves.easeOutBack,
              builder: (context, scale, child) =>
                  Transform.scale(scale: scale, child: child),
              child: Icon(
                widget.ok ? Icons.check_rounded : Icons.priority_high_rounded,
                size: 16,
                color: color,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// A thin ring: the part [left] (1 to 0) drawn clockwise from the top, over a
/// faint full track.
class _RingPainter extends CustomPainter {
  _RingPainter({required this.left, required this.color, required this.track});

  final double left;
  final Color color;
  final Color track;

  @override
  void paint(Canvas canvas, Size size) {
    const stroke = 2.5;
    final rect = (Offset.zero & size).deflate(stroke / 2);
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = stroke
      ..strokeCap = StrokeCap.round;
    canvas
      ..drawArc(rect, 0, 2 * math.pi, false, paint..color = track)
      ..drawArc(
        rect,
        -math.pi / 2,
        2 * math.pi * left,
        false,
        paint..color = color,
      );
  }

  @override
  bool shouldRepaint(_RingPainter old) =>
      old.left != left || old.color != color || old.track != track;
}

/// The desktop's file settings: the receive switch, and where files go (the
/// user can pick another folder, or go back to the default).
class DesktopFilesCard extends StatefulWidget {
  const DesktopFilesCard({super.key});

  @override
  State<DesktopFilesCard> createState() => _DesktopFilesCardState();
}

class _DesktopFilesCardState extends State<DesktopFilesCard> {
  bool? _receive;
  String? _dir;
  bool _isDefault = true;
  // The folder changes after the file chooser closes; the daemon says so.
  StreamSubscription<DesktopState>? _changes;

  @override
  void initState() {
    super.initState();
    desktopFilesReceive().then(
      (v) => mounted ? setState(() => _receive = v) : null,
      onError: (Object _) {},
    );
    _loadDir();
    _changes = watchDesktopState().listen((_) => _loadDir());
  }

  @override
  void dispose() {
    _changes?.cancel();
    super.dispose();
  }

  void _loadDir() {
    desktopFilesDir().then(
      (v) => mounted ? setState(() => _dir = v) : null,
      onError: (Object _) {},
    );
    desktopFilesDirIsDefault().then(
      (v) => mounted ? setState(() => _isDefault = v) : null,
      onError: (Object _) {},
    );
  }

  Future<void> _folder(Future<void> Function() action) async {
    try {
      await action();
      _loadDir();
    } on AnyhowException catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  Future<void> _setReceive(bool v) async {
    setState(() => _receive = v);
    try {
      await setDesktopFilesReceive(enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _receive = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final dir = _dir;
    return Card(
      key: const Key('files-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.folder_rounded, 'Files'),
            SwitchListTile(
              key: const Key('files-receive'),
              title: const Text('Receive files from your phone'),
              value: _receive ?? true,
              onChanged: _receive == null ? null : _setReceive,
            ),
            ListTile(
              key: const Key('files-dir'),
              title: const Text('Save received files in'),
              subtitle: Text(
                dir == null || dir.isEmpty ? 'Downloads/Tawam' : dir,
              ),
              trailing: Wrap(
                spacing: 8,
                children: [
                  if (!_isDefault)
                    TextButton(
                      key: const Key('files-dir-reset'),
                      onPressed: () => _folder(resetDesktopFilesDir),
                      child: const Text('Use default'),
                    ),
                  TextButton(
                    key: const Key('files-dir-change'),
                    onPressed: () => _folder(pickDesktopFilesDir),
                    child: const Text('Change…'),
                  ),
                ],
              ),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
              child: Text(
                'To send files, use the send button next to your phone, drop '
                'them on this window, or right-click them in your file '
                'manager (Send with Tawam).',
                style: Theme.of(context).textTheme.bodySmall,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The phone's file settings: the receive switch, and how to send. Progress
/// shows in Android's notifications.
class PhoneFilesCard extends StatefulWidget {
  const PhoneFilesCard({super.key, required this.desktopId});

  /// The desktop these switches are about.
  final String desktopId;

  @override
  State<PhoneFilesCard> createState() => _PhoneFilesCardState();
}

class _PhoneFilesCardState extends State<PhoneFilesCard> {
  String get _desktop => widget.desktopId;

  bool? _receive;

  /// Android 8–9 without the storage permission: files land in Tawam's own
  /// folder instead of Download.
  var _cantWriteDownloads = false;

  // Back from Android's permission dialog.
  late final _lifecycle = AppLifecycleListener(onResume: _checkDownloads);

  @override
  void initState() {
    super.initState();
    filesReceiveEnabled(desktopId: _desktop).then(
      (v) => mounted ? setState(() => _receive = v) : null,
      onError: (Object _) {},
    );
    _checkDownloads();
    _lifecycle;
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    super.dispose();
  }

  Future<void> _checkDownloads() async {
    final can = await AndroidSystem.canWriteDownloads();
    if (mounted) setState(() => _cantWriteDownloads = can == false);
  }

  Future<void> _set(bool v) async {
    setState(() => _receive = v);
    try {
      await setFilesReceiveEnabled(desktopId: _desktop, enabled: v);
    } on AnyhowException catch (e) {
      if (!mounted) return;
      setState(() => _receive = !v);
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(e.message)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    return Card(
      key: const Key('phone-files-card'),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const CardTitle(Icons.folder_rounded, 'Files'),
            SwitchListTile(
              key: const Key('phone-files-receive'),
              title: const Text('Receive files from your desktop'),
              subtitle: Text(
                phoneOnIos
                    ? 'Saved in Files, in Tawam’s Tawam folder'
                    : 'Saved in Download/Tawam',
              ),
              value: _receive ?? true,
              onChanged: _receive == null ? null : _set,
            ),
            if (_cantWriteDownloads)
              ListTile(
                key: const Key('phone-files-allow-downloads'),
                leading: const Icon(Icons.folder_off_rounded),
                title: const Text('Allow saving to Download'),
                subtitle: const Text(
                  'On this Android version Tawam needs the storage '
                  'permission for that. Until then, files go to Tawam’s own '
                  'folder (Android/data/app.tawam.mobile).',
                ),
                trailing: TextButton(
                  onPressed: AndroidSystem.requestWriteDownloads,
                  child: const Text('Allow'),
                ),
              ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
              child: Text(
                phoneOnIos
                    ? 'To send files, use Send files, or share them from any '
                          'app to Tawam. They go while Tawam is open.'
                    : 'To send files, share them from any app to “Send to desktop”.',
                style: textTheme.bodySmall,
              ),
            ),
            if (phoneOnIos) const _ReceivedFiles(),
          ],
        ),
      ),
    );
  }
}

/// Transfers in progress on the iPhone, with Cancel. Android shows these as
/// notifications instead.
class PhoneTransfersCard extends StatefulWidget {
  const PhoneTransfersCard({super.key});

  @override
  State<PhoneTransfersCard> createState() => _PhoneTransfersCardState();
}

class _PhoneTransfersCardState extends State<PhoneTransfersCard> {
  final _active = <String, Map<Object?, Object?>>{};
  StreamSubscription<Map<Object?, Object?>>? _sub;

  @override
  void initState() {
    super.initState();
    _sub = AndroidSystem.watchTransfers().listen((event) {
      final id = event['id'] as String? ?? '';
      if (id.isEmpty) return;
      setState(() {
        if (event['state'] == 'active') {
          _active[id] = event;
        } else {
          _active.remove(id);
        }
      });
      if (event['state'] != 'active') _tellEnd(event);
    }, onError: (Object _) {});
  }

  void _tellEnd(Map<Object?, Object?> t) {
    final detail = t['detail'] as String? ?? '';
    final files = t['files'] as int? ?? 1;
    final what = files > 1 ? '$files files' : '${t['name']}';
    final side = _otherSide(t);
    final text = detail.isNotEmpty
        ? detail
        : [
            t['incoming'] == true ? 'Received $what' : 'Sent $what',
            ?side,
          ].join(' · ');
    ScaffoldMessenger.maybeOf(context)
        ?.showSnackBar(SnackBar(content: Text(text)));
  }

  /// "To Workstation" or "From Laptop": worth saying only with several
  /// paired.
  String? _otherSide(Map<Object?, Object?> t) {
    final name = t['desktop'] as String?;
    if (name == null || phoneState().desktops.length < 2) return null;
    return t['incoming'] == true ? 'From $name' : 'To $name';
  }

  @override
  void dispose() {
    _sub?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_active.isEmpty) return const SizedBox.shrink();
    return Card(
      key: const Key('phone-transfers-card'),
      child: Column(
        children: [
          for (final t in _active.values)
            ListTile(
              key: Key('phone-transfer-${t['id']}'),
              title: Text('${t['name']}'),
              subtitle: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  if (_otherSide(t) case final side?) Text(side),
                  LinearProgressIndicator(
                    value: (t['total'] as int? ?? 0) == 0
                        ? null
                        : ((t['done'] as num?)?.toDouble() ?? 0) /
                              ((t['total'] as num?)?.toDouble() ?? 1),
                  ),
                ],
              ),
              trailing: IconButton(
                key: Key('phone-cancel-${t['id']}'),
                tooltip: 'Cancel',
                icon: const Icon(Icons.close_rounded),
                onPressed: () =>
                    AndroidSystem.cancelTransfer(t['id'] as String? ?? ''),
              ),
            ),
        ],
      ),
    );
  }
}

class _ReceivedFiles extends StatefulWidget {
  const _ReceivedFiles();

  @override
  State<_ReceivedFiles> createState() => _ReceivedFilesState();
}

class _ReceivedFilesState extends State<_ReceivedFiles> {
  var _files = <Map<Object?, Object?>>[];

  @override
  void initState() {
    super.initState();
    AndroidSystem.receivedFiles().then((files) {
      if (mounted) setState(() => _files = files ?? []);
    }, onError: (Object _) {});
  }

  @override
  Widget build(BuildContext context) {
    if (_files.isEmpty) return const SizedBox.shrink();
    final several = phoneState().desktops.length > 1;
    return Column(
      children: [
        for (final file in _files)
          ListTile(
            title: Text('${file['name']}'),
            subtitle: several && file['desktop'] != null
                ? Text('From ${file['desktop']}')
                : null,
            trailing: TextButton(
              onPressed: () =>
                  AndroidSystem.shareFile(file['path'] as String? ?? ''),
              child: const Text('Share'),
            ),
          ),
      ],
    );
  }
}

/// "1.4 MB", "820 KB", "12 bytes".
String formatBytes(int bytes) {
  const units = ['KB', 'MB', 'GB', 'TB'];
  if (bytes < 1000) return bytes == 1 ? '1 byte' : '$bytes bytes';
  var value = bytes / 1000;
  var unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit++;
  }
  final digits = value < 10 ? 1 : 0;
  return '${value.toStringAsFixed(digits)} ${units[unit]}';
}
