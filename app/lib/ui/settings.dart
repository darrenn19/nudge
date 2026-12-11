// Settings: the everyday choices on the main page; what Nudge is allowed to
// do on this device (each row opens the system page where it's switched on
// or off) and the power-user extras one tap further, each on its own page.
// An essential permission that's off is shown on the main page too.

import 'dart:async';
import 'dart:io';

import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:open_filex/open_filex.dart';

import '../controller.dart';
import '../platform.dart';
import '../windows_shell.dart';
import 'style.dart';

/// One permission: what it's called, what it's for, and how it's shown.
class _Permission {
  const _Permission(
    this.key,
    this.icon,
    this.title,
    this.why, {
    this.essential = false,
    this.onLabel = 'Allowed',
    this.offLabel = 'Off',
    this.command,
  });

  final String key;
  final IconData icon;
  final String title;
  final String why;

  /// Nudge doesn't work properly without it: shown in amber while off.
  final bool essential;
  final String onLabel;
  final String offLabel;

  /// Only a computer can grant it: tapping copies this adb command.
  final String? command;
}

const _essentials = [
  _Permission(
    'notifications',
    CupertinoIcons.bell,
    'Notifications',
    'Incoming files and pairing requests',
    essential: true,
  ),
  _Permission(
    'background',
    CupertinoIcons.battery_full,
    'Run in background',
    'Receive files with Nudge closed',
    essential: true,
  ),
  _Permission(
    'sleeping',
    CupertinoIcons.moon_zzz,
    'Never sleeping apps',
    'Samsung puts apps to sleep: add Nudge there',
  ),
  _Permission(
    'backgroundNotice',
    CupertinoIcons.eye,
    '"Ready to receive" notification',
    'Turn it off to hide it. Nudge keeps working',
    onLabel: 'Shown',
    offLabel: 'Hidden',
  ),
];

const _features = [
  _Permission('camera', CupertinoIcons.camera, 'Camera', 'Scan a QR code to pair'),
  _Permission('photos', CupertinoIcons.photo, 'Photos and videos', 'The "Send latest" tile'),
  _Permission('nearbyWifi', CupertinoIcons.wifi, 'Nearby Wi-Fi devices', 'Faster big transfers over a direct link'),
  _Permission(
    'overlay',
    CupertinoIcons.square_stack,
    'Appear on top',
    'Instant clipboard, and screen sharing that starts by itself',
  ),
  _Permission(
    'accessibility',
    CupertinoIcons.hand_point_right,
    'Accessibility',
    'Control this phone from your computer, instant clipboard',
  ),
  _Permission('microphone', CupertinoIcons.speaker_2, 'Phone audio', "Play this phone's sound on your computer"),
  _Permission('bluetooth', CupertinoIcons.headphones, 'Nearby devices', 'Phone audio on Bluetooth headphones'),
];

const _extras = [
  _Permission(
    'screenWithoutAsking',
    CupertinoIcons.rectangle_on_rectangle,
    'Share screen without asking',
    "Skips Android's question each time",
    onLabel: 'On',
    offLabel: 'Not set',
    command: 'adb shell appops set io.github.darrenn19.nudge PROJECT_MEDIA allow',
  ),
  _Permission(
    'logs',
    CupertinoIcons.doc_text,
    'Device logs',
    'Instant clipboard without Accessibility',
    onLabel: 'On',
    offLabel: 'Not set',
    command: instantClipboardCommand,
  ),
];

class SettingsScreen extends StatefulWidget {
  const SettingsScreen({super.key, required this.controller});

  final NudgeController controller;

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  NudgeController get controller => widget.controller;

  /// By key; missing: this device doesn't have it.
  Map<String, bool?> _allowed = const {};
  bool? _tileWhileLocked;
  bool? _startWithWindows;
  String? _dataDir;
  String _version = '';
  String _downloads = '';

  /// Back from a system settings page: show what changed there.
  late final _lifecycle = AppLifecycleListener(onResume: _load);

  /// Bumped on every change, for the sub-pages (they're other routes, so
  /// this state's rebuilds don't reach them).
  final _revision = ValueNotifier(0);

  void _update(VoidCallback change) {
    setState(change);
    _revision.value++;
  }

  @override
  void initState() {
    super.initState();
    _lifecycle;
    unawaited(_load());
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    _revision.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    final allowed = await permissions();
    final tile = isPhone ? await latestTileWhileLocked() : null;
    final dir = await dataDir();
    final starts = canStartWithWindows ? await startsWithWindows(dir) : null;
    final version = await appVersion();
    final downloads = await downloadDir();
    if (!mounted) return;
    _update(() {
      _allowed = allowed;
      _tileWhileLocked = tile;
      _dataDir = dir;
      _startWithWindows = starts;
      _version = version;
      _downloads = downloads;
    });
  }

  Future<void> _tapPermission(_Permission p) async {
    if (p.command case final command?) {
      await Clipboard.setData(ClipboardData(text: command));
      if (mounted) {
        showToast(
          context,
          'Command copied. Run it on a computer with this phone plugged in (USB debugging on)',
          icon: CupertinoIcons.doc_on_clipboard,
        );
      }
      return;
    }
    await openPermission(p.key);
  }

  @override
  Widget build(BuildContext context) {
    return NudgePage(
      title: 'Settings',
      child: ListenableBuilder(
        listenable: controller,
        builder: (context, _) => Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 560),
            child: ListView(
              padding: const EdgeInsets.fromLTRB(16, 20, 16, 32),
              children: [
                ..._attention(),
                ..._general(),
                ..._more(),
                ..._about(),
              ],
            ),
          ),
        ),
      ),
    );
  }

  /// A sub-page: rebuilt whenever anything here changes.
  void _open(String title, List<Widget> Function() children) {
    unawaited(
      Navigator.of(context).push(
        nudgeRoute(
          (_) => NudgePage(
            title: title,
            child: ListenableBuilder(
              listenable: Listenable.merge([controller, _revision]),
              builder: (context, _) => Center(
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 560),
                  child: ListView(
                    padding: const EdgeInsets.fromLTRB(16, 20, 16, 32),
                    children: children(),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  List<_Permission> _here(List<_Permission> all) => [
    for (final p in all)
      if (_allowed.containsKey(p.key)) p,
  ];

  /// Permissions that are off (not counting the notice, which is a choice).
  List<_Permission> get _needed => [
    for (final p in [..._essentials, ..._features])
      if (_allowed[p.key] == false && p.key != 'backgroundNotice') p,
  ];

  /// Essentials that are off, on the main page: Nudge doesn't work properly
  /// without them.
  List<Widget> _attention() {
    final off = [
      for (final p in _needed)
        if (p.essential) p,
    ];
    if (off.isEmpty) return const [];
    return [
      _Section(
        title: 'Needs attention',
        note: 'Nudge needs these to receive files reliably.',
        children: [for (final p in off) _permissionRow(p)],
      ),
    ];
  }

  /// Permissions and the power-user extras, each a tap away.
  List<Widget> _more() {
    final needed = _needed.length;
    final extras = _here(_extras);
    return [
      _Section(
        title: 'More',
        children: [
          if (_allowed.isNotEmpty)
            _Row(
              icon: CupertinoIcons.checkmark_shield,
              title: 'Permissions',
              trailing: _StatusChip(
                needed == 0 ? ('All set', Palette.good) : ('$needed off', Palette.muted),
              ),
              onTap: () => _open('Permissions', _permissionSections),
            ),
          _Row(
            icon: CupertinoIcons.gear,
            title: 'Advanced',
            subtitle: [
              'Direct link',
              if (_tileWhileLocked != null) 'tile',
              if (Platform.isAndroid) 'clipboard',
              if (extras.isNotEmpty) 'computer setup',
            ].join(', '),
            onTap: () => _open('Advanced', _advanced),
          ),
        ],
      ),
    ];
  }

  List<Widget> _permissionSections() {
    final needed = _needed;
    final essentialOff = needed.where((p) => p.essential).length;
    return [
      _Summary(
        allSet: needed.isEmpty,
        text: needed.isEmpty
            ? 'Everything Nudge can use is allowed'
            : essentialOff > 0
            ? '$essentialOff essential ${essentialOff == 1 ? 'permission is' : 'permissions are'} off'
            : '${needed.length} optional ${needed.length == 1 ? 'feature is' : 'features are'} off. '
                  'Nudge asks when you first use one',
        warn: essentialOff > 0,
      ),
      const SizedBox(height: 22),
      _Section(
        title: 'Essentials',
        children: [for (final p in _here(_essentials)) _permissionRow(p)],
      ),
      _Section(
        title: 'Features',
        note: 'Tap one to change it in Android settings.',
        children: [for (final p in _here(_features)) _permissionRow(p)],
      ),
    ];
  }

  /// Choices Nudge makes well by itself, and set-ups for power users.
  List<Widget> _advanced() => [
    _Section(
      title: 'Transfers',
      children: [
        _Row(
          icon: CupertinoIcons.bolt,
          title: isPhone ? 'Hotspot for big transfers' : "Join the phone's hotspot",
          subtitle: 'Switches to a direct link when it saves time',
          toggle: controller.directLink,
          onToggle: controller.setDirectLink,
        ),
        if (_tileWhileLocked case final tile?)
          _Row(
            icon: CupertinoIcons.square_grid_2x2,
            title: '"Send latest" tile while locked',
            toggle: tile,
            onToggle: (on) {
              _update(() => _tileWhileLocked = on);
              unawaited(setLatestTileWhileLocked(on));
            },
          ),
        if (Platform.isAndroid)
          _Row(
            icon: CupertinoIcons.doc_on_clipboard,
            title: 'Instant clipboard',
            subtitle: 'Copies go to your devices as you make them',
            onTap: () => unawaited(showInstantClipboardSetup(context)),
          ),
      ],
    ),
    _Section(
      title: 'Computer setup',
      note: 'Optional. Set up once from a computer. Tap to copy the command.',
      children: [for (final p in _here(_extras)) _permissionRow(p)],
    ),
  ];

  Widget _permissionRow(_Permission p) {
    final on = _allowed[p.key];
    final _Status status;
    if (on == null) {
      status = ('Check', Palette.muted);
    } else if (on) {
      status = (p.onLabel, p.command == null && p.key != 'backgroundNotice' ? Palette.good : Palette.muted);
    } else {
      status = (p.offLabel, p.essential ? Palette.warn : Palette.muted);
    }
    return _Row(
      icon: p.icon,
      title: p.title,
      subtitle: p.why,
      trailing: _StatusChip(status),
      onTap: () => unawaited(_tapPermission(p)),
    );
  }

  List<Widget> _general() {
    final paired = controller.pairedDevices;
    return [
      _Section(
        title: 'General',
        children: [
          _Row(
            icon: CupertinoIcons.lock,
            title: 'Accept files while locked',
            value: controller.whenLocked.label,
            onTap: () => chooseWhenLocked(context, controller),
          ),
          if (paired.length > 1)
            _Row(
              icon: CupertinoIcons.pin,
              title: 'Default device',
              value: controller.defaultDevice?.name ?? 'None',
              onTap: () => chooseDefaultDevice(context, controller),
            ),
          if (_startWithWindows case final starts?)
            _Row(
              icon: CupertinoIcons.power,
              title: 'Start with Windows',
              subtitle: 'Ready to receive after you sign in',
              toggle: starts,
              onToggle: (on) {
                _update(() => _startWithWindows = on);
                if (_dataDir case final dir?) unawaited(setStartWithWindows(dir, on));
              },
            ),
          if (_downloads.isNotEmpty)
            _Row(
              icon: CupertinoIcons.folder,
              title: 'Received files',
              subtitle: _downloads,
              onTap: Platform.isWindows ? () => unawaited(OpenFilex.open(_downloads)) : null,
            ),
        ],
      ),
    ];
  }

  void _explainName() {
    showMenuSheet(
      context,
      title: controller.deviceName,
      subtitle:
          'Your other devices see this name. '
          '${isPhone ? 'Change it in Settings â†’ About phone â†’ Device name.' : 'Change it in Settings â†’ System â†’ About â†’ Rename this PC.'}',
      items: const [],
    );
  }

  List<Widget> _about() => [
    _Section(
      title: 'About',
      children: [
        _Row(
          icon: isPhone ? CupertinoIcons.device_phone_portrait : CupertinoIcons.desktopcomputer,
          title: 'This device',
          value: controller.deviceName,
          onTap: _explainName,
        ),
        _Row(
          icon: CupertinoIcons.info,
          title: 'Nudge',
          value: _version.isEmpty ? null : _version,
        ),
      ],
    ),
    const Padding(
      padding: EdgeInsets.symmetric(horizontal: 8),
      child: Text(
        'No cloud, no accounts, no tracking. Files go straight from one of your devices to another, encrypted.',
        textAlign: TextAlign.center,
        style: Fonts.small,
      ),
    ),
  ];
}

/// Who may send while this device is locked.
void chooseWhenLocked(BuildContext context, NudgeController controller) {
  showMenuSheet(
    context,
    title: 'Accept files while locked',
    subtitle: isPhone ? 'While the phone is locked or its screen is off.' : 'While this PC is locked.',
    items: [
      for (final choice in WhenLocked.values)
        MenuItem(
          label: choice.label,
          icon: choice == controller.whenLocked ? CupertinoIcons.checkmark_circle_fill : CupertinoIcons.circle,
          onTap: () => controller.setWhenLocked(choice),
        ),
    ],
  );
}

/// Pick the default device, or none (then the current device is used).
void chooseDefaultDevice(BuildContext context, NudgeController controller) {
  final chosen = controller.defaultDevice;
  IconData mark(bool on) => on ? CupertinoIcons.checkmark_circle_fill : CupertinoIcons.circle;
  showMenuSheet(
    context,
    title: 'Default device',
    subtitle: isPhone
        ? '"Send latest" always sends here. With none, it sends to the current device: '
              'the one you last swiped to.'
        : 'Nudge opens on it. With none, it opens on the device you last chose.',
    items: [
      MenuItem(
        label: 'None (use the current device)',
        icon: mark(chosen == null),
        onTap: () => controller.setDefault(null),
      ),
      for (final d in controller.pairedDevices)
        MenuItem(label: d.name, icon: mark(chosen?.id == d.id), onTap: () => controller.setDefault(d)),
    ],
  );
}

/// Android: what copying on the phone sending at once (Nudge in the
/// background) needs. Android doesn't allow it normally, so two switches,
/// each set once: "Appear on top" (to read the clipboard for a split
/// second) and Nudge's Accessibility switch (to notice the copy). The
/// older way, the system log, needs a computer and asks again after every
/// restart: offered only while the Accessibility switch is off.
Future<void> showInstantClipboardSetup(BuildContext context) async {
  final s = await instantClipboard();
  if (s == null || !context.mounted) return;
  final on = s.running;
  IconData mark(bool done) => done ? CupertinoIcons.checkmark_circle_fill : CupertinoIcons.circle;
  await showMenuSheet(
    context,
    title: 'Instant clipboard',
    subtitle: on
        ? 'On: text and images you copy go straight to your devices that share the clipboard, '
              'with Nudge in the background. Private text (like passwords) stays here.'
        : 'Android only lets the app on screen read the clipboard. Nudge notices when you '
              'tap Copy, then takes focus for a split second with an invisible window to read '
              'it. Two switches, set once.',
    items: [
      MenuItem(
        label: '1. Allow "Appear on top"',
        icon: mark(s.overlay),
        onTap: () => unawaited(openOverlaySettings()),
      ),
      MenuItem(
        label: s.accessibility ? '2. Accessibility: on' : '2. Turn on Nudge in Accessibility',
        icon: mark(s.accessibility),
        onTap: s.accessibility ? null : () => unawaited(openAccessibilitySettings()),
      ),
      if (!s.accessibility) ...[
        MenuItem(
          label: s.logs ? 'Or: log permission granted (asks after restarts)' : 'Or: copy the log command for a computer',
          icon: mark(s.logs),
          onTap: s.logs
              ? null
              : () async {
                  await Clipboard.setData(const ClipboardData(text: instantClipboardCommand));
                  if (context.mounted) {
                    showToast(
                      context,
                      'Copied. With the phone plugged into a computer (USB debugging on), run it there once',
                    );
                  }
                },
        ),
        if (s.overlay && s.logs)
          MenuItem(
            label: s.running ? 'Log access: allowed' : 'Allow log access',
            icon: mark(s.running),
            onTap: s.running
                ? null
                : () {
                    unawaited(startInstantClipboard());
                    showToast(context, 'Tap "Allow" when Android asks about device logs');
                  },
          ),
      ],
    ],
  );
}

/// The line at the top: all set, or what's missing.
class _Summary extends StatelessWidget {
  const _Summary({required this.allSet, required this.text, required this.warn});

  final bool allSet;
  final String text;
  final bool warn;

  @override
  Widget build(BuildContext context) {
    final color = allSet ? Palette.good : (warn ? Palette.warn : Palette.accent);
    return Glass(
      radius: 20,
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
      child: Row(
        children: [
          Icon(
            allSet ? CupertinoIcons.checkmark_seal_fill : CupertinoIcons.exclamationmark_circle_fill,
            color: color,
            size: 24,
          ),
          const SizedBox(width: 14),
          Expanded(
            child: Text(text, style: const TextStyle(color: Palette.text, fontSize: 15, height: 1.3)),
          ),
        ],
      ),
    );
  }
}

/// A titled group of rows on one glass panel.
class _Section extends StatelessWidget {
  const _Section({required this.title, required this.children, this.note});

  final String title;
  final String? note;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    if (children.isEmpty) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.only(bottom: 26),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
            child: Text(
              title.toUpperCase(),
              style: const TextStyle(
                color: Palette.muted,
                fontSize: 12,
                fontWeight: FontWeight.w600,
                letterSpacing: 0.8,
              ),
            ),
          ),
          Glass(
            radius: 20,
            child: Column(
              children: [
                for (final (i, row) in children.indexed) ...[
                  if (i > 0) const Divider(height: 1, thickness: 1, color: Palette.glassBorder, indent: 62),
                  row,
                ],
              ],
            ),
          ),
          if (note != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
              child: Text(note!, style: Fonts.small),
            ),
        ],
      ),
    );
  }
}

/// One setting: an icon, a title with an optional line under it, and on
/// the right a status, a value, or a switch.
class _Row extends StatefulWidget {
  const _Row({
    required this.icon,
    required this.title,
    this.subtitle,
    this.value,
    this.trailing,
    this.toggle,
    this.onToggle,
    this.onTap,
  });

  final IconData icon;
  final String title;
  final String? subtitle;
  final String? value;
  final Widget? trailing;
  final bool? toggle;
  final ValueChanged<bool>? onToggle;
  final VoidCallback? onTap;

  @override
  State<_Row> createState() => _RowState();
}

class _RowState extends State<_Row> {
  /// A switch flips at once, before the change comes back.
  late bool? _toggle = widget.toggle;

  @override
  void didUpdateWidget(_Row old) {
    super.didUpdateWidget(old);
    if (widget.toggle != old.toggle) _toggle = widget.toggle;
  }

  @override
  Widget build(BuildContext context) {
    final toggle = _toggle;
    final VoidCallback? tap = toggle != null
        ? () {
            setState(() => _toggle = !toggle);
            widget.onToggle?.call(!toggle);
          }
        : widget.onTap;
    final row = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      child: Row(
        children: [
          Container(
            width: 34,
            height: 34,
            decoration: BoxDecoration(
              color: Palette.accent.withValues(alpha: 0.14),
              borderRadius: BorderRadius.circular(10),
            ),
            child: Icon(widget.icon, color: Palette.accent, size: 18),
          ),
          const SizedBox(width: 14),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(widget.title, style: const TextStyle(color: Palette.text, fontSize: 16)),
                if (widget.subtitle != null) ...[
                  const SizedBox(height: 2),
                  Text(widget.subtitle!, style: Fonts.small),
                ],
              ],
            ),
          ),
          const SizedBox(width: 10),
          if (widget.trailing != null) widget.trailing!,
          if (widget.value != null)
            ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 150),
              child: Text(
                widget.value!,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(color: Palette.muted, fontSize: 15),
              ),
            ),
          if (toggle != null)
            IgnorePointer(
              child: CupertinoSwitch(value: toggle, activeTrackColor: Palette.good, onChanged: (_) {}),
            )
          else if (widget.onTap != null) ...[
            const SizedBox(width: 6),
            const Icon(CupertinoIcons.chevron_right, color: Palette.faint, size: 16),
          ],
        ],
      ),
    );
    return tap == null ? row : Pressable(onTap: tap, child: row);
  }
}

typedef _Status = (String, Color);

/// "Allowed", "Off"...: a small coloured pill.
class _StatusChip extends StatelessWidget {
  const _StatusChip(this.status);

  final _Status status;

  @override
  Widget build(BuildContext context) {
    final (label, color) = status;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.14),
        borderRadius: BorderRadius.circular(12),
      ),
      child: Text(
        label,
        style: TextStyle(color: color, fontSize: 13, fontWeight: FontWeight.w600),
      ),
    );
  }
}
