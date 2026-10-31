import 'dart:async';

import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import '../controller.dart';
import '../platform.dart';
import '../src/rust/api/nudge.dart';
import 'style.dart';

/// How long a code lasts; matches the core's `CODE_LIFETIME`.
const _codeLifetime = Duration(minutes: 5);

enum _Mode { show, enter, scan }

/// Pairs this device with another. Pops with the new [DeviceInfo] on success.
///
/// Opens showing this device's code: six digits to type in on the other
/// device (this side's user then confirms), and a QR code for a phone to
/// scan. Or this side types in, or scans, the other's.
class PairScreen extends StatefulWidget {
  const PairScreen({super.key, required this.controller, required this.pairNearby});

  final NudgeController controller;

  /// Pairs with an unpaired device nearby (its user confirms); the paired
  /// device, or null.
  final Future<DeviceInfo?> Function(BuildContext context, DeviceInfo device) pairNearby;

  @override
  State<PairScreen> createState() => _PairScreenState();
}

class _PairScreenState extends State<PairScreen> {
  _Mode _mode = _Mode.show;
  late final StreamSubscription<AppEvent> _events;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _events = widget.controller.pairingEvents.listen((event) {
      if (event case AppEvent_Paired(:final device)) _done(device);
    });
  }

  @override
  void dispose() {
    _events.cancel();
    widget.controller.app.cancelPairing();
    super.dispose();
  }

  bool _finished = false;

  /// Called by both the `Paired` event and a successful scan, so once only.
  void _done(DeviceInfo device) {
    if (_finished || !mounted) return;
    _finished = true;
    Navigator.of(context).pop(device);
  }

  /// Pair using a code read by the camera or typed in.
  Future<void> _useCode(String code) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final device = await widget.controller.app.pair(code: code.trim());
      _done(device);
    } catch (e) {
      if (mounted) {
        setState(() {
          _busy = false;
          _error = _friendly(e.toString());
        });
      }
    }
  }

  String _friendly(String error) {
    if (error.contains('not a valid pairing code')) {
      return "That isn't a Nudge pairing code.";
    }
    if (error.contains('no device nearby is showing that code')) {
      return 'No device nearby is showing that code. Check both are on the same Wi-Fi.';
    }
    if (error.contains("code isn't right")) {
      return "That code isn't right. Check the 6 digits on the other device.";
    }
    if (error.contains('declined to pair')) {
      return 'The other device said no.';
    }
    if (error.contains("didn't accept") || error.contains('rejected')) {
      return 'That code has expired or was already used. Show a new one on the other device.';
    }
    if (error.contains("couldn't reach")) {
      return "Couldn't reach the other device. Check both are on the same Wi-Fi.";
    }
    return error;
  }

  @override
  Widget build(BuildContext context) {
    final modes = <_Mode>[_Mode.show, _Mode.enter, if (isPhone) _Mode.scan];
    return NudgePage(
      title: 'Pair',
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 440),
          child: ListView(
            physics: const BouncingScrollPhysics(),
            padding: const EdgeInsets.fromLTRB(24, 20, 24, 32),
            children: [
              CupertinoTheme(
                data: const CupertinoThemeData(brightness: Brightness.dark),
                child: CupertinoSlidingSegmentedControl<_Mode>(
                  groupValue: _mode,
                  backgroundColor: Palette.glass,
                  thumbColor: const Color(0x33FFFFFF),
                  onValueChanged: (m) {
                    if (m == null) return;
                    tapFeedback();
                    setState(() {
                      _mode = m;
                      _error = null;
                    });
                  },
                  children: {
                    for (final m in modes)
                      m: Padding(
                        padding: const EdgeInsets.symmetric(vertical: 8),
                        child: Text(switch (m) {
                          _Mode.show => 'My code',
                          _Mode.enter => 'Enter code',
                          _Mode.scan => 'Scan',
                        }, style: const TextStyle(color: Palette.text, fontSize: 14)),
                      ),
                  },
                ),
              ),
              const SizedBox(height: 16),
              // Paired devices send files without asking, and can see and
              // control this phone's screen without asking.
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
                decoration: BoxDecoration(
                  color: Palette.glass,
                  borderRadius: BorderRadius.circular(14),
                ),
                child: const Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Icon(CupertinoIcons.exclamationmark_shield, color: Palette.text, size: 20),
                    SizedBox(width: 10),
                    Expanded(
                      child: Text(
                        'Only pair your own devices, or ones you fully trust. A paired device can send '
                        'you files and see and control your phone\'s screen without asking first.',
                        style: TextStyle(color: Palette.text, fontSize: 13, height: 1.35),
                      ),
                    ),
                  ],
                ),
              ),
              const SizedBox(height: 24),
              AnimatedSwitcher(
                duration: const Duration(milliseconds: 220),
                switchInCurve: Curves.easeOut,
                switchOutCurve: Curves.easeIn,
                layoutBuilder: (current, previous) =>
                    Stack(alignment: Alignment.topCenter, children: [...previous, ?current]),
                child: KeyedSubtree(
                  key: ValueKey(_mode),
                  child: switch (_mode) {
                    _Mode.show => _ShowCode(controller: widget.controller),
                    _Mode.enter => _EnterCode(busy: _busy, onCode: _useCode),
                    _Mode.scan => _ScanCode(busy: _busy, onCode: _useCode),
                  },
                ),
              ),
              ListenableBuilder(
                listenable: widget.controller,
                builder: (context, _) => _others(context),
              ),
              AnimatedSize(
                duration: const Duration(milliseconds: 250),
                child: _error == null
                    ? const SizedBox(width: double.infinity)
                    : Padding(
                        padding: const EdgeInsets.only(top: 20),
                        child: Text(
                          _error!,
                          textAlign: TextAlign.center,
                          style: const TextStyle(color: Palette.bad, fontSize: 14),
                        ),
                      ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

extension on _PairScreenState {
  /// Devices nearby that aren't paired (tap to pair without a code), and
  /// paired ones disconnected for now (tap to reconnect).
  Widget _others(BuildContext context) {
    final c = widget.controller;
    final nearby = c.nearbyDevices;
    final disconnected = c.disconnectedDevices;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (nearby.isNotEmpty) ...[
          const SizedBox(height: 32),
          const Text('Nearby', style: Fonts.small),
          const SizedBox(height: 8),
          for (final d in nearby)
            _DeviceRow(
              device: d,
              action: 'Pair',
              onTap: () async {
                final paired = await widget.pairNearby(context, d);
                if (paired != null) _done(paired);
              },
            ),
        ],
        if (disconnected.isNotEmpty) ...[
          const SizedBox(height: 32),
          const Text('Disconnected', style: Fonts.small),
          const SizedBox(height: 8),
          for (final d in disconnected)
            _DeviceRow(
              device: d,
              action: 'Reconnect',
              onTap: () {
                c.reconnect(d);
                showToast(context, '${d.name} reconnected', icon: CupertinoIcons.link);
              },
            ),
        ],
      ],
    );
  }
}

/// A device in the pairing screen's lists.
class _DeviceRow extends StatelessWidget {
  const _DeviceRow({required this.device, required this.action, required this.onTap});

  final DeviceInfo device;
  final String action;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Pressable(
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
          decoration: BoxDecoration(
            color: Palette.glass,
            borderRadius: BorderRadius.circular(16),
            border: Border.all(color: Palette.glassBorder),
          ),
          child: Row(
            children: [
              Icon(
                device.platform == 'android' || device.platform == 'ios'
                    ? CupertinoIcons.device_phone_portrait
                    : CupertinoIcons.desktopcomputer,
                color: Palette.text,
                size: 20,
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Text(device.name, style: const TextStyle(color: Palette.text, fontSize: 16)),
              ),
              Text(action, style: const TextStyle(color: Palette.accent, fontSize: 15)),
            ],
          ),
        ),
      ),
    );
  }
}

/// This device's code: six digits to type in on the other device, and a QR
/// for a phone to scan, with a countdown. Makes a new code when the old one
/// expires, is used up (wrong tries, or its user said no), or was used.
class _ShowCode extends StatefulWidget {
  const _ShowCode({required this.controller});

  final NudgeController controller;

  @override
  State<_ShowCode> createState() => _ShowCodeState();
}

class _ShowCodeState extends State<_ShowCode> {
  late ShownCode _code;
  late DateTime _expires;
  Timer? _tick;
  late final StreamSubscription<AppEvent> _closed;

  /// Seconds left, for the countdown alone; the QR doesn't rebuild with it.
  final _left = ValueNotifier<int>(_codeLifetime.inSeconds);

  @override
  void initState() {
    super.initState();
    _newCode();
    _tick = Timer.periodic(const Duration(seconds: 1), (_) {
      if (DateTime.now().isAfter(_expires)) setState(_newCode);
      _left.value = _expires.difference(DateTime.now()).inSeconds;
    });
    _closed = widget.controller.pairingEvents.listen((event) {
      if (event is AppEvent_PairingClosed && mounted) setState(_newCode);
    });
  }

  void _newCode() {
    _code = widget.controller.app.startPairing();
    _expires = DateTime.now().add(_codeLifetime);
    _left.value = _codeLifetime.inSeconds;
  }

  @override
  void dispose() {
    _tick?.cancel();
    _closed.cancel();
    _left.dispose();
    // Not showing the code any more, so stop accepting it.
    widget.controller.app.cancelPairing();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final digits = '${_code.digits.substring(0, 3)} ${_code.digits.substring(3)}';
    return Column(
      children: [
        const Text('Enter this code on your other device', style: Fonts.body, textAlign: TextAlign.center),
        const SizedBox(height: 14),
        Container(
          padding: const EdgeInsets.symmetric(horizontal: 28, vertical: 14),
          decoration: BoxDecoration(
            color: Palette.glass,
            borderRadius: BorderRadius.circular(20),
            border: Border.all(color: Palette.glassBorder),
          ),
          child: SelectableText(
            digits,
            style: const TextStyle(
              color: Palette.text,
              fontSize: 44,
              fontWeight: FontWeight.w700,
              letterSpacing: 6,
              fontFeatures: [FontFeature.tabularFigures()],
            ),
          ),
        ),
        const SizedBox(height: 10),
        ValueListenableBuilder<int>(
          valueListenable: _left,
          builder: (context, left, _) => Text(
            "Works once · you'll be asked to confirm · ${left ~/ 60}:${(left % 60).toString().padLeft(2, '0')}",
            style: Fonts.small,
            textAlign: TextAlign.center,
          ),
        ),
        const SizedBox(height: 32),
        const Text('Or scan it with a phone', style: Fonts.small),
        const SizedBox(height: 14),
        SizedBox(width: 220, child: QrCard(child: CodeQr(data: _code.qr))),
      ],
    );
  }
}

class _ScanCode extends StatefulWidget {
  const _ScanCode({required this.busy, required this.onCode});

  final bool busy;
  final ValueChanged<String> onCode;

  @override
  State<_ScanCode> createState() => _ScanCodeState();
}

class _ScanCodeState extends State<_ScanCode> {
  final _scanner = MobileScannerController(
    formats: const [BarcodeFormat.qrCode],
    detectionSpeed: DetectionSpeed.noDuplicates,
    autoStart: false,
  );
  bool _live = false;

  @override
  void initState() {
    super.initState();
    Future<void>.delayed(const Duration(milliseconds: 280), () async {
      if (!mounted) return;
      setState(() => _live = true);
      await _scanner.start();
    });
  }

  @override
  void dispose() {
    _scanner.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      children: [
        ClipRRect(
          borderRadius: BorderRadius.circular(32),
          child: AspectRatio(
            aspectRatio: 1,
            child: Stack(
              fit: StackFit.expand,
              children: [
                if (!_live)
                  const ColoredBox(color: Color(0xFF05060A))
                else
                  MobileScanner(
                    controller: _scanner,
                    onDetect: (capture) {
                      for (final code in capture.barcodes) {
                        final text = code.rawValue;
                        if (text != null && text.startsWith('nudge:pair?')) {
                          widget.onCode(text);
                          return;
                        }
                      }
                    },
                    errorBuilder: (context, error) => ColoredBox(
                      color: Palette.glass,
                      child: Center(
                        child: Padding(
                          padding: const EdgeInsets.all(24),
                          child: Text(
                            error.errorCode == MobileScannerErrorCode.permissionDenied
                                ? 'Allow the camera in Settings to scan, or show your code instead.'
                                : "The camera isn't available.",
                            textAlign: TextAlign.center,
                            style: Fonts.body,
                          ),
                        ),
                      ),
                    ),
                  ),
                // A soft frame to aim with.
                IgnorePointer(
                  child: Center(
                    child: FractionallySizedBox(
                      widthFactor: 0.62,
                      heightFactor: 0.62,
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          borderRadius: BorderRadius.circular(28),
                          border: Border.all(color: Colors.white.withValues(alpha: 0.7), width: 3),
                        ),
                      ),
                    ),
                  ),
                ),
                IgnorePointer(
                  ignoring: !widget.busy,
                  child: AnimatedOpacity(
                    opacity: widget.busy ? 1 : 0,
                    duration: const Duration(milliseconds: 250),
                    child: const ColoredBox(
                      color: Color(0x99000000),
                      child: Center(
                        child: CupertinoActivityIndicator(color: Palette.text, radius: 14),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 28),
        Text(
          widget.busy ? 'Pairing…' : 'Point at the code on your other device',
          textAlign: TextAlign.center,
          style: Fonts.title.copyWith(fontSize: 18),
        ),
      ],
    );
  }
}

/// The six digits shown on the other device. Pairs as soon as all six are
/// in; the other device's user confirms.
class _EnterCode extends StatefulWidget {
  const _EnterCode({required this.busy, required this.onCode});

  final bool busy;
  final ValueChanged<String> onCode;

  @override
  State<_EnterCode> createState() => _EnterCodeState();
}

class _EnterCodeState extends State<_EnterCode> {
  final _text = TextEditingController();
  final _focus = FocusNode();

  @override
  void initState() {
    super.initState();
    // After the switch animation, so the keyboard doesn't jump in mid-way.
    Future<void>.delayed(const Duration(milliseconds: 250), () {
      if (mounted) _focus.requestFocus();
    });
  }

  @override
  void didUpdateWidget(_EnterCode old) {
    super.didUpdateWidget(old);
    // It didn't work: clear it for another go.
    if (old.busy && !widget.busy) {
      _text.clear();
      _focus.requestFocus();
    }
  }

  @override
  void dispose() {
    _text.dispose();
    _focus.dispose();
    super.dispose();
  }

  void _changed(String text) {
    final digits = text.replaceAll(RegExp(r'[^0-9]'), '');
    if (digits.length == 6 && !widget.busy) widget.onCode(digits);
  }

  @override
  Widget build(BuildContext context) {
    return Column(
      children: [
        const Text(
          'On the other device, open Pair. Type in the 6 digits it shows.',
          textAlign: TextAlign.center,
          style: Fonts.body,
        ),
        const SizedBox(height: 20),
        Glass(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 4),
          child: TextField(
            controller: _text,
            focusNode: _focus,
            enabled: !widget.busy,
            autofocus: false,
            keyboardType: TextInputType.number,
            textAlign: TextAlign.center,
            maxLength: 6,
            inputFormatters: [FilteringTextInputFormatter.digitsOnly],
            style: const TextStyle(
              color: Palette.text,
              fontSize: 40,
              fontWeight: FontWeight.w700,
              letterSpacing: 10,
              fontFeatures: [FontFeature.tabularFigures()],
            ),
            cursorColor: Palette.accent,
            decoration: const InputDecoration(
              border: InputBorder.none,
              counterText: '',
              hintText: '000000',
              hintStyle: TextStyle(color: Palette.faint),
            ),
            onChanged: _changed,
            onSubmitted: _changed,
          ),
        ),
        const SizedBox(height: 20),
        if (widget.busy)
          const Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              CupertinoActivityIndicator(color: Palette.text),
              SizedBox(width: 10),
              Text('Confirm on the other device', style: Fonts.body),
            ],
          )
        else
          const SizedBox(height: 20),
      ],
    );
  }
}
