# Seamless mode: full notes

Moved out of CLAUDE.md on 2026-12-03, word for word. CLAUDE.md keeps a short version of the rules.

## Seamless mode (current focus)
Goal: AirDrop-like behaviour — send/receive with the app closed, receive while locked, send from anywhere in the OS.

**Architecture rule:** the network listener and transfer engine run in a background process, never in the UI. The UI only controls it.

### Background process
- **Android:** Rust core runs inside a native Kotlin **foreground service** (do NOT run it through the Flutter engine; call Rust via JNI/UniFFI). Ongoing "Nudge is ready" notification.
  - `foregroundServiceType="connectedDevice"` for the always-on listener (don't use `dataSync` for it; Android 15 caps that at ~6h/day — only use it for active transfers if needed).
  - Start at boot (`BOOT_COMPLETED` receiver); restart if killed.
  - Request the battery-optimization exemption (`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`) so Doze doesn't cut network access.
  - Samsung: onboarding must guide the user to add Nudge to **Never sleeping apps** (Settings → Battery → Background usage limits). See dontkillmyapp.com.
  - Reconnect fast: try each paired device's last known IP first, then mDNS. Hold the multicast lock only during discovery.
- **Windows:** tray app that auto-starts at login (MSIX `windows.startupTask`, or registry Run key). Closing the window hides to tray; Quit lives in the tray menu. Installer adds firewall rules for all network types (home Wi-Fi is often marked Public; only paired devices can send).

### Receiving while locked
- Android foreground service keeps receiving while locked. After a reboot, before first unlock, user storage is encrypted: queue or reject with "unlock phone once" message.
- Windows tray app receives while the session is locked. Signed-out/asleep is out of scope (would need a Windows service).
- Security: only **paired** devices may send while locked. Setting: "Accept files while locked: Paired devices / Ask me / Never". Received-file notifications use private lock-screen visibility.

### Sending from a locked device
- Lock-screen Quick Settings tile actions ("Send latest screenshot", "Send clipboard"); a setting decides whether the tile requires unlock.
- Opt-in "pull from laptop" (laptop requests e.g. the latest photo from a locked phone) — paired devices only, off by default.

### OS integrations
**Android**
- Share sheet: `ACTION_SEND` / `ACTION_SEND_MULTIPLE` on a lightweight no-UI activity that hands files to the service and finishes.
- **Direct Share targets:** publish a sharing shortcut per paired device (`ShortcutManagerCompat`) so "My Laptop" appears in the share sheet's top row.
- Text selection menu: `ACTION_PROCESS_TEXT` → "Send to laptop".
- Quick Settings tile: `TileService`.
- Opt-in post-screenshot notification action (MediaStore observer; needs photo permission).
- Later: `DocumentsProvider` (laptop as a "Save to" location); exported intent API for Tasker/automation.

**Windows**
- "Send to" menu: shortcut in `shell:sendto` (do first — trivial).
- Win11 top-level right-click "Send with Nudge": `IExplorerCommand` + package identity (MSIX or sparse package).
- Windows Share panel: Share Target contract (needs package identity).
- Tray icon drag-and-drop; global hotkey via `RegisterHotKey` (e.g. send clipboard).
- CLI (`nudge send <file>`) and `nudge://` URI protocol handler.
- Package as MSIX (or add a sparse package) early — it unlocks the best integrations.

### Seamless mode build order
1. Android foreground service + Windows tray auto-start (everything depends on this).
2. Android share sheet + Direct Share targets; Windows "Send to".
3. Receiving while locked + security settings.
4. Quick Settings tile, text selection; Windows right-click menu + Share Target.
5. Lock-screen tile actions and pull-from-laptop (opt-in).

**Testing:** use a real Samsung phone, locked overnight, then send to it in the morning — Doze and Samsung sleeping-apps behaviour don't reproduce in emulators.

