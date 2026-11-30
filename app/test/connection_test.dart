import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:nudge/network.dart';
import 'package:nudge/src/rust/api/nudge.dart';
import 'package:nudge/ui/connection.dart';

LinkReport _link({
  String path = 'wifi',
  List<double> rtts = const [8, 9, 10, 12, 30],
  double speed = 12e6,
  bool measured = false,
  List<PathSpeed> others = const [],
}) => LinkReport(
  path: path,
  address: '192.168.1.20',
  roundTripsMs: Float64List.fromList(rtts),
  expectedSpeed: speed,
  speedMeasured: measured,
  measured: others,
);

void main() {
  test('round trip is the median, jitter the spread', () {
    final e = ConnectionEstimate(_link(), LocalNetwork.unknown);
    expect(e.rttMs, 10);
    expect(e.jitterMs, 22);
  });

  test('unmeasured Wi-Fi speed comes from the link rate', () {
    const local = LocalNetwork(wifi: true, rxMbps: 1200, txMbps: 960);
    final e = ConnectionEstimate(_link(), local);
    expect(e.speedIsEstimate, isTrue);
    expect(e.speed, closeTo(960e6 / 8 * 0.35, 1));
  });

  test('a measured speed wins over any guess', () {
    const local = LocalNetwork(wifi: true, rxMbps: 1200, txMbps: 1200);
    final e = ConnectionEstimate(_link(speed: 40e6, measured: true), local);
    expect(e.speed, 40e6);
    expect(e.eta(400 * 1000 * 1000).inSeconds, 10);
  });

  test('big files switch to a faster direct link, small ones stay', () {
    final link = _link(
      speed: 10e6,
      measured: true,
      others: const [PathSpeed(path: 'hotspot', speed: 50e6)],
    );
    final e = ConnectionEstimate(link, LocalNetwork.unknown);
    expect(e.directSpeed, 50e6);
    // 5 MB: no switch.
    expect(e.eta(5 * 1000 * 1000).inMilliseconds, 800);
    // 5 GB: 3 s on Wi-Fi, 1 s setup, the rest at 50 MB/s.
    final switched = e.eta(5 * 1000 * 1000 * 1000).inMilliseconds / 1000;
    expect(switched, closeTo(0.3 + 3 + 1 + (5e9 - 30e6) / 50e6, 0.01));
    // Not allowed: stays on Wi-Fi.
    final off = ConnectionEstimate(link, LocalNetwork.unknown, directLinkAllowed: false);
    expect(off.directSpeed, isNull);
  });

  test('screen sharing feel follows the delay it shows', () {
    final cable = ConnectionEstimate(_link(path: 'usb', rtts: [1, 1, 1, 2, 2]), LocalNetwork.unknown);
    expect(cable.mirrorFeel, 'Smooth');
    final busy = ConnectionEstimate(_link(rtts: [60, 80, 100, 150, 250]), LocalNetwork.unknown);
    expect(busy.mirrorFeel, 'Laggy');
  });

  test('tips point at 2.4 GHz and weak signal', () {
    const local = LocalNetwork(wifi: true, mhz: 2437, rssi: -78);
    final tips = ConnectionEstimate(_link(), local).tips(hasCable: false, phone: true);
    expect(tips.any((t) => t.contains('2.4 GHz')), isTrue);
    expect(tips.any((t) => t.contains('Weak')), isTrue);
  });

  test('the same delay always gets the same colour, whatever the spread', () {
    // ~30 ms shown on both: one steady, one with spikes.
    final steady = ConnectionEstimate(_link(rtts: [11, 12, 12, 12, 13]), LocalNetwork.unknown);
    final spiky = ConnectionEstimate(_link(rtts: [8, 12, 12, 40, 90]), LocalNetwork.unknown);
    expect(steady.screenMs.round(), spiky.screenMs.round());
    expect(steady.sharingHealth, Health.good);
    expect(spiky.sharingHealth, Health.good);
    expect(spiky.stabilityHealth, Health.poor);
    // The colour follows the rounded number on screen: 35 is still green.
    expect(ConnectionEstimate(_link(rtts: [21, 21, 21]), LocalNetwork.unknown).sharingHealth, Health.good);
  });

  test('one stray sample barely moves the spread', () {
    final rtts = [for (var i = 0; i < 15; i++) 10.0 + i % 3]..[7] = 180;
    final e = ConnectionEstimate(_link(rtts: rtts), LocalNetwork.unknown);
    expect(e.rttMs, lessThan(13));
    expect(e.jitterMs, lessThan(5));
  });

  test('each tile has its own rating: cable all good, busy Wi-Fi poor', () {
    final cable = ConnectionEstimate(
      _link(path: 'usb', rtts: [1, 1, 1, 2, 2], speed: 35e6, measured: true),
      LocalNetwork.unknown,
    );
    expect(cable.filesHealth, Health.good);
    expect(cable.sharingHealth, Health.good);
    expect(cable.stabilityHealth, Health.good);
    final busy = ConnectionEstimate(_link(rtts: [60, 80, 100, 150, 250]), LocalNetwork.unknown);
    expect(busy.sharingHealth, Health.poor);
    expect(busy.stabilityHealth, Health.poor);
    expect(busy.stability, 'Unsteady');
    final ok = ConnectionEstimate(
      _link(rtts: [20, 22, 24, 26, 30], speed: 10e6, measured: true),
      LocalNetwork.unknown,
    );
    expect(ok.filesHealth, Health.fair);
    expect(ok.stabilityHealth, Health.good);
  });
}
