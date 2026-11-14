import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import '../controller.dart';
import '../platform.dart';
import '../src/rust/api/nudge.dart';
import 'home.dart' show deviceIcon;
import 'style.dart';

/// How long a code lasts; matches the core's `CODE_LIFETIME`.
const _codeLifetime = Duration(minutes: 5);

enum _Mode { show, enter, scan }

/// Pairs this device with another. Pops with the new [DeviceInfo] on success.
///
/// Opens showing this device's code: six digits to type in on the other
/// device (this side's user then confirms), and a QR code for a phone to
/// scan. Or this side types in, or scans, the other's. Once paired, a short
/// "Paired" moment plays before the screen closes.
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

  /// Which way the last mode change went (1: to the right), so the content
  /// slides the same way as the segmented control's thumb.
  int _direction = 1;
  late final StreamSubscription<AppEvent> _events;
  bool _busy = false;
  String? _error;

  /// Counts failed codes, so the digits shake once per failure.
  int _failures = 0;

  /// Paired: shown for a moment, then the screen closes with it.
  DeviceInfo? _paired;
  Timer? _closing;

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
    _closing?.cancel();
    widget.controller.app.cancelPairing();
    super.dispose();
  }

  /// Called by both the `Paired` event and a successful code, so once only.
  void _done(DeviceInfo device) {
    if (_paired != null || !mounted) return;
    HapticFeedback.mediumImpact();
    setState(() => _paired = device);
    _closing = Timer(const Duration(milliseconds: 1500), _close);
  }

  bool _closed = false;

  void _close() {
    if (_closed || !mounted) return;
    _closed = true;
    _closing?.cancel();
    Navigator.of(context).pop(_paired);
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
        HapticFeedback.heavyImpact();
        setState(() {
          _busy = false;
          _failures++;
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

  void _setMode(_Mode m) {
    if (m == _mode) return;
    tapFeedback();
    setState(() {
      _direction = m.index > _mode.index ? 1 : -1;
      _mode = m;
      _error = null;
    });
  }

  @override
  Widget build(BuildContext context) {
    final paired = _paired;
    return PopScope(
      // Going back during the "Paired" moment still hands back the device.
      canPop: paired == null,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _close();
      },
      child: NudgePage(
        title: paired == null ? 'Pair' : null,
        child: AnimatedSwitcher(
          duration: const Duration(milliseconds: 450),
          switchInCurve: Motion.settle,
          switchOutCurve: Curves.easeIn,
          transitionBuilder: (child, a) => FadeTransition(
            opacity: a,
            child: ScaleTransition(scale: Tween(begin: 0.96, end: 1.0).animate(a), child: child),
          ),
          child: paired == null
              ? KeyedSubtree(key: const ValueKey('pair'), child: _pairing(context))
              : _PairedView(key: const ValueKey('paired'), device: paired),
        ),
      ),
    );
  }

  Widget _pairing(BuildContext context) {
    final modes = <_Mode>[_Mode.show, _Mode.enter, if (isPhone) _Mode.scan];
    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 440),
        child: ListView(
          physics: const BouncingScrollPhysics(),
          padding: const EdgeInsets.fromLTRB(24, 16, 24, 32),
          children: [
            CupertinoTheme(
              data: const CupertinoThemeData(brightness: Brightness.dark),
              child: CupertinoSlidingSegmentedControl<_Mode>(
                groupValue: _mode,
                backgroundColor: Palette.glass,
                thumbColor: const Color(0x33FFFFFF),
                onValueChanged: (m) {
                  if (m != null) _setMode(m);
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
            const SizedBox(height: 32),
            // The height follows the content, springing rather than jumping.
            AnimatedSize(
              duration: const Duration(milliseconds: 500),
              curve: Motion.settle,
              alignment: Alignment.topCenter,
              child: AnimatedSwitcher(
                duration: const Duration(milliseconds: 420),
                switchInCurve: Motion.settle,
                switchOutCurve: Curves.easeInCubic,
                layoutBuilder: (current, previous) =>
                    Stack(alignment: Alignment.topCenter, children: [...previous, ?current]),
                transitionBuilder: (child, a) {
                  // In from the side the thumb moved to; out to the other.
                  final incoming = child.key == ValueKey(_mode);
                  final from = (incoming ? _direction : -_direction) * 0.12;
                  return FadeTransition(
                    opacity: a,
                    child: SlideTransition(
                      position: Tween(begin: Offset(from, 0), end: Offset.zero).animate(a),
                      child: child,
                    ),
                  );
                },
                child: KeyedSubtree(
                  key: ValueKey(_mode),
                  child: switch (_mode) {
                    _Mode.show => _ShowCode(controller: widget.controller),
                    _Mode.enter => _EnterCode(busy: _busy, failures: _failures, onCode: _useCode),
                    _Mode.scan => _ScanCode(busy: _busy, onCode: _useCode),
                  },
                ),
              ),
            ),
            AnimatedSize(
              duration: const Duration(milliseconds: 400),
              curve: Motion.settle,
              child: AnimatedSwitcher(
                duration: const Duration(milliseconds: 250),
                child: _error == null
                    ? const SizedBox(width: double.infinity)
                    : Padding(
                        key: ValueKey(_error),
                        padding: const EdgeInsets.only(top: 18),
                        child: Text(
                          _error!,
                          textAlign: TextAlign.center,
                          style: const TextStyle(color: Palette.bad, fontSize: 14, height: 1.35),
                        ),
                      ),
              ),
            ),
            const SizedBox(height: 28),
            // Paired devices send files without asking, and can see and
            // control this phone's screen without asking.
            const _TrustNote(),
            ListenableBuilder(
              listenable: widget.controller,
              builder: (context, _) => _others(context),
            ),
          ],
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
    final searching = c.app.discoveryRunning();
    return AnimatedSize(
      duration: const Duration(milliseconds: 450),
      curve: Motion.settle,
      alignment: Alignment.topCenter,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const SizedBox(height: 32),
          _Heading('Nearby', searching: searching),
          const SizedBox(height: 10),
          if (nearby.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 6),
              child: Text(
                searching
                    ? 'Looking for Nudge on this network…'
                    : "Can't search this network. Use a code instead.",
                style: Fonts.small.copyWith(color: Palette.faint),
              ),
            ),
          for (final (i, d) in nearby.indexed)
            _Appear(
              key: ValueKey('nearby ${d.id}'),
              index: i,
              child: _DeviceRow(
                device: d,
                action: 'Pair',
                onTap: () async {
                  final paired = await widget.pairNearby(context, d);
                  if (paired != null) _done(paired);
                },
              ),
            ),
          if (disconnected.isNotEmpty) ...[
            const SizedBox(height: 24),
            const _Heading('Disconnected'),
            const SizedBox(height: 10),
            for (final (i, d) in disconnected.indexed)
              _Appear(
                key: ValueKey('disconnected ${d.id}'),
                index: i,
                child: _DeviceRow(
                  device: d,
                  action: 'Reconnect',
                  onTap: () {
                    c.reconnect(d);
                    showToast(context, '${d.name} reconnected', icon: CupertinoIcons.link);
                  },
                ),
              ),
          ],
        ],
      ),
    );
  }
}

/// Only pair devices you trust: quiet, but always there.
class _TrustNote extends StatelessWidget {
  const _TrustNote();

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.fromLTRB(14, 12, 16, 12),
      decoration: BoxDecoration(color: Palette.glass, borderRadius: BorderRadius.circular(18)),
      child: const Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(CupertinoIcons.lock_shield, color: Palette.muted, size: 18),
          SizedBox(width: 10),
          Expanded(
            child: Text(
              'Only pair your own devices, or ones you fully trust. A paired device can send '
              "you files and see and control your phone's screen without asking first.",
              style: TextStyle(color: Color(0xBFFFFFFF), fontSize: 12.5, height: 1.4),
            ),
          ),
        ],
      ),
    );
  }
}

/// A section title, with a soft pulse beside it while searching.
class _Heading extends StatelessWidget {
  const _Heading(this.text, {this.searching = false});

  final String text;
  final bool searching;

  @override
  Widget build(BuildContext context) {
    return Row(
      children: [
        Text(text.toUpperCase(), style: Fonts.small.copyWith(fontSize: 11, letterSpacing: 1.1)),
        if (searching) ...[const SizedBox(width: 8), const _Searching()],
      ],
    );
  }
}

/// A small dot sending out slow rings: "still looking".
class _Searching extends StatefulWidget {
  const _Searching();

  @override
  State<_Searching> createState() => _SearchingState();
}

class _SearchingState extends State<_Searching> with SingleTickerProviderStateMixin {
  late final _wave = AnimationController(vsync: this, duration: const Duration(milliseconds: 2000))
    ..repeat();

  @override
  void dispose() {
    _wave.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return RepaintBoundary(
      child: SizedBox.square(dimension: 16, child: CustomPaint(painter: _Pulse(_wave))),
    );
  }
}

class _Pulse extends CustomPainter {
  _Pulse(this.t) : super(repaint: t);

  final Animation<double> t;

  @override
  void paint(Canvas canvas, Size size) {
    final c = size.center(Offset.zero);
    final v = Curves.easeOutCubic.transform(t.value);
    canvas.drawCircle(
      c,
      2.5 + 5.5 * v,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.2
        ..color = Palette.accent.withValues(alpha: 0.7 * (1 - v)),
    );
    canvas.drawCircle(c, 2.5, Paint()..color = Palette.accent);
  }

  @override
  bool shouldRepaint(_Pulse old) => false;
}

/// Eases in (rises and fades) when first shown, a beat after the one
/// before it.
class _Appear extends StatefulWidget {
  const _Appear({super.key, required this.index, required this.child});

  final int index;
  final Widget child;

  @override
  State<_Appear> createState() => _AppearState();
}

class _AppearState extends State<_Appear> with SingleTickerProviderStateMixin {
  late final _in = AnimationController(vsync: this, duration: const Duration(milliseconds: 550));

  @override
  void initState() {
    super.initState();
    Future<void>.delayed(Duration(milliseconds: 45 * math.min(widget.index, 6)), () {
      if (mounted) _in.forward();
    });
  }

  @override
  void dispose() {
    _in.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return FadeTransition(
      opacity: _in.drive(CurveTween(curve: const Interval(0, 0.6, curve: Curves.easeOut))),
      child: SlideTransition(
        position: _in.drive(
          Tween(
            begin: const Offset(0, 0.3),
            end: Offset.zero,
          ).chain(CurveTween(curve: Motion.settle)),
        ),
        child: widget.child,
      ),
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
          padding: const EdgeInsets.fromLTRB(12, 10, 16, 10),
          decoration: BoxDecoration(
            color: Palette.glass,
            borderRadius: BorderRadius.circular(18),
            border: Border.all(color: Palette.glassBorder),
          ),
          child: Row(
            children: [
              Container(
                width: 36,
                height: 36,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: Colors.white.withValues(alpha: 0.1),
                ),
                child: Icon(deviceIcon(device), color: Palette.text, size: 18),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Text(
                  device.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(color: Palette.text, fontSize: 16),
                ),
              ),
              Text(
                action,
                style: const TextStyle(
                  color: Palette.accent,
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                ),
              ),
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
    return Column(
      children: [
        const Text(
          'Enter this code on your other device',
          style: Fonts.body,
          textAlign: TextAlign.center,
        ),
        const SizedBox(height: 18),
        CodeDigits(_code.digits, height: 64),
        const SizedBox(height: 12),
        ValueListenableBuilder<int>(
          valueListenable: _left,
          builder: (context, left, _) => Text(
            'Works once · new code in ${left ~/ 60}:${(left % 60).toString().padLeft(2, '0')}',
            style: Fonts.small.copyWith(
              color: Palette.faint,
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
            textAlign: TextAlign.center,
          ),
        ),
        const SizedBox(height: 32),
        Row(
          children: [
            const Expanded(child: Divider(color: Palette.glassBorder, thickness: 1)),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12),
              child: Text(
                'or scan it with a phone',
                style: Fonts.small.copyWith(color: Palette.faint),
              ),
            ),
            const Expanded(child: Divider(color: Palette.glassBorder, thickness: 1)),
          ],
        ),
        const SizedBox(height: 20),
        SizedBox(
          width: 220,
          child: QrCard(
            child: AnimatedSwitcher(
              duration: const Duration(milliseconds: 350),
              child: CodeQr(key: ValueKey(_code.qr), data: _code.qr, size: 184),
            ),
          ),
        ),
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
    // After the switch animation, so the camera doesn't start mid-slide.
    Future<void>.delayed(const Duration(milliseconds: 380), () async {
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
    final busy = widget.busy;
    return Column(
      children: [
        ClipRRect(
          borderRadius: BorderRadius.circular(32),
          child: AspectRatio(
            aspectRatio: 1,
            child: Stack(
              fit: StackFit.expand,
              children: [
                const ColoredBox(color: Color(0xFF05060A)),
                AnimatedOpacity(
                  opacity: _live ? 1 : 0,
                  duration: const Duration(milliseconds: 400),
                  child: !_live
                      ? null
                      : MobileScanner(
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
                ),
                // Corners to aim with; they close in on a code once found.
                IgnorePointer(
                  child: Center(
                    child: AnimatedScale(
                      scale: busy ? 0.86 : 1,
                      duration: const Duration(milliseconds: 550),
                      curve: Motion.lively,
                      child: FractionallySizedBox(
                        widthFactor: 0.62,
                        heightFactor: 0.62,
                        child: TweenAnimationBuilder<Color?>(
                          tween: ColorTween(end: busy ? Palette.good : Colors.white),
                          duration: const Duration(milliseconds: 300),
                          builder: (context, color, _) =>
                              CustomPaint(painter: _Corners(color ?? Colors.white)),
                        ),
                      ),
                    ),
                  ),
                ),
                IgnorePointer(
                  ignoring: !busy,
                  child: AnimatedOpacity(
                    opacity: busy ? 1 : 0,
                    duration: const Duration(milliseconds: 300),
                    child: const ColoredBox(
                      color: Color(0x80000000),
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
        const SizedBox(height: 24),
        AnimatedSwitcher(
          duration: const Duration(milliseconds: 300),
          child: Text(
            busy ? 'Confirm on the other device' : 'Point at the code on your other device',
            key: ValueKey(busy),
            textAlign: TextAlign.center,
            style: Fonts.title.copyWith(fontSize: 17),
          ),
        ),
      ],
    );
  }
}

/// Four rounded corner brackets: the viewfinder.
class _Corners extends CustomPainter {
  _Corners(this.color);

  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 4
      ..strokeCap = StrokeCap.round
      ..color = color.withValues(alpha: 0.9);
    final arm = size.shortestSide * 0.2;
    const r = 22.0;
    final w = size.width;
    final h = size.height;
    for (final (x, y, sx, sy) in [
      (0.0, 0.0, 1.0, 1.0),
      (w, 0.0, -1.0, 1.0),
      (0.0, h, 1.0, -1.0),
      (w, h, -1.0, -1.0),
    ]) {
      final path = Path()
        ..moveTo(x, y + sy * arm)
        ..lineTo(x, y + sy * r)
        ..arcToPoint(
          Offset(x + sx * r, y),
          radius: const Radius.circular(r),
          clockwise: sx * sy > 0,
        )
        ..lineTo(x + sx * arm, y);
      canvas.drawPath(path, paint);
    }
  }

  @override
  bool shouldRepaint(_Corners old) => old.color != color;
}

/// The six digits shown on the other device, typed into six cells. Pairs as
/// soon as all six are in; the other device's user confirms. A wrong code
/// shakes the cells and clears them.
class _EnterCode extends StatefulWidget {
  const _EnterCode({required this.busy, required this.failures, required this.onCode});

  final bool busy;
  final int failures;
  final ValueChanged<String> onCode;

  @override
  State<_EnterCode> createState() => _EnterCodeState();
}

class _EnterCodeState extends State<_EnterCode> with SingleTickerProviderStateMixin {
  final _text = TextEditingController();
  final _focus = FocusNode();
  late final _shake = AnimationController(vsync: this, duration: const Duration(milliseconds: 560));

  @override
  void initState() {
    super.initState();
    _text.addListener(_redraw);
    _focus.addListener(_redraw);
    // After the switch animation, so the keyboard doesn't jump in mid-way.
    Future<void>.delayed(const Duration(milliseconds: 380), () {
      if (mounted) _focus.requestFocus();
    });
  }

  void _redraw() {
    if (mounted) setState(() {});
  }

  @override
  void didUpdateWidget(_EnterCode old) {
    super.didUpdateWidget(old);
    // It didn't work: shake, and clear it for another go.
    if (old.failures != widget.failures) {
      _shake.forward(from: 0);
      _text.clear();
      _focus.requestFocus();
    }
  }

  @override
  void dispose() {
    _text.dispose();
    _focus.dispose();
    _shake.dispose();
    super.dispose();
  }

  void _changed(String text) {
    final digits = text.replaceAll(RegExp(r'[^0-9]'), '');
    if (digits.length == 6 && !widget.busy) widget.onCode(digits);
  }

  @override
  Widget build(BuildContext context) {
    final typed = _text.text.replaceAll(RegExp(r'[^0-9]'), '');
    final focused = _focus.hasFocus;
    return Column(
      children: [
        const Text(
          'On the other device, open Pair. Type in the 6 digits it shows.',
          textAlign: TextAlign.center,
          style: Fonts.body,
        ),
        const SizedBox(height: 22),
        Stack(
          alignment: Alignment.center,
          children: [
            // The real input, invisible: the cells draw what it holds.
            // Tapping anywhere on them focuses it; pasting works too.
            Positioned.fill(
              child: Opacity(
                opacity: 0,
                child: TextField(
                  controller: _text,
                  focusNode: _focus,
                  readOnly: widget.busy,
                  showCursor: false,
                  keyboardType: TextInputType.number,
                  autofillHints: const [AutofillHints.oneTimeCode],
                  maxLength: 6,
                  inputFormatters: [FilteringTextInputFormatter.digitsOnly],
                  decoration: const InputDecoration(border: InputBorder.none, counterText: ''),
                  onChanged: _changed,
                  onSubmitted: _changed,
                ),
              ),
            ),
            IgnorePointer(
              child: AnimatedBuilder(
                animation: _shake,
                builder: (context, child) {
                  final t = _shake.value;
                  final dx = math.sin(t * math.pi * 7) * 12 * (1 - t) * (1 - t);
                  return Transform.translate(offset: Offset(dx, 0), child: child);
                },
                child: AnimatedOpacity(
                  opacity: widget.busy ? 0.55 : 1,
                  duration: const Duration(milliseconds: 300),
                  child: LayoutBuilder(
                    builder: (context, box) {
                      const h = 62.0;
                      const gap = 8.0;
                      const split = 18.0;
                      final w = math.min(48.0, (box.maxWidth - 4 * gap - split) / 6);
                      return Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          for (var i = 0; i < 6; i++) ...[
                            if (i == 3)
                              const SizedBox(width: split)
                            else if (i > 0)
                              const SizedBox(width: gap),
                            _DigitCell(
                              digit: i < typed.length ? typed[i] : null,
                              active: focused && !widget.busy && i == math.min(typed.length, 5),
                              width: w,
                              height: h,
                            ),
                          ],
                        ],
                      );
                    },
                  ),
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 20),
        SizedBox(
          height: 22,
          child: AnimatedSwitcher(
            duration: const Duration(milliseconds: 300),
            child: widget.busy
                ? const Row(
                    key: ValueKey('busy'),
                    mainAxisAlignment: MainAxisAlignment.center,
                    children: [
                      CupertinoActivityIndicator(color: Palette.text, radius: 8),
                      SizedBox(width: 10),
                      Text('Confirm on the other device', style: Fonts.body),
                    ],
                  )
                : const SizedBox.shrink(),
          ),
        ),
      ],
    );
  }
}

/// One typed digit: pops in with a spring; the next cell to fill glows and
/// has a blinking caret.
class _DigitCell extends StatelessWidget {
  const _DigitCell({
    required this.digit,
    required this.active,
    required this.width,
    required this.height,
  });

  final String? digit;
  final bool active;
  final double width;
  final double height;

  @override
  Widget build(BuildContext context) {
    return AnimatedContainer(
      duration: const Duration(milliseconds: 260),
      curve: Motion.settle,
      width: width,
      height: height,
      alignment: Alignment.center,
      decoration: BoxDecoration(
        color: digit != null ? const Color(0x1FFFFFFF) : Palette.glass,
        borderRadius: BorderRadius.circular(16),
        border: Border.all(
          color: active ? Palette.accent.withValues(alpha: 0.85) : Palette.glassBorder,
          width: active ? 1.6 : 1,
        ),
        boxShadow: active
            ? [BoxShadow(color: Palette.accent.withValues(alpha: 0.18), blurRadius: 16)]
            : const [],
      ),
      child: AnimatedSwitcher(
        duration: const Duration(milliseconds: 420),
        switchInCurve: Motion.lively,
        switchOutCurve: Curves.easeIn,
        transitionBuilder: (child, a) => FadeTransition(
          opacity: a,
          child: ScaleTransition(scale: Tween(begin: 0.4, end: 1.0).animate(a), child: child),
        ),
        child: digit != null
            ? Text(
                digit!,
                key: ValueKey(digit),
                style: const TextStyle(
                  color: Palette.text,
                  fontSize: 30,
                  fontWeight: FontWeight.w600,
                  fontFeatures: [FontFeature.tabularFigures()],
                ),
              )
            : active
            ? const _Caret(key: ValueKey('caret'))
            : const SizedBox.shrink(key: ValueKey('empty')),
      ),
    );
  }
}

class _Caret extends StatefulWidget {
  const _Caret({super.key});

  @override
  State<_Caret> createState() => _CaretState();
}

class _CaretState extends State<_Caret> with SingleTickerProviderStateMixin {
  late final _blink = AnimationController(vsync: this, duration: const Duration(milliseconds: 1060))
    ..repeat();

  @override
  void dispose() {
    _blink.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return FadeTransition(
      // Soft on and off, rather than a hard blink.
      opacity: _blink.drive(
        TweenSequence([
          TweenSequenceItem(tween: ConstantTween(1.0), weight: 45),
          TweenSequenceItem(
            tween: Tween(begin: 1.0, end: 0.0).chain(CurveTween(curve: Curves.easeInOut)),
            weight: 10,
          ),
          TweenSequenceItem(tween: ConstantTween(0.0), weight: 35),
          TweenSequenceItem(
            tween: Tween(begin: 0.0, end: 1.0).chain(CurveTween(curve: Curves.easeInOut)),
            weight: 10,
          ),
        ]),
      ),
      child: Container(
        width: 2,
        height: 26,
        decoration: BoxDecoration(color: Palette.accent, borderRadius: BorderRadius.circular(1)),
      ),
    );
  }
}

/// "Paired": a check that draws itself in a glowing circle, and the name.
class _PairedView extends StatefulWidget {
  const _PairedView({super.key, required this.device});

  final DeviceInfo device;

  @override
  State<_PairedView> createState() => _PairedViewState();
}

class _PairedViewState extends State<_PairedView> with SingleTickerProviderStateMixin {
  late final _in = AnimationController(vsync: this, duration: const Duration(milliseconds: 1000))
    ..forward();

  @override
  void dispose() {
    _in.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final circle = _in.drive(CurveTween(curve: const Interval(0, 0.6, curve: Motion.lively)));
    final check = _in.drive(CurveTween(curve: const Interval(0.25, 0.7, curve: Motion.settle)));
    final words = _in.drive(CurveTween(curve: const Interval(0.35, 0.95, curve: Motion.settle)));
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          ScaleTransition(
            scale: circle,
            child: Container(
              width: 120,
              height: 120,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: Palette.good.withValues(alpha: 0.16),
                border: Border.all(color: Palette.good.withValues(alpha: 0.45), width: 1.5),
                boxShadow: [
                  BoxShadow(
                    color: Palette.good.withValues(alpha: 0.28),
                    blurRadius: 60,
                    spreadRadius: 4,
                  ),
                ],
              ),
              child: CustomPaint(painter: _Check(check)),
            ),
          ),
          const SizedBox(height: 28),
          FadeTransition(
            opacity: words,
            child: SlideTransition(
              position: words.drive(Tween(begin: const Offset(0, 0.4), end: Offset.zero)),
              child: Column(
                children: [
                  const Text('Paired', style: Fonts.title),
                  const SizedBox(height: 6),
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(deviceIcon(widget.device), size: 16, color: Palette.muted),
                      const SizedBox(width: 6),
                      Text(widget.device.name, style: Fonts.body),
                    ],
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _Check extends CustomPainter {
  _Check(this.t) : super(repaint: t);

  final Animation<double> t;

  @override
  void paint(Canvas canvas, Size size) {
    if (t.value <= 0) return;
    final s = size.width;
    final path = Path()
      ..moveTo(s * 0.31, s * 0.52)
      ..lineTo(s * 0.45, s * 0.65)
      ..lineTo(s * 0.70, s * 0.38);
    final metric = path.computeMetrics().first;
    canvas.drawPath(
      metric.extractPath(0, metric.length * t.value.clamp(0.0, 1.0)),
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = 5
        ..strokeCap = StrokeCap.round
        ..strokeJoin = StrokeJoin.round
        ..color = Palette.good,
    );
  }

  @override
  bool shouldRepaint(_Check old) => false;
}
