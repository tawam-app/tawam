import 'package:flutter/material.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:tawam/src/connection.dart';
import 'package:tawam/src/desktop_guard.dart';
import 'package:tawam/src/rust/api/phone.dart';
import 'package:tawam/src/settings.dart';
import 'package:tawam/src/system.dart';
import 'package:tawam/src/ui.dart';

/// Opens the connection check for the paired desktop `desktop`.
Future<void> openDiagnostics(BuildContext context, DesktopInfo desktop) =>
    Navigator.push(
      context,
      MaterialPageRoute<void>(
        builder: (_) => WhilePaired(
          desktopId: desktop.id,
          builder: (context, paired) =>
              DiagnosticsPage(desktopId: desktop.id, desktop: paired.info.name),
        ),
      ),
    );

/// Causes that typing the desktop's address can get around.
const _addressHelps = {
  Cause.notFound,
  Cause.desktopNotRunning,
  Cause.differentNetwork,
  Cause.addressChanged,
};

/// "Why isn't it connecting?": retries now, looks around the network for a
/// few seconds, then lists the likely causes, most likely first, each with
/// what to do about it.
class DiagnosticsPage extends StatefulWidget {
  const DiagnosticsPage({
    super.key,
    required this.desktopId,
    required this.desktop,
  });

  final String desktopId;

  /// The desktop's name.
  final String desktop;

  @override
  State<DiagnosticsPage> createState() => _DiagnosticsPageState();
}

class _DiagnosticsPageState extends State<DiagnosticsPage> {
  Diagnosis? _result;
  String? _error;
  var _checking = false;
  final _address = TextEditingController();
  String? _addressError;

  @override
  void initState() {
    super.initState();
    _check();
  }

  @override
  void dispose() {
    _address.dispose();
    super.dispose();
  }

  Future<void> _check() async {
    if (_checking) return;
    setState(() {
      _checking = true;
      _error = null;
    });
    try {
      final network = await AndroidSystem.networkInfo();
      final result = await diagnose(
        desktopId: widget.desktopId,
        network: NetworkInfo(
          onLan: network?['lan'] as bool?,
          vpn: network?['vpn'] == true,
          subnets: [
            for (final s in network?['subnets'] as List? ?? const [])
              s as String,
          ],
        ),
      );
      if (mounted) setState(() => _result = result);
    } on AnyhowException catch (e) {
      if (mounted) setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _checking = false);
    }
  }

  Future<void> _tryAddress() async {
    final address = _address.text.trim();
    if (address.isEmpty) return;
    try {
      await setDesktopAddress(desktopId: widget.desktopId, address: address);
    } on AnyhowException {
      setState(() => _addressError = 'That’s not an IP address');
      return;
    }
    setState(() => _addressError = null);
    await _check();
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final result = _result;
    final error = _error;
    return Scaffold(
      appBar: AppBar(title: const Text('Connection check')),
      body: SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 560),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (_checking) ...[
                  const LinearProgressIndicator(key: Key('diag-checking')),
                  const SizedBox(height: 12),
                  Text(
                    'Looking for ${widget.desktop} and trying to connect. '
                    'This takes up to 20 seconds.',
                    textAlign: TextAlign.center,
                    style: textTheme.bodyMedium,
                  ),
                  const SizedBox(height: 16),
                ],
                if (error != null)
                  Text(error, key: const Key('diag-error'))
                else if (result != null) ...[
                  for (final cause in result.causes)
                    _CauseCard(
                      cause: cause,
                      desktop: widget.desktop,
                      diagnosis: result,
                    ),
                  if (result.causes.any(_addressHelps.contains))
                    _addressCard(textTheme),
                ],
                // Paused by battery saving drops the link whatever else is
                // right; shown only while Android restricts Tawam.
                const BatteryCard(),
                const SizedBox(height: 16),
                if (result != null && result.tried.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: Text(
                      'Tried ${result.tried.join(', ')}',
                      key: const Key('diag-tried'),
                      textAlign: TextAlign.center,
                      style: textTheme.bodySmall,
                    ),
                  ),
                Wrap(
                  alignment: WrapAlignment.center,
                  spacing: 8,
                  children: [
                    OutlinedButton(
                      key: const Key('diag-again'),
                      onPressed: _checking ? null : _check,
                      child: const Text('Check again'),
                    ),
                    TextButton(
                      key: const Key('diag-share-log'),
                      onPressed: shareConnectionLog,
                      child: const Text('Share connection log'),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _addressCard(TextTheme textTheme) {
    return Card(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('Type the desktop’s address', style: textTheme.titleSmall),
            const SizedBox(height: 4),
            Text(
              'On ${widget.desktop}, open Tawam and click “Pair a phone”: '
              'it shows the address. Tawam remembers it once it works.',
              style: textTheme.bodyMedium,
            ),
            const SizedBox(height: 8),
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(
                  child: TextField(
                    key: const Key('diag-address'),
                    controller: _address,
                    keyboardType: const TextInputType.numberWithOptions(
                      decimal: true,
                    ),
                    decoration: InputDecoration(
                      hintText: '192.168.1.20',
                      errorText: _addressError,
                      isDense: true,
                    ),
                    onSubmitted: (_) => _tryAddress(),
                  ),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  key: const Key('diag-try'),
                  onPressed: _checking ? null : _tryAddress,
                  child: const Text('Try'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _CauseCard extends StatelessWidget {
  const _CauseCard({
    required this.cause,
    required this.desktop,
    required this.diagnosis,
  });

  final Cause cause;
  final String desktop;
  final Diagnosis diagnosis;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final last = diagnosis.lastAddress;
    final port = diagnosis.port;
    final (icon, title, body) = switch (cause) {
      Cause.connected => (
        Icons.check_circle_outline_rounded,
        'Connected to $desktop',
        'It works now. If it keeps dropping, check what’s below.',
      ),
      Cause.noNetwork => (
        Icons.wifi_off_rounded,
        'Connect to Wi-Fi',
        'This phone isn’t on Wi-Fi. Tawam works over your local network: '
            'connect to the same Wi-Fi as $desktop.',
      ),
      Cause.vpn => (
        Icons.vpn_lock_rounded,
        'A VPN is on',
        'A VPN can send local traffic away from your network, so the phone '
            'can’t reach $desktop. Turn it off, or allow local network access '
            'in the VPN’s settings.',
      ),
      Cause.updateDesktop => (
        Icons.system_update_rounded,
        'Update Tawam on $desktop',
        '$desktop runs an older Tawam that this phone can’t talk to. Update '
            'it there.',
      ),
      Cause.updatePhone => (
        Icons.system_update_rounded,
        'Update Tawam on this phone',
        '$desktop runs a newer Tawam that this app can’t talk to. Update the '
            'app.',
      ),
      Cause.firewall => (
        Icons.shield_rounded,
        '$desktop’s firewall blocks Tawam',
        '$desktop is on this network but doesn’t answer on UDP port $port. '
            'Allow it in the firewall there, with one of these:',
      ),
      Cause.differentNetwork => (
        Icons.lan_rounded,
        'Not on the same network',
        '$desktop was last at ${last ?? 'another address'}, which isn’t on '
            'this phone’s network. Connect both to the same Wi-Fi, and not '
            'its guest network.',
      ),
      Cause.desktopNotRunning => (
        Icons.desktop_access_disabled_rounded,
        '$desktop isn’t answering',
        'Other desktops show up on this network, so it isn’t the network. '
            'Check that $desktop is on and awake, and that Tawam runs there.',
      ),
      Cause.notFound => (
        Icons.search_off_rounded,
        'Can’t see $desktop',
        'Check that $desktop is on, awake and on the same Wi-Fi, with Tawam '
            'running. If it is, the network may keep devices apart (guest and '
            'public Wi-Fi often do), or its firewall may hide it: allow UDP '
            '${diagnosis.port} and mDNS (UDP 5353) there. Or try typing its '
            'address.',
      ),
      Cause.addressChanged => (
        Icons.swap_horiz_rounded,
        '$desktop’s address changed',
        'Another device now has its last address${last == null ? '' : ' ($last)'}. '
            'Tawam finds the new one when $desktop announces it; or type it.',
      ),
      Cause.unknown => (
        Icons.help_outline_rounded,
        'No clear cause',
        'Tawam couldn’t tell what’s wrong. Share the connection log in a bug '
            'report.${diagnosis.detail == null ? '' : ' (${diagnosis.detail})'}',
      ),
    };
    return Card(
      key: Key('cause-${cause.name}'),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Icon(
              icon,
              color: cause == Cause.connected
                  ? theme.colorScheme.primary
                  : theme.colorScheme.onSurfaceVariant,
            ),
            const SizedBox(width: 16),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title, style: theme.textTheme.titleSmall),
                  const SizedBox(height: 4),
                  Text(body, style: theme.textTheme.bodyMedium),
                  if (cause == Cause.firewall) ...[
                    CommandLine(
                      label: 'Ubuntu, Mint, Debian (ufw)',
                      command: 'sudo ufw allow $port/udp',
                    ),
                    CommandLine(
                      label: 'Fedora, openSUSE (firewalld)',
                      command:
                          'sudo firewall-cmd --permanent --add-port=$port/udp '
                          '&& sudo firewall-cmd --reload',
                    ),
                    const SizedBox(height: 8),
                    Text('Windows', style: theme.textTheme.labelMedium),
                    Text(
                      'If Windows asked and Cancel was chosen: in Windows '
                      'Defender Firewall’s Advanced settings, delete the '
                      'inbound rules named tawamd, quit Tawam from its tray '
                      'icon and open it again, then choose Allow access.',
                      key: const Key('diag-windows-firewall'),
                      style: theme.textTheme.bodyMedium,
                    ),
                  ],
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
