// The connection panel: how the two devices are connected, and what that
// means for Nudge right now: file speed, screen sharing and how steady the
// link is (each tile coloured by how good it is), plus
// the one thing that would help most. Information only; Nudge still picks
// every path itself.

import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart' show Tooltip;

import '../controller.dart';
import '../format.dart';
import '../network.dart';
import '../platform.dart';
import '../src/rust/api/nudge.dart';
import 'home.dart' show deviceIcon;
import 'style.dart';

Future<void> showConnection(BuildContext context, NudgeController controller) =>
    showGlassSheet<void>(context, (_) => _ConnectionSheet(controller: controller));

enum Health {
  good(Palette.good),
  fair(Palette.warn),
  poor(Palette.bad);

  const Health(this.color);
  final Color color;
}

/// What the numbers mean for Nudge. Pure, so it's easy to check.
class ConnectionEstimate {
  ConnectionEstimate(this.link, this.local, {this.directLinkAllowed = true});

  final LinkReport link;
  final LocalNetwork local;
  final bool directLinkAllowed;

  double get rttMs => _sorted.isEmpty ? 0 : _sorted[_sorted.length ~/ 2];

  /// How much the round trip wanders: 90th percentile minus 10th, so one
  /// stray sample (a Wi-Fi retry, a busy moment on either device) doesn't
  /// swing the reading from check to check.
  double get jitterMs {
    final n = _sorted.length;
    if (n == 0) return 0;
    return _sorted[math.min(n * 9 ~/ 10, n - 1)] - _sorted[n ~/ 10];
  }

  late final List<double> _sorted = List.of(link.roundTripsMs)..sort();

  /// Bytes per second a file should move at on today's path.
  double get speed {
    if (link.speedMeasured) return link.expectedSpeed;
    // Not measured yet: through the router every byte crosses the air
    // twice, and protocol overhead takes its share; about a third of the
    // radio's link rate is what transfers really see.
    final mbps = local.linkMbps;
    if (link.path == 'wifi' && mbps != null) return mbps * 1e6 / 8 * 0.35;
    return link.expectedSpeed;
  }

  bool get speedIsEstimate => !link.speedMeasured;

  /// The direct link's measured speed, when big files would switch to it.
  double? get directSpeed {
    if (!directLinkAllowed || link.path != 'wifi') return null;
    for (final p in link.measured) {
      if (p.path == 'hotspot' && p.speed > speed * 1.2) return p.speed;
    }
    return null;
  }

  /// How long [bytes] should take, with the switch to the direct link
  /// for big files where it pays (≥20% faster and ≥10 s saved).
  Duration eta(int bytes) {
    const start = 0.3; // connection and question, paired devices
    var seconds = start + bytes / speed;
    final direct = directSpeed;
    if (direct != null) {
      const checkAt = 3.0, setup = 1.0;
      final left = bytes - speed * checkAt;
      if (left > 0) {
        final switched = start + checkAt + setup + left / direct;
        if (seconds - switched >= 10) seconds = switched;
      }
    }
    return Duration(milliseconds: (seconds * 1000).round());
  }

  /// Phone screen to PC screen, ms. The pipeline (capture, hardware
  /// encode, decode, draw) measured ~16 ms on a cable (docs/BENCHMARKS.md);
  /// the network adds half a round trip, the display about half a refresh.
  double get screenMs => 16 + rttMs / 2 + 8;

  /// A tap on the PC until the phone's picture changes: the input's trip,
  /// the phone drawing the change (1-2 frames), then the picture's trip.
  double get tapMs => rttMs / 2 + 12 + screenMs;

  /// Bitrate the picture can have, Mbit/s: Nudge aims for 30 and lowers it
  /// when the network can't keep up.
  double get mirrorMbps => math.min(30, speed * 8 / 1e6 * 0.6);

  String get mirrorFeel => switch (sharingHealth) {
    Health.good => 'Smooth',
    Health.fair => 'Good',
    Health.poor => 'Laggy',
  };

  /// Each tile's colour, from the number the tile shows and nothing else,
  /// so the same reading always gets the same colour (steadiness has its
  /// own tile).
  Health get filesHealth =>
      speed >= 15e6 ? Health.good : (speed >= 5e6 ? Health.fair : Health.poor);

  Health get sharingHealth {
    final shown = screenMs.round();
    if (shown <= 35) return Health.good;
    if (shown <= 60) return Health.fair;
    return Health.poor;
  }

  /// How even the round trips are (and the signal, on Wi-Fi): spikes are
  /// what make screen sharing stutter and transfers slow down mid-way.
  Health get stabilityHealth {
    final bars = local.wifi ? (local.bars ?? 4) : 4;
    if (jitterMs >= 40 || bars <= 1) return Health.poor;
    if (jitterMs >= 15 || bars == 2) return Health.fair;
    return Health.good;
  }

  String get stability => switch (stabilityHealth) {
    Health.good => 'Steady',
    Health.fair => 'Uneven',
    Health.poor => 'Unsteady',
  };

  /// What would help most, best first. The panel shows only the first.
  List<String> tips({required bool hasCable, required bool phone}) => [
    if ((local.bars ?? 4) <= 1) 'Weak Wi-Fi signal. Moving closer to the router helps most.',
    if (local.slowBand) 'On 2.4 GHz. A 5 GHz network is often 2-4× faster.',
    if (jitterMs >= 40) 'Your Wi-Fi is busy, so screen sharing may stutter.',
    if (link.path == 'wifi' && !hasCable)
      'For the best speed and lowest delay, connect a cable (with USB tethering on).',
  ];
}

class _ConnectionSheet extends StatefulWidget {
  const _ConnectionSheet({required this.controller});

  final NudgeController controller;

  @override
  State<_ConnectionSheet> createState() => _ConnectionSheetState();
}

class _ConnectionSheetState extends State<_ConnectionSheet> {
  NudgeController get controller => widget.controller;

  DeviceInfo? _device;
  LocalNetwork? _local;
  LinkReport? _link;
  String? _error;
  bool _checking = false;

  @override
  void initState() {
    super.initState();
    final paired = controller.pairedDevices;
    _device = controller.sendTarget ?? (paired.isEmpty ? null : paired.first);
    unawaited(_check());
  }

  Future<void> _check() async {
    setState(() {
      _checking = true;
      _error = null;
    });
    final device = _device;
    final local = localNetwork();
    LinkReport? link;
    String? error;
    if (device != null) {
      try {
        link = await controller.app.checkLink(deviceId: device.id);
      } on Object {
        error = "Can't reach ${device.name}. Is it on, and on the same network or cable?";
      }
    }
    final net = await local;
    if (!mounted || device?.id != _device?.id) return;
    setState(() {
      _local = net;
      _link = link;
      _error = error;
      _checking = false;
    });
  }

  void _pick(DeviceInfo d) {
    if (d.id == _device?.id) return;
    setState(() {
      _device = d;
      _link = null;
    });
    unawaited(_check());
  }

  @override
  Widget build(BuildContext context) {
    final paired = controller.pairedDevices;
    final device = _device;
    final local = _local;
    final link = _link;
    final e = link == null || local == null
        ? null
        : ConnectionEstimate(link, local, directLinkAllowed: controller.directLink);
    final tip = e?.tips(hasCable: device?.cable == 'connected', phone: isPhone).firstOrNull;

    final Widget body;
    if (device == null) {
      body = const _Message('Pair a device to see how fast it will be.');
    } else if (_error != null) {
      body = _Message(_error!);
    } else if (e == null) {
      body = const _Message('Measuring…');
    } else {
      body = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _Path(device: device, estimate: e),
          const SizedBox(height: 14),
          _Stats(estimate: e),
          if (tip != null) ...[
            const SizedBox(height: 14),
            Text(tip, textAlign: TextAlign.center, style: Fonts.small),
          ],
        ],
      );
    }

    return Padding(
      padding: const EdgeInsets.fromLTRB(18, 16, 18, 16),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            'Connection',
            textAlign: TextAlign.center,
            style: Fonts.title.copyWith(fontSize: 19),
          ),
          const SizedBox(height: 14),
          if (paired.length > 1) ...[
            SizedBox(
              height: 36,
              child: ListView(
                scrollDirection: Axis.horizontal,
                children: [
                  for (final d in paired)
                    Padding(
                      padding: const EdgeInsets.only(right: 8),
                      child: _Chip(
                        icon: deviceIcon(d),
                        label: d.name,
                        selected: d.id == device?.id,
                        onTap: () => _pick(d),
                      ),
                    ),
                ],
              ),
            ),
            const SizedBox(height: 14),
          ],
          AnimatedSize(
            duration: const Duration(milliseconds: 300),
            curve: Motion.settle,
            alignment: Alignment.topCenter,
            child: body,
          ),
          const SizedBox(height: 16),
          Row(
            children: [
              Tooltip(
                message: 'Measure again',
                child: Pressable(
                  onTap: _checking ? null : () => unawaited(_check()),
                  child: Container(
                    width: 50,
                    height: 50,
                    decoration: BoxDecoration(
                      color: Palette.glass,
                      shape: BoxShape.circle,
                      border: Border.all(color: Palette.glassBorder),
                    ),
                    child: Icon(
                      CupertinoIcons.refresh,
                      size: 20,
                      color: _checking ? Palette.faint : Palette.text,
                    ),
                  ),
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: SheetButton(
                  label: 'Done',
                  filled: true,
                  onTap: () => Navigator.of(context).pop(),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

/// "Wi-Fi to Galaxy S24", with the signal under it.
class _Path extends StatelessWidget {
  const _Path({required this.device, required this.estimate});

  final DeviceInfo device;
  final ConnectionEstimate estimate;

  @override
  Widget build(BuildContext context) {
    final (icon, path) = switch (estimate.link.path) {
      'usb' => (CupertinoIcons.bolt_horizontal, 'Cable'),
      'wired' => (CupertinoIcons.bolt_horizontal, 'Ethernet'),
      'hotspot' => (CupertinoIcons.wifi, 'Direct Wi-Fi'),
      'wifi' => (CupertinoIcons.wifi, 'Wi-Fi'),
      _ => (CupertinoIcons.globe, 'Network'),
    };
    final local = estimate.local;
    final onWifi = estimate.link.path == 'wifi' && local.wifi;
    final signal = [
      if (local.signalText case final s?) '$s signal',
      local.bandName,
    ].nonNulls.join(' · ');
    return Column(
      children: [
        Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            Icon(icon, size: 18, color: Palette.text),
            const SizedBox(width: 8),
            Flexible(
              child: Text(
                '$path to ${device.name}',
                overflow: TextOverflow.ellipsis,
                style: Fonts.label.copyWith(fontSize: 15),
              ),
            ),
          ],
        ),
        if (onWifi && signal.isNotEmpty) ...[
          const SizedBox(height: 3),
          Text(signal, style: Fonts.small),
        ],
      ],
    );
  }
}

/// The three numbers that matter, each coloured by how good it is: file
/// speed, screen sharing (delay and feel), and how steady the link is.
class _Stats extends StatelessWidget {
  const _Stats({required this.estimate});

  final ConnectionEstimate estimate;

  @override
  Widget build(BuildContext context) {
    final e = estimate;
    const gb = 1000 * 1000 * 1000;
    final rtt = e.rttMs < 1 ? '<1' : '${e.rttMs.round()}';
    return Row(
      children: [
        Expanded(
          child: _Stat(
            label: 'Files',
            value: '${e.speedIsEstimate ? '~' : ''}${formatSpeed(e.speed)}',
            detail: '1 GB in ${formatDuration(e.eta(gb))}',
            health: e.filesHealth,
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: _Stat(
            label: 'Screen sharing',
            value: '~${e.screenMs.round()} ms',
            detail: '${e.mirrorFeel}${e.mirrorMbps >= 25 ? '' : ', lower quality'}',
            health: e.sharingHealth,
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: _Stat(
            label: 'Stability',
            value: e.stability,
            detail: 'Ping $rtt ms ±${(e.jitterMs / 2).round()}',
            health: e.stabilityHealth,
          ),
        ),
      ],
    );
  }
}

class _Stat extends StatelessWidget {
  const _Stat({
    required this.label,
    required this.value,
    required this.detail,
    required this.health,
  });

  final String label;
  final String value;
  final String detail;
  final Health health;

  @override
  Widget build(BuildContext context) {
    final color = health.color;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 14),
      decoration: BoxDecoration(
        color: Color.alphaBlend(color.withValues(alpha: 0.12), Palette.glass),
        borderRadius: BorderRadius.circular(18),
        border: Border.all(color: color.withValues(alpha: 0.45)),
      ),
      child: Column(
        children: [
          Text(label, maxLines: 1, style: Fonts.small.copyWith(fontSize: 12)),
          const SizedBox(height: 6),
          FittedBox(
            fit: BoxFit.scaleDown,
            child: Text(
              value,
              maxLines: 1,
              style: TextStyle(color: color, fontSize: 19, fontWeight: FontWeight.w600),
            ),
          ),
          const SizedBox(height: 4),
          FittedBox(
            fit: BoxFit.scaleDown,
            child: Text(detail, maxLines: 1, style: Fonts.small.copyWith(fontSize: 12)),
          ),
        ],
      ),
    );
  }
}

class _Message extends StatelessWidget {
  const _Message(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 28),
    child: Text(text, textAlign: TextAlign.center, style: Fonts.body),
  );
}

class _Chip extends StatelessWidget {
  const _Chip({
    required this.icon,
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final IconData icon;
  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Pressable(
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12),
        decoration: BoxDecoration(
          color: selected ? Palette.text : Palette.glass,
          borderRadius: BorderRadius.circular(18),
          border: selected ? null : Border.all(color: Palette.glassBorder),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(icon, size: 16, color: selected ? Palette.bottom : Palette.text),
            const SizedBox(width: 6),
            Text(
              label,
              style: TextStyle(color: selected ? Palette.bottom : Palette.text, fontSize: 14),
            ),
          ],
        ),
      ),
    );
  }
}
