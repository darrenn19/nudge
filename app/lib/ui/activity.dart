// The Activity screen's history: every send and arrival, by day, with when,
// what, to or from whom, how big, and whether it was accepted (or why not).

import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';
import 'package:open_filex/open_filex.dart';

import '../controller.dart';
import '../format.dart';
import '../src/rust/api/nudge.dart';
import 'style.dart';

/// Finished sends, newest first, under day headings ("Today", ...).
List<Widget> historySections(BuildContext context, NudgeController controller) {
  final sends = _bySend(controller.history);
  final widgets = <Widget>[];
  String? day;
  for (final send in sends) {
    final heading = _dayHeading(context, send.first.startedMs);
    if (heading != day) {
      day = heading;
      widgets.add(_DayHeading(heading, first: widgets.isEmpty));
    }
    widgets.add(
      Dismissible(
        key: ValueKey('send-${send.first.key}'),
        direction: DismissDirection.endToStart,
        onDismissed: (_) => controller.forget(send),
        background: Container(
          alignment: Alignment.centerRight,
          padding: const EdgeInsets.only(right: 16),
          child: const Icon(CupertinoIcons.trash, color: Palette.bad, size: 20),
        ),
        child: _SendRow(files: send, controller: controller),
      ),
    );
  }
  return widgets;
}

/// Files of one send together, keeping the newest-first order.
List<List<HistoryEntry>> _bySend(List<HistoryEntry> history) {
  final sends = <String, List<HistoryEntry>>{};
  for (final e in history) {
    (sends['${e.group}|${e.deviceId}|${e.incoming}'] ??= []).add(e);
  }
  return [
    for (final files in sends.values) files.reversed.toList(), // first file first
  ]..sort((a, b) => b.first.startedMs.compareTo(a.first.startedMs));
}

DateTime _time(int ms) => DateTime.fromMillisecondsSinceEpoch(ms);

String _dayHeading(BuildContext context, int ms) {
  final d = _time(ms);
  final now = DateTime.now();
  final today = DateTime(now.year, now.month, now.day);
  final day = DateTime(d.year, d.month, d.day);
  final ago = today.difference(day).inDays;
  if (ago == 0) return 'Today';
  if (ago == 1) return 'Yesterday';
  final words = MaterialLocalizations.of(context);
  return d.year == now.year ? words.formatMediumDate(d) : words.formatFullDate(d);
}

String _clock(BuildContext context, int ms) => MaterialLocalizations.of(context).formatTimeOfDay(
  TimeOfDay.fromDateTime(_time(ms)),
  alwaysUse24HourFormat: MediaQuery.alwaysUse24HourFormatOf(context),
);

/// How one file ended, from this side: words and a colour.
(String, Color) _result(HistoryEntry e) {
  final who = e.deviceName.isEmpty ? 'them' : e.deviceName;
  if (e.outcome == 'done') {
    // Always accepted: nothing to say beyond that it arrived.
    if (!e.asked) return (e.incoming ? 'Received' : 'Sent', Palette.good);
    return ('Request accepted', Palette.good);
  }
  return switch (e.outcome) {
    'they declined' => ('Declined by $who', Palette.warn),
    'you declined' => ('You declined', Palette.muted),
    'no answer' => (e.incoming ? "Not accepted · you didn't answer" : 'Not accepted · no answer', Palette.warn),
    'cancelled' => ('You cancelled', Palette.muted),
    'they cancelled' => ('Cancelled by $who', Palette.muted),
    'sharing was stopped' => ('Not sent · sharing stopped', Palette.muted),
    'the browser stopped downloading' => ('Download stopped', Palette.warn),
    final why => ('Failed · ${why.isEmpty ? 'unknown error' : why}', Palette.bad),
  };
}

/// A send's result: the files' own if they agree, else how many made it.
(String, Color) _sendResult(List<HistoryEntry> files) {
  final results = files.map(_result).toSet();
  if (results.length == 1) return results.single;
  final ok = files.where((e) => e.outcome == 'done').length;
  return ('$ok of ${files.length} ${files.first.incoming ? 'received' : 'sent'}', ok == 0 ? Palette.bad : Palette.warn);
}

class _DayHeading extends StatelessWidget {
  const _DayHeading(this.text, {required this.first});

  final String text;
  final bool first;

  @override
  Widget build(BuildContext context) => Padding(
    padding: EdgeInsets.fromLTRB(4, first ? 4 : 18, 4, 6),
    child: Text(
      text.toUpperCase(),
      style: const TextStyle(
        color: Palette.muted,
        fontSize: 12,
        fontWeight: FontWeight.w600,
        letterSpacing: 0.8,
      ),
    ),
  );
}

/// One send: what, when, to or from whom, how big, and how it ended. A
/// send of several files opens to list them; a received file opens.
class _SendRow extends StatefulWidget {
  const _SendRow({required this.files, required this.controller});

  final List<HistoryEntry> files;
  final NudgeController controller;

  @override
  State<_SendRow> createState() => _SendRowState();
}

class _SendRowState extends State<_SendRow> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final files = widget.files;
    final first = files.first;
    final many = files.length > 1;
    final size = files.fold<int>(0, (s, e) => s + e.size);
    final (result, color) = _sendResult(files);
    final who = first.deviceName.isEmpty ? 'unknown device' : first.deviceName;
    final title = many ? '${first.fileName} + ${files.length - 1} more' : first.fileName;
    final openable = !many && first.incoming && first.outcome == 'done' && first.path.isNotEmpty;

    final row = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 10),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _Badge(incoming: first.incoming, color: color),
          const SizedBox(width: 14),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(color: Palette.text, fontSize: 15, fontWeight: FontWeight.w500),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Text(_clock(context, first.startedMs), style: Fonts.small),
                  ],
                ),
                const SizedBox(height: 3),
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        '${first.incoming ? 'From' : 'To'} $who · ${formatSize(size)}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: Fonts.small,
                      ),
                    ),
                    _Remove(
                      tooltip: many ? 'Remove this send' : 'Remove',
                      onTap: () => widget.controller.forget(files),
                    ),
                  ],
                ),
                const SizedBox(height: 3),
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        result,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(color: color, fontSize: 13, fontWeight: FontWeight.w500),
                      ),
                    ),
                    if (many)
                      AnimatedRotation(
                        turns: _open ? 0.5 : 0,
                        duration: const Duration(milliseconds: 250),
                        curve: Motion.settle,
                        child: const Icon(CupertinoIcons.chevron_down, size: 14, color: Palette.faint),
                      ),
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );

    return Column(
      children: [
        Pressable(
          onTap: many
              ? () => setState(() => _open = !_open)
              : openable
              ? () => OpenFilex.open(first.path)
              : null,
          child: row,
        ),
        AnimatedSize(
          duration: const Duration(milliseconds: 300),
          curve: Motion.settle,
          alignment: Alignment.topCenter,
          child: _open
              ? _FileList(files: files, controller: widget.controller)
              : const SizedBox(width: double.infinity),
        ),
      ],
    );
  }
}

/// The files of an opened send: name, size, and how each ended when they
/// didn't all end the same way.
class _FileList extends StatelessWidget {
  const _FileList({required this.files, required this.controller});

  final List<HistoryEntry> files;
  final NudgeController controller;

  @override
  Widget build(BuildContext context) {
    final mixed = files.map(_result).toSet().length > 1;
    return Padding(
      padding: const EdgeInsets.fromLTRB(54, 0, 4, 8),
      child: Container(
        decoration: BoxDecoration(
          color: Palette.glass,
          borderRadius: BorderRadius.circular(14),
          border: Border.all(color: Palette.glassBorder),
        ),
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Column(
          children: [
            for (final e in files)
              Pressable(
                onTap: e.incoming && e.outcome == 'done' && e.path.isNotEmpty
                    ? () => OpenFilex.open(e.path)
                    : null,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
                  child: Row(
                    children: [
                      Expanded(
                        child: Text(
                          e.fileName,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(color: Palette.text, fontSize: 14),
                        ),
                      ),
                      const SizedBox(width: 10),
                      if (mixed) ...[
                        Text(_result(e).$1, style: Fonts.small.copyWith(color: _result(e).$2)),
                        const SizedBox(width: 8),
                      ],
                      Text(formatSize(e.size), style: Fonts.small),
                      const SizedBox(width: 4),
                      _Remove(tooltip: 'Remove', onTap: () => controller.forget([e])),
                    ],
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// A small, quiet ×: takes one entry (or send) off the list. The file
/// itself is never touched.
class _Remove extends StatelessWidget {
  const _Remove({required this.tooltip, required this.onTap});

  final String tooltip;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => Tooltip(
    message: tooltip,
    child: Pressable(
      onTap: onTap,
      child: const Padding(
        // A bigger target than it looks.
        padding: EdgeInsets.fromLTRB(10, 2, 2, 2),
        child: Icon(CupertinoIcons.xmark, size: 13, color: Palette.faint),
      ),
    ),
  );
}

/// Sent (up) or received (down), coloured by how it ended.
class _Badge extends StatelessWidget {
  const _Badge({required this.incoming, required this.color});

  final bool incoming;
  final Color color;

  @override
  Widget build(BuildContext context) => Container(
    width: 36,
    height: 36,
    decoration: BoxDecoration(color: color.withValues(alpha: 0.14), shape: BoxShape.circle),
    child: Icon(incoming ? CupertinoIcons.arrow_down : CupertinoIcons.arrow_up, size: 17, color: color),
  );
}
