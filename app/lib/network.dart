// This device's own network connection, for the connection panel: what the
// operating system says about its Wi-Fi (signal, band, link rates). The core
// measures the path to the other device; this is the half only the OS knows.

import 'dart:io';

import 'package:flutter/services.dart';

const _channel = MethodChannel('nudge/platform');

class LocalNetwork {
  const LocalNetwork({
    required this.wifi,
    this.name,
    this.rssi,
    this.signalPercent,
    this.rxMbps,
    this.txMbps,
    this.mhz,
    this.band,
    this.channel,
    this.standard,
  });

  static const unknown = LocalNetwork(wifi: false);

  /// Connected to a Wi-Fi network right now.
  final bool wifi;

  /// The network's name (often hidden: it needs location access).
  final String? name;

  /// Signal strength in dBm (-30 excellent … -80 poor), if known.
  final int? rssi;

  /// Signal as a percentage (Windows says this rather than dBm).
  final int? signalPercent;

  /// The radio link's current rates. Real transfers reach well under these.
  final int? rxMbps;
  final int? txMbps;

  final int? mhz;

  /// "2.4 GHz", "5 GHz", "6 GHz".
  final String? band;
  final int? channel;

  /// "Wi-Fi 6", or the radio type ("802.11ax").
  final String? standard;

  /// The slower of the two link rates, the one that limits a transfer.
  int? get linkMbps => switch ((rxMbps, txMbps)) {
    (final a?, final b?) => a < b ? a : b,
    (final a?, null) => a,
    (null, final b?) => b,
    _ => null,
  };

  String? get bandName {
    if (band != null) return band;
    final f = mhz;
    if (f == null) return null;
    if (f < 3000) return '2.4 GHz';
    if (f < 5925) return '5 GHz';
    return '6 GHz';
  }

  bool get slowBand => bandName == '2.4 GHz';

  /// 0 (none) to 4 (excellent).
  int? get bars {
    final r = rssi;
    if (r != null) {
      if (r >= -55) return 4;
      if (r >= -65) return 3;
      if (r >= -72) return 2;
      if (r >= -80) return 1;
      return 0;
    }
    final p = signalPercent;
    if (p == null) return null;
    return (p / 25).floor().clamp(0, 4);
  }

  String? get signalText => switch (bars) {
    4 => 'Excellent',
    3 => 'Good',
    2 => 'Fair',
    1 => 'Weak',
    0 => 'Very weak',
    _ => null,
  };
}

/// Read it now. Never throws: [LocalNetwork.unknown] if the OS won't say.
Future<LocalNetwork> localNetwork() async {
  try {
    if (Platform.isAndroid) return await _android();
    if (Platform.isWindows) return await _windows();
  } on Object {
    // Fall through.
  }
  return LocalNetwork.unknown;
}

Future<LocalNetwork> _android() async {
  final m = await _channel.invokeMapMethod<String, Object?>('wifiInfo');
  if (m == null || m['wifi'] != true) return LocalNetwork.unknown;
  return LocalNetwork(
    wifi: true,
    name: m['name'] as String?,
    rssi: m['rssi'] as int?,
    rxMbps: m['rxMbps'] as int?,
    txMbps: m['txMbps'] as int?,
    mhz: m['mhz'] as int?,
    standard: m['standard'] as String?,
  );
}

/// `netsh wlan show interfaces`: English labels only; other languages
/// give fewer details, never wrong ones.
Future<LocalNetwork> _windows() async {
  final result = await Process.run('netsh', ['wlan', 'show', 'interfaces']);
  final fields = <String, String>{};
  for (final line in '${result.stdout}'.split('\n')) {
    final m = RegExp(r'^\s*([^:]+?)\s*:\s*(.+?)\s*$').firstMatch(line);
    if (m == null) continue;
    // The first interface that's connected wins; stop at the next one.
    final key = m.group(1)!.toLowerCase();
    if (key == 'name' && fields['state'] == 'connected') break;
    if (key == 'name') fields.clear();
    fields[key] = m.group(2)!;
  }
  if (fields['state'] != 'connected') return LocalNetwork.unknown;
  int? number(String? s) =>
      s == null ? null : int.tryParse(RegExp(r'-?\d+').firstMatch(s)?.group(0) ?? '');
  final radio = fields['radio type'];
  return LocalNetwork(
    wifi: true,
    name: fields['ssid'],
    rssi: number(fields['rssi']),
    signalPercent: number(fields['signal']),
    rxMbps: number(fields['receive rate (mbps)']),
    txMbps: number(fields['transmit rate (mbps)']),
    band: fields['band'],
    channel: number(fields['channel']),
    standard: switch (radio) {
      '802.11be' => 'Wi-Fi 7',
      '802.11ax' => 'Wi-Fi 6',
      '802.11ac' => 'Wi-Fi 5',
      '802.11n' => 'Wi-Fi 4',
      _ => radio,
    },
  );
}
