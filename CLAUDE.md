# Nudge

Nudge is a free, open-source app for fast, seamless file transfer between phones and computers — an AirDrop-style experience for people outside the Apple ecosystem. The first target is **Android (Samsung) ↔ Windows**; macOS and iOS come later.

Full design rationale: see `docs/DESIGN.md`. Read it before making architectural changes.

## Goals (in priority order)
1. **Speed** — transfers should be as fast as the hardware allows, for any file size.
2. **Seamless feel** — one tap to send, no accept prompts between paired devices, no choices the app can make itself.
3. **Clean UI** — minimal, calm, native-feeling on each platform.
4. **Private** — no cloud, no accounts, no telemetry. Data goes device to device only.

## Key decisions (don't change without discussion)
- **License:** MIT or Apache-2.0 (permissive — GPL conflicts with the iOS App Store).
- **Core engine in Rust**, shared by every platform (tokio for async I/O). Networking, crypto, discovery, file handling all live here.
- **UI:** Flutter + flutter_rust_bridge is the default plan (one UI codebase). Native UIs (Jetpack Compose / WinUI 3 / SwiftUI) are the alternative if polish demands it.
- **Transport:** TLS 1.3 over TCP on the local network. Not QUIC by default (higher CPU on phones at gigabit speeds); QUIC may be added later for cross-network transfers.
- **Never route files through a server.**

## Transfer strategy: "start then upgrade"
The app never asks the user which path to use.
1. On send, start streaming immediately over the **router** (shared Wi-Fi) path.
2. In parallel, bring up a **direct link** (Android local-only hotspot, or Wi-Fi Direct) in the background.
3. After a few seconds, compare measured speed vs. the expected direct speed for the *remaining* bytes.
4. If direct wins meaningfully (≥20% faster AND saves ≥10 s), switch and **resume from the exact byte offset**.
5. If a **data cable** is connected (any kind: USB-C, micro-USB, Lightning), prefer it (fastest of all). Files go over it once the phone shares a network on it (USB tethering); an app can't switch that on, and Android switches it off whenever the cable comes out, so the phone asks once, steering to Developer options → Default USB configuration → USB tethering (it then comes on by itself), and neither side asks again (`UsbCable.kt`). A phone's cable is recognised by its driver, not its adapter name (`core/src/link.rs`).
- Store real measured speeds per device pair + path, and use that history for estimates (not hard-coded numbers).
- Show the ETA as information, never as a question. Keep a manual override in settings ("always use router").
- Fallback: on phones that can't host a hotspot while staying on Wi-Fi, decide up front from history.

## Performance rules
- Stream continuously over one connection with large buffers (1–4 MB). No chunk-and-wait-for-ack.
- Pack many small files into one stream (tar-style) and unpack on arrival.
- Hash while streaming with BLAKE3; verify on arrival.
- Track byte offsets so any interrupted transfer resumes instead of restarting.
- Keep encryption ON (AES-GCM is hardware-accelerated; it costs almost nothing).
- Don't compress media. Optionally zstd for text-like files only.
- Android: write via raw file descriptors with big buffers; run transfers in a foreground service; request battery-optimization exemption.
- Windows: preallocate file size before writing.
- Open/warm the connection when the share sheet opens, before the user taps Send.

## Discovery & pairing
- mDNS discovery + UDP broadcast fallback.
- Pair once via QR code, or by typing the six digits shown beside it on the other device (SPAKE2, then the showing device asks "Pair with <name>?"; `core/src/pairing.rs`). Paired devices auto-accept with no prompt.
- The home screen shows paired devices only (and open browser pages). Unpaired Nudge devices on the network are listed on the Pair screen ("Nearby", tap to pair without a code), never as bubbles: otherwise every device anyone pairs on the same Wi-Fi shows up.
- A paired device's menu: **Disconnect** (hidden and ignored for now, still paired; reconnect from the Pair screen, no code) | **Unpair** (forgotten). A disconnected device is treated as a stranger by the core (`Node::set_connected`, `disconnected.txt`).

## UX integration
- Android: share-sheet target, quick settings tile, "received" notification with an Open action.
- Windows: tray icon (drag files onto it), Explorer right-click "Send with Nudge".
- macOS (later): menu-bar icon, Finder share extension.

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

## Building
- Windows MSIX: `powershell -File app\windows\packaging\package.ps1` (`-Install` registers it on this PC in Developer Mode). The package provides the Win11 top-level menu (`app/windows/shell`), Share panel, startup task and firewall rules.
- Windows build failing with missing `cpp_client_wrapper/*.cc` (happens after an Android build): delete `app/.dart_tool/flutter_build` and `app/windows/flutter/ephemeral`, then build again.
- Android: the Rust core runs in the process via JNI (`app/rust/src/android.rs` ↔ `Core.kt`); `Background.kt` handles events with no window. The Flutter window attaches to the same core.

## Platform notes
- Android 10+ blocks background clipboard reads — clipboard sync phone→PC needs a tap (notification/share action) or a custom keyboard.
- iOS (later): app can't create a hotspot (it joins one instead); background time is limited; share extensions have tight memory limits (hand off to main app); Local Network permission prompt; no USB file access; iPhone↔Mac can use AWDL via Network.framework peer-to-peer.

## Build order
1. Rust core: stream one file over TLS between two desktop processes, with resume + BLAKE3 verify + a throughput benchmark.
2. Android + Windows shells with discovery and QR pairing.
3. Seamless mode: background process, locked receiving, OS integrations (see "Seamless mode" above).
4. Multi-file packing and folder transfer (packs: `core/src/pack.rs`; folders from Windows and Android, empty ones included).
5. Direct-link mode and start-then-upgrade switching. (done: `core/src/node/paths.rs`)
6. Cable path, any data cable, via USB tethering. (done; a cable without tethering, over Android Open Accessory, would need a Windows USB driver)
7. Screen mirroring (see below). ← current: laptop controls the phone (mirroring step 5)
8. macOS, then iOS. Deferred: no Apple device to build or test on yet.

## Screen mirroring (in progress: laptop views the phone works; control next)
Goal: better than Microsoft Phone Link on speed, smoothness and integration. Paired devices only. Two modes:
- **Regular:** see the other device's screen and control it (tap, swipe, type) with very low latency.
- **Connected:** the same, plus the mirror window works as a doorway between the devices: copy/paste, drag files in and out, notifications. It should feel like the other device is part of this one.

**What's realistic:**
- **Phone → laptop video:** MediaProjection + hardware MediaCodec (low-latency mode). Measured on the S24 (`docs/BENCHMARKS.md`): ~35 ms median over cable, ~30–35 ms over Wi-Fi when steady, before ~10–25 ms of display time. No software method gets near zero: every product (scrcpy, Phone Link, game streaming) uses this pipeline; we win by tuning each stage.
- **Laptop → phone control:** only through an Accessibility Service (`dispatchGesture`, global actions). Taps, swipes, scrolling and Back/Home are fine. Continuous drags lag the video a little. Typing needs a custom IME or `ACTION_SET_TEXT`; neither is seamless. adb-level injection (scrcpy) and Samsung's private APIs (Phone Link) aren't available to us.
- **Laptop → phone video and control:** easy (Windows Graphics Capture + `SendInput`). Can't reach elevated windows, UAC or the lock screen.
- **iOS (later):** can be viewed (ReplayKit), never controlled.
- **Android limits:** a consent prompt for every session (Android 14+ allows no reuse); the phone must be unlocked; `FLAG_SECURE` content (banking, DRM, passwords) shows black; Android 15 hides sensitive notifications while sharing.
- **Connected mode, doable:**
  - dropping files on the window (a normal Nudge transfer: lands in Downloads, can't target a specific app);
  - clipboard (already built; phone → laptop copy has the Android 10+ background limit);
  - a recent photos/files tray to drag from;
  - dragging out a full-resolution crop of the screen;
  - notifications with reply;
  - phone audio (AudioPlaybackCapture, Android 10+).
- **Connected mode, not doable:** dragging the file under the finger out of an arbitrary phone app, or per-app windows. Both need system or adb access.

**Architecture:**
- Reuse pairing certificates, discovery and paths: the cable and hotspot upgrades matter even more for latency.
- Video needs its own real-time channel: UDP-based (QUIC datagrams or similar) that drops stale frames, encrypted with the pairing certificates. Not the file stream: TCP head-of-line blocking stalls on lossy Wi-Fi.
- Render video natively on Windows (a native child window), not through a Flutter texture: that adds a frame of latency.
- Keep the core UI-agnostic as usual.

**Safety:**
- Paired devices may start it without a question (decided 2026-10-30: pairing is the consent; the Pair screen warns to pair only your own devices), always with a visible "being shared" indicator. A locked phone is still asked. Never started from a locked phone; paused (nothing shared) while it is locked.
- Google Play restricts non-accessibility uses of Accessibility Services: expect review friction and needs a prominent disclosure. Sideloaded builds aren't affected.

**Build order (rough effort, one person):**
1. **Latency spike + tuning** (throwaway; removed 2026-11-20, code in git history up to 9ee930d). Done 2026-10-28; numbers in `docs/BENCHMARKS.md`.
   - Result over Wi-Fi via the direct link, 90 s: median 18.7 ms, p95 32, p99 48, 0 lost frames, 0 freezes (before display time). Through the mesh router: no lost frames either, but p99 ~100 ms.
   - **Settings that carry over:** H.264 High, CBR 30 Mbit/s, 1056×2304, BT.709 limited signalled; intra-refresh (30 frames), no periodic keyframes; encoder speed-ups (`vendor.qti-ext-enc-low-latency.enable`, `KEY_OPERATING_RATE` max, `KEY_LATENCY` 1, `KEY_LOW_LATENCY`): encode 20.5 → 10.7 ms; paced sending (200 Mbit/s cap); phone Wi-Fi low-latency + high-perf locks; 1 s of resend history; PC: GPU decode (Media Foundation), D3D11 video processor, waitable swap chain with newest frame winning, 1 ms timers.
   - Measured: through the router Wi-Fi pauses 50–300 ms; via the direct link (the phone's Wi-Fi Direct group) the network max is ~50 ms.
   - **Decision (2026-10-28, revised): mirroring never changes the PC's Wi-Fi network.** It uses a cable if there is one, else the router. Joining the phone's group took the PC off its usual Wi-Fi (and the internet), sometimes for nothing (a refused request) or for long after. Lower latency over Wi-Fi needs a link that keeps both (Windows' Wi-Fi Direct API), not a network switch.
   - Tried, no effect: the PC sending a tiny packet every 5 ms to stop its Wi-Fi dozing.
2. **Real-time channel in the core** (~1 week): encrypted UDP datagrams keyed by the pairing certificates, stale-frame dropping, a session handshake, and path selection (cable > hotspot > router). Testable between two desktop processes, no phone needed.
   - [x] Built (2026-10-28): `core/src/realtime/`. Handshake over an existing TLS connection; keys from TLS key export (bound to both certificates); AES-256-GCM per direction with replay window; fragments with NACK recovery (per-fragment tries, resends unpaced, give up after 50 ms), sender pacing that catches up for coarse timers, a complete keyframe supersedes earlier gaps; path selection by pinging every address (cable > wired > hotspot > Wi-Fi, switch only to a better kind or when the current one dies). Tests: `core/tests/realtime.rs`; two processes: `nudge mirror-bench --listen` / `--to <host>` (no flags: both in one process; `--drop P` simulates loss).
   - [x] Wired into `Node` as request kind 11 (`Mirror`), no version bump: older builds just refuse it ("needs an update"), file transfer unaffected. `Node::start_mirror` / `answer_mirror` / `take_mirror` / `stop_mirror` / `mirrors`, events `MirrorAsked` / `MirrorStarted` / `MirrorEnded` (`core/src/node/mirror.rs`).
   - [x] 1 ms Windows timers while a session runs (`app/rust/src/timer.rs`; `nudge mirror-bench` does the same). With 3% loss: p95 16.5 → 6.4 ms. Plus a tail-loss wait that adapts to the sender's pacing (4–30 ms instead of a fixed 30): p95 4.5, p99 10.6 ms.
   - [x] Recovery on *link time* (a silence counts as at most 20 ms), 5 NACK tries, 300 ms wall backstop, 1 s / 64 frames of history: a Wi-Fi pause no longer turns late frames into skipped ones (spike through the router: 27–149 skipped → 0).
   - [ ] Try it between the PC and a second machine or the phone (once the phone side exists).
3. **Session and safety plumbing** (~3–4 days): start/stop, the consent flow on the phone, the "being shared" indicator, paired-only checks. Do it before the features so they never exist without it. Done.
   - [x] In the core, enforced for every feature: paired only; the shared device's user is asked (`ShowMe`) or started it (`ShowYou`); a locked device never shares: it's still asked (the question waits on the lock screen and answering needs an unlock), a yes while still locked is refused, and sharing pauses while it is locked, nothing passing, ending after 1 minute (was 3; `Node::set_screen_locked`, from `LockState.kt` on Android; screen off counts as locked); unclaimed sessions end after 15 s. Tests in `core/src/node.rs` (`mirroring_*`).
   - [x] Android: "wants to see your screen" notification (Allow / Don't allow, shown even with the window open), "Your screen is being shared" ongoing notification with Stop. Windows declines requests to share its own screen (not built yet).
   - [x] Allow opens Android's screen-capture prompt (whole screen preselected, Android 14+) and answers only after it (`MirrorConsentActivity`). "Being shared" is `MirrorService`'s notification (own group, so Android doesn't fold it away), plus Android's own red chip.
4. **Laptop views the phone** (~2–3 weeks): the spike rebuilt on the real channel; native Windows renderer; rotation, resolution changes, reconnect when switching paths. Measure again. Done 2026-10-28 (uncommitted); tested on the S24.
   - [x] Phone: `MirrorService.kt` (MediaProjection → H.264 with the step 1 settings → `Core.mirrorSend` → `app/rust/src/android_mirror.rs` → the session). Started from Allow on "wants to see your screen", or "Show my screen on <PC>" in the phone's device menu.
   - [x] PC: `app/rust/src/mirror/` (the spike's GPU decode and draw, its own window and thread), "Show its screen" in a paired phone's menu; opens by itself when the phone offers. The window and decoder open before the first frame. Logs capture-to-screen every 10 s (`%APPDATA%\Nudge\nudge.log`, "mirror:").
   - [x] Rotation: the phone re-creates the encoder at the new shape, the PC window re-fits (~0.25 s).
   - [x] Path changes: the session outlives its TLS connection breaking, each side sends its addresses every second (`ADDRS`), so a cable pulled out moves it to Wi-Fi and a new network becomes a path; it ends on a clean close, a bye, or 10 s with no path. Test: `core/tests/realtime.rs` (`a_broken_setup_connection_doesnt_end_the_session`).
   - [x] ~~Direct link for Wi-Fi~~: removed 2026-10-28 (see the decision above). `Link::AskDirect` stays in the protocol, unused, for a link that keeps the PC's Wi-Fi.
   - [x] Lock state on the phone (`LockState.kt`) is led by the broadcasts (screen off: locked; user present: unlocked) and refreshed before answering yes: the keyguard alone could stay "locked" after a fingerprint unlock, refusing every request.
   - [x] Measured (app, S24 → this PC): cable, 60 s steady: median 16-19 ms, p95 18-21, p99 20-31, max 34. Wi-Fi via the direct link: median 22-30, p95 29-42, p99 34-47. Before display time.
   - [ ] Left: the wait for the PC display's next refresh (arrival-to-screen p50 drifts 1-8 ms as the phone's 60 fps beats against the monitor; tearing would avoid it), one-off spikes at session start, lower Wi-Fi latency without leaving the PC's network (Windows' Wi-Fi Direct API), Windows doesn't share its own screen yet (step 7).
5. **Laptop controls the phone** (~2 weeks + tuning): Accessibility Service taps, swipes, scroll, Back/Home/Recents first; then typing via `ACTION_SET_TEXT` (a custom IME only if that's not good enough).
   - [x] Core: input messages (`core/src/input.rs`) on session stream 1 as standalone messages (`Session::send_message` / `subscribe`: in order, recovered, never skipped for a keyframe). Tests: `core/tests/realtime.rs` (`input_messages_*`).
   - [x] Phone (built 2026-10-29, not yet tried on the S24): `ControlService.kt` (Accessibility Service: the pointer as one continuing stroke, so taps, long presses and drags work; wheel scrolling as a finger drag lifted without a fling; Back/Home/Recents/shade; typing, Backspace/Delete, arrows, Enter, select all/copy/cut/paste on the focused field), fed by `RemoteControl.kt` (`Core.mirrorInput`). Switch off: the first input shows "Let <PC> control this phone?" leading to Accessibility settings. The PC hears `Status` once it has sent input.
   - [x] PC (built 2026-10-29, not yet tried with the phone): `app/rust/src/mirror/control.rs`. Left button = finger (tap, long press, drag); right = long press (since 2026-11-29); mouse-back = Back, middle = Home, mouse-forward = Recents; wheel and touchpad scroll; typing, Backspace/Delete/Enter/arrows, Ctrl+A/C/X/V; Esc = Back once the phone says control works (else it still closes the window). Positions are fractions of the picture, black bars excluded. The title says when control needs turning on on the phone.
   - [x] Game mode (F2 or the title bar menu): WASD/arrows work a game's on-screen joystick as a second finger (pointer 1) while the mouse taps buttons. Right-drag places the joystick (centre to rim), saved per phone and orientation in `%APPDATA%\Nudge\game-controls.txt`; default low left. The phone plays every held finger in each gesture (`ControlService.kt`), so fingers don't cancel each other.
   - [x] Key buttons (2026-10-31, needs trying on the S24): in game mode any other key can hold a finger on a spot (Space = Shoot), each key its own finger (pointers 2-19; Android plays at most 20 at once), sent the moment the key goes down, so keys, the joystick and the mouse combine. Editor: F3 or "..." > Edit game controls (click to add, press its key; drag to move, scroll to resize, right-click/Delete removes; Esc when done; nothing reaches the phone meanwhile). "Show game controls" draws faint rings and key chips while playing (`chrome.rs`). Button layouts are per phone, app and orientation (`app/rust/src/mirror/game.rs`, `%APPDATA%\Nudge\game-layouts.txt`). Round 2 (2026-10-31, needs trying): the joystick is always the default (low left), not drawn and not placeable (right-drag placement removed: an accidental one shrank it to nothing; right-click does nothing in game mode). Tried and reverted: held fingers reporting like a real finger (a 2 ms stretch in place every 16 ms, for a held Shoot that only acted on the lift): Android cancelled every one of those gestures (150 of 317 in 10 s), and putting the joystick finger back down re-centred FC Mobile's floating joystick, so WASD stopped working. Held Shoot still open. Fixed (2026-10-31, checked on the S24 with a scripted two-finger test and Android's pointer overlay): Android cancels a gesture that starts a new finger at its first moment while others are held ("1 new, 1 continued" in the cancel log), so a key button pressed during WASD movement was lost and the joystick put back down. A new finger now starts 1 ms into the gesture (`ControlService.pump`); stroke order made no difference. This also answers the old open question about mixing new and continued strokes. Redraws (dragging in the editor, held-key highlights) use a copy of the shown frame (`Video::keep`): redrawing the decoder's own sample showed static once it had reused that memory. The phone says which app is in front (`Input::App`, kind 15; `ControlService.findFrontApp`: the focused app window, so the shade or keyboard don't count). Logcat: "control: in front:"; PC log: "mirror: the phone shows".
   - [x] Typing and scrolling (2026-10-29): keys carry Shift/Ctrl: Ctrl+Backspace/Delete delete a word, Ctrl+arrows jump words, Shift selects, Home/End (Ctrl: whole text). Enter sends (one-line field: the keyboard's action; chat box: its Send button, found by name/ID near the field); Shift+Enter is a new line. Touchpad scrolling is a `Pan` (share of the picture, `TOUCHPAD_PX_PER_NOTCH` = 50 window px per 120 units), so the phone's content moves as far as the PC's would; the mouse wheel keeps fixed steps. The device menu says "Stop sharing" on both ends while a session runs (`NudgeApp::mirror_sessions`).
   - [x] Round 2 (2026-10-29, S24 log: PC to phone 2 ms p50, ~10 p95; the lag was the phone playing touches): a new touch starts already moving (the joystick is down and pushed in one gesture, not two), drag stretches at most 8 ms (was 16); phone logs "control: N gestures; input waited ...; played ..." every 10 s (logcat). Touchpad swipe = one finger swipe: no re-grabbing (that turned several pages), at most 40% of the screen, lifted with a 14 dp / 16 ms flick so pagers (home screen, Reels) turn exactly one page. Typing on Android 13+ goes in as a keyboard (`flagInputMethodEditor`, `InputMethod.currentInputConnection`): any field a keyboard can type in (browsers, Flutter, Compose, games); the node way is the fallback. Enter: a Send button within 200 dp of the field wins (its clickable ancestor counts: Instagram labels an icon inside the button), else one-line fields get the keyboard action, multi-line a new line.
   - [x] Latency (2026-10-29): input messages sent 4 times (at once twice, +2 ms, +8 ms): a lost one no longer waits for the next message. Send to arrival, same machine, p95 / max: 0% loss 2.2 / 15 ms; 2% 3.4 / 106 -> 2.2 / 15; 5% 13 / 98 -> 3.1 / 17; 10% 96 / 174 -> 2.3 / 17 (`cargo test --test realtime input_latency -- --ignored --nocapture`). Phone: a finger that doesn't move takes 1 ms (a tap lifts at once, was up to 40 ms), moving stretches at most 16 ms, input threads at display priority. PC: the window wakes on input at once (was up to 2 ms). The phone logs "mirror input:" every 10 s (PC to phone, and to the control service).
   - [x] Window bar (2026-10-30, needs trying): Windows' title bar replaced by our own, Phone Link style (`app/rust/src/mirror/chrome.rs`: Direct2D on the same swap chain, follows the light/dark app theme): Back (the phone's Back), the name, "..." (Game mode, Full screen, Keep on top, Play phone audio on this PC, Stop sharing), minimize / maximize (snap layouts) / close. `WM_NCCALCSIZE` gives the title bar's space to the client; `WM_NCHITTEST` drags and resizes. No microphone item: an Android app can't feed another app's microphone (needs root or system access).
  - [x] Phone audio on the PC (2026-10-30, needs trying): `Input::Audio` (kind 11) from the PC; the phone captures what apps play (`AudioCapture.kt`, AudioPlaybackCapture on the screen-sharing projection, RECORD_AUDIO asked once from a notification) and sends raw PCM on stream 2 (48 kHz stereo, 10 ms frames, ~1.5 Mbit/s); the PC plays it through WASAPI with a 30-120 ms buffer (`app/rust/src/mirror/audio.rs`). The phone's media volume goes to 0 meanwhile and is put back after. Remembered with the window's other settings. Check on the S24: "mirror audio: ... peak N%" in logcat (0% = muting also silenced the capture).
  - [x] Locked phone pauses instead of ending (2026-10-30): `Node::set_screen_locked` pauses sharing sessions (`realtime::Handle::pause`: frames dropped before numbering, nothing received handed on) and sends `Input::Locked` (kind 10); the PC shows "Your phone is locked" over the last picture; unlocking resumes with a keyframe; 1 minute locked ends it (`LOCKED_LIMIT`; was 3). 2026-11-28: the notice is now the last picture dimmed with a small "Locked" chip (the full "Unlock your phone" panel broke the phone-shaped window in landscape); the real lock screen can't be shown: Android 16+ stops every app's capture at the lock. The phone's shape and side buttons are kept per orientation on the PC (`chrome::SCREEN`/`SIDE`), since a locked phone turns upright while the PC still shows the sideways picture. Test: `mirroring_respects_no_and_locks`. Android 16+ stops every app's projection when the phone locks (logcat: "Stopping MediaProjection due to reason: STOP_REASON_KEYGUARD"; only system/companion apps are exempt), so `MirrorService` keeps the session (paused by the core) and on unlock asks again (Android's prompt straight away when Nudge may draw over apps, else a "Keep sharing" notification), sends `Input::Resuming` (kind 12: the PC shows "Allow sharing on your phone"), and carries on in the same session with a new projection; no answer within a minute ends it. The PC's notice comes down with the first picture captured after it.
  - [x] "Already being asked" after a locked request (fixed 2026-10-30): a request while locked left a question open for a minute (swiping the notification away doesn't answer it), and one arriving while the last session was still closing was ignored by `MirrorService`; each blocked every later try. Now the newest request from a device replaces an older one (`ask_to_share`), a locked phone shares as soon as it's unlocked (`MirrorConsentActivity.answerOnUnlock`; the notification stays as a fallback), `MirrorService` starts a request that came while it was closing once it has (`pending`), and the PC ignores repeat presses while one is on its way.
  - [x] Notifications that can't be swiped away while sharing (2026-10-30): Android's screen-share protection, not Nudge. While a projection runs, notifications with sensitive content (e.g. Samsung's screenshot one, with its thumbnail) are hidden and can't be dismissed, and the shade's Clear button goes; others swipe fine (checked over adb, with and without a session). Only a device-wide developer setting lifts it: "Disable screen share protections" (`adb shell settings put global disable_screen_share_protections_for_apps_and_notifications 1`), which also shows sensitive content on the PC. Also: a touch on the phone that cancels the PC's gesture now wins (`ControlService` puts back only fingers the PC worked in the last 300 ms; scrolling ends).
  - [x] The window's "..." settings (game mode, full screen, keep on top, phone audio) are saved as they change and applied when a mirror window opens: `%APPDATA%\Nudge\mirror-window.txt` (`app/rust/src/mirror/settings.rs`; reads the older `mirror-audio.txt`).
  - [x] Seamless start (2026-10-30, needs trying): a paired device's request opens the capture step straight away (`MirrorConsentActivity.answerYes`, needs "display over other apps"; otherwise the old notification). Android's own prompt is skipped only when Nudge holds the `PROJECT_MEDIA` app-op, which only adb can grant: `adb shell appops set io.github.darrenn19.nudge PROJECT_MEDIA allow` (a power-user extra, like cable tethering; store builds can't). Done on the S24.
  - [x] Latency (2026-10-30, needs measuring): the PC tells the phone how big it shows the picture (`Input::View`, kind 13, once the window settles, >12% change) and the phone captures no bigger (fewer pixels to encode and send; before: always 2304 px, scaled down on the PC); the PC presents with tearing allowed where supported (no wait for the next refresh). Zero isn't possible: the phone draws the change (1-2 of its frames), then capture, encode, network, decode and display follow.
  - [ ] Try it on the S24 (incl. a game: does a gesture mixing new and continued strokes work?); measure click-to-screen latency. No pinch yet; Ctrl+V pastes the phone's clipboard, not the PC's. Ideas: a key for a swipe (a shot's direction), mouse buttons as keys.
6. **Connected mode** (~3–4 weeks), cheapest first: file drop and clipboard (both reuse what's built), notifications with reply, recent-media tray, crop drag-out, then phone audio (shares the MediaProjection session).
7. **Phone views and controls the laptop** (~2–3 weeks): same channel, reversed (Windows Graphics Capture + Media Foundation encoder, `SendInput`).
iOS viewing (ReplayKit) moves to the iOS phase.

**Phone-shaped mirror window** (planned 2026-11-28, ~5–6 days): the window is the phone (rounded bezel, nothing around it, desktop showing through) with the title bar as a floating pill above it, like a device simulator. Generic frame, no brand artwork. Steps, each tried on its own:
1. [x] Measure today's window (2026-11-28, `docs/BENCHMARKS.md`): the PC now logs when frames reach the display (DXGI frame statistics, "on screen:" in the "mirror:" lines; `NUDGE_MIRROR_TEARING=0` turns tearing off). The compositor adds ~25 ms (1.5 refreshes at 60 Hz) after `Present`: capture to display ~45 ms on the cable, ~50 over Wi-Fi. Tearing saves nothing, even full screen (never shown directly; why is open: PresentMon needs admin).
2. [x] See-through spike (2026-11-28): `NUDGE_MIRROR_SEE_THROUGH=1` gives the window `WS_EX_NOREDIRECTIONBITMAP` and a composition swap chain (premultiplied alpha) shown through a DirectComposition visual; the back buffer is cleared transparent and the picture drawn with a 24 px margin of desktop around it (`video.rs`, `SEE_THROUGH`). The bar draws premultiplied (opaque on both windows). Measured back to back on the cable: the same as the normal window (present to display ~23 ms median both, capture to display 43-45 vs 40-44), so the frame needn't be a setting for latency. Frame statistics work for composition swap chains too.
3. [x] The phone's shape (2026-11-28, tried on the S24 with `NUDGE_MIRROR_SEE_THROUGH=1`): `Input::Screen` (kind 16: size, four corner radii, up to 8 cut-outs, in the phone's pixels as turned now), sent by `MirrorService.tellShape` at the start and when the display changes (S24: 1080 x 2340, 108 px corners). The PC draws the phone around the picture (`chrome::phone`): soft shadow (rings, 18 DIP), bezel (9 DIP: outer rounded shape minus the screen's, covering the picture's square corners), a lighter rim, camera holes. Android gives a punch-hole as the area it blocks from the edge (S24: 58 x 103 px, its outline too), so a cut-out at an edge about as wide as deep is drawn as a round hole in its middle (`chrome::hole`). No shape (older phone): typical corners. The frame's room is part of the window's extras (`chrome_size`), else the window shrank on each refit (the phone captures no bigger than shown). Rotation: checked, the frame and hole turn with it.
4. [x] Floating pill (2026-11-28, tried on the S24): a solid near-black round pill centred above the phone, icons only, the same size in either orientation (turning only re-centres it): screenshot · record · rotate | ··· | minimize · fit · close (`chrome::paint_pill`, `chrome::pill`; shrinks in a narrow window). Buttons are client clicks (`video::act`); the rest of the strip drags the window. Fit: the phone as tall as the work area, centred; again: back to where it was; a turn while fitted fits again (`video::toggle_fit`, `fit_screen`).
   - Rotate: `Input::Rotate` (kind 17); the phone holds the other orientation with an invisible overlay (`MirrorService.rotate`, needs "display over other apps"; released when the session ends).
   - Rotate per app (2026-11-28, tried on the S24): the turn applies only to the app it was pressed in. `ControlService.checkFront` (window events, plus every 300 ms from `RemoteControl`: Geometry Dash's events don't always come) works out the app in front and whether its screen keeps one orientation (declared `screenOrientation`, aliases followed, else the app's main screen; the home screen counts as upright). Needs `<queries>` for launcher apps and HOME (package visibility). A new app in front: the hold is let go; if one was active and the new app turns freely, it keeps the screen as it is now (exact rotation), so it opens as the screen was; a fixed app turns the phone its way at once. Fixed: `Input::Rotatable(false)` (kind 21) greys the pill's rotate button and the click does nothing. Checked: home → Chrome upright; Chrome turned → Instagram (portrait-only) upright; home → Chrome upright (old choice gone); Geometry Dash landscape by itself; home upright.
   - Turning speed: click → Android turned ~250 ms → new picture +45 ms → window re-fitted +7 ms. The old encoder's last frames (the turned screen squeezed into the old shape) are no longer sent (`MirrorService.retiring`). Left: the window changes shape in one step (a short morph animation would smooth it; TODO "Smoother transitions").
   - Screenshot / recording: `Input::Capture` (kind 18), made on the phone at full size (`MirrorCapture.kt`), kept in its gallery (Pictures/Nudge, Movies/Nudge; before Android 10 Nudge's own folder) and sent to the PC as a normal transfer (lands in Downloads). Screenshot: the capture points at an `ImageReader` at the screen's size for one frame (1080 x 2340 PNG, ~1 s to the PC). Recording: the encoder's own output into an MP4 (`MediaMuxer`), from a keyframe; the capture goes to full size meanwhile; a new encoder (the screen turned) ends a part and starts the next. The phone answers `Input::Recording` (kind 19); the pill shows a red stop icon and the time. Sound (2026-11-28, needs trying): the playback capture (`AudioCapture`, shared with "Play phone audio on this PC") feeds an AAC-LC 48 kHz stereo 160 kbit/s track (`Recorder.audio`), timed on the picture's clock (`System.nanoTime`), added with the video track at the first keyframe; captured wherever the sound plays (headphones too) and never muted for a recording alone. No RECORD_AUDIO yet: a "Record this phone's sound too?" notification, and that recording has no sound. Logcat: "mirror capture: recording of N frames saved (M sound frames)".
   - Round 2 (2026-11-28): the pill sits just above the phone, 2 DIP from the bezel (`PILL_GAP_DIP`; the user's pick: ~7 px gap to the rim at 150%), reaching into the frame's shadow room; turned so the side buttons are on top, it moves up by their depth to keep the same gap above them, and a hovered top-edge button grows only into that gap (2026-11-28). Dragging: the phone's frame (bezel, not the screen or the side buttons) drags the window, like a device simulator (`chrome::on_frame`), as do the pill's empty parts and the strip above it; an empty band under the pill for dragging was tried and dropped (looked odd) ( hit-tested by its own shape, `chrome::on_pill`). "..." opens our own menu drawn inside the window over the phone's screen (`chrome::paint_menu`, `video::menu_items` / `menu_choose` / `menu_input`): black like the pill, compact rows, check marks, shortcuts dimmed, Stop sharing in red; arrows/Enter/Esc; a click elsewhere, a drag or losing focus closes it; nothing reaches the phone while it's open. No "Full screen" in it (F11 still). "Reset size" (2026-11-28, `video::reset_size`): the size it opens at (phone 96% of the work area), centred, "fit" forgotten. Not closed by `WM_SIZE`: the window resizes whenever the phone's picture size changes. The bar-style window keeps Windows' menu.
   - Not done: Back and the phone's name aren't on the pill (the phone's own nav bar, right-click and Esc still go back). Test clicks: post mouse messages without a `WM_MOUSEMOVE` first (its leave-tracking clears the press when the real cursor is elsewhere).
4b. [x] Side buttons (2026-11-28, volume tried on the S24): the phone's real buttons drawn on the frame's edge where they are on the phone (`chrome::side_buttons`), easing out on hover (2.5 → 6 DIP, ~50 ms) and pushed in while pressed. Android can't tell an app where its buttons are, so the phone has a table of known layouts by maker/model (`SideButtons.kt`: Samsung rocker above the side key, Fold/Flip, Pixel power above volume, OnePlus/Nothing volume on the left, Sony, else the common layout), turned to the screen's rotation and sent with the shape (`Input::Buttons`, kind 20, `Core.mirrorButtons`). Clicks send `Key::VolumeUp`/`VolumeDown` (6/7: `AudioManager.adjustStreamVolume` in `RemoteControl`, no Accessibility switch needed, the phone's volume panel shows; held: repeats after 400 ms every 110 ms), `Power` (8, on release: `GLOBAL_ACTION_LOCK_SCREEN`, pauses sharing as a lock does) and `PowerMenu` (9, held 600 ms: `GLOBAL_ACTION_POWER_DIALOG`). Checked: volume 7 → 8 → 7. Power not tried yet (it locks the phone).
   - No action button (the S24 has none; a phone with one would need a table entry and a decision on what it does).
   - S24 positions confirmed right by the user (2026-11-28).
   - Positions for every phone, never by the user dragging (decided 2026-11-28), built 2026-11-28 in `SideButtons.kt`, best first: (1) the system's own data: `config_sfps_sensor_props` (side fingerprint sensor = power key, exact; the S24 has none); (2) the table shipped in the app, `assets/side_buttons.json`, by device code (`Build.DEVICE`), else model prefix; (3) the maker's usual layout. Logcat: "side buttons (maker model, device): table / maker's usual layout / ..., power key from the system". The S24 reads "table".
   - The table holds only the S24 so far. Filling it: `tools/side-buttons/measure.py` measures a straight-on front/back render (bumps on the outline's edges = buttons, shares of the body's height; tests on drawn phones), see its README. Open: where the renders come from. GSMArena refuses direct image downloads (hotlink protection; not worked around), Samsung's newsroom/design pages didn't give a plain S24 render. Needs a decided source (makers' press kits, renders the user supplies, ...) before measuring the most-used few hundred models.
   - Decided (2026-11-28), to do later: makers' press kits. Estimates: per model ~25-40 h for the top ~300 (per maker ~30-60 min to learn its kit, ~3-8 min per model, device codes in bulk from Google Play's supported-devices list); the quick version (~1 h): a table by phone family (Galaxy S, A/M, Z Fold, Z Flip, Pixel 6-7, 8-9, OnePlus, Xiaomi/Redmi, Motorola, Nothing, Sony: one render each, matched by model number pattern), exact per-model entries added later for the most-used. Start by checking `measure.py` on a real S24 render against the confirmed positions.
5. [x] Clicks and dragging (2026-11-28): the window is cut to the phone plus a thin ring (the shadow's room, 8 DIP) and the pill (`SetWindowRgn`, `video::cut_window` from `chrome::region`, redone only when the shapes change; none in full screen or the bar-style window). Clicks anywhere else reach the windows behind (checked with `WindowFromPoint`), and Windows' border rectangle is gone. The shadow fades out inside the ring, so the region's hard edge doesn't show (edges checked zoomed: clean; one window was enough, no second). Hit areas: pill and side buttons click; the pill's empty parts and the bezel drag; the ring resizes (corners diagonally, `chrome::ring_at`), keeping the phone's shape (`keep_aspect`).
6. [ ] (Skipped for now, 2026-11-28: functionality first.) Full screen drops frame and pill (as now). "Phone frame" in "..." (`mirror-window.txt`). The setting exists (2026-11-28): `phone_frame=on` turns the frame on for the installed app (read when a window opens; `NUDGE_MIRROR_SEE_THROUGH=1` still does for test runs); the menu item is still to do. Saving now keeps `hide_keys` too (it was dropped whenever another setting changed).
7. [x] Checked on this PC (2026-11-29): 100-200% scaling, snap, maximize, minimize/restore, full screen, fit, landscape, both themes; delay in `docs/BENCHMARKS.md`. Frame on by default now (`phone_frame=off` in `mirror-window.txt` turns it off).
   - Fixed on the way: scale changes were ignored (`WM_DPICHANGED`, `video::dpi_changed`; a window a small screen squeezed gets its size back, `SQUEEZED`), display changes (`WM_DISPLAYCHANGE`, `keep_on_screen`), and the window crept smaller with every refit (1 px rounding, capped at the phone's reduced picture).
   - Not checked: two real monitors, `keep_on_screen` with a real resolution change.

## Distribution & first run
Goal: anyone can install from a store and be sending files within a minute. No dev tools, no adb, no Developer options for core features.

**Where it ships:** Google Play, F-Droid, GitHub Releases (APK + Windows installer), Microsoft Store (MSIX). Store builds must need nothing else installed (H.264 by default; H.265 only if the PC has it).

**First run (phone):** one guided welcome flow, asking only when needed, each with a one-line reason:
1. Notifications → 2. Camera (QR pairing, only when pairing) → 3. Nearby Wi-Fi devices → 4. Battery exemption → 5. Samsung only: steer to "Never sleeping apps".
Everything else is asked the first time a feature needs it, never up front.

**Core vs. power-user features:**
- Core (no special setup): send/receive, pairing, share sheet, Quick Settings tile, clipboard with a tap, mirroring over Wi-Fi.
- Optional extras (clearly labelled, never in onboarding): cable auto-tethering (Developer options), tap-free clipboard (adb `READ_LOGS`), H.265 (HEVC Video Extensions).
- Permissions a store may reject (`READ_LOGS`, possibly `SYSTEM_ALERT_WINDOW`) go only in a separate build (e.g. GitHub/F-Droid), not the Play build.

**Unavoidable prompts (Android rules):** screen-capture consent every mirroring session; Accessibility switch for controlling the phone (asked when control is first used).

**Windows:** installer/MSIX handles auto-start and firewall rules; no prompts after install. Outside the Store, sign the installer (e.g. Azure Trusted Signing) or users see "unknown publisher" warnings.

**Rule for new features:** if a feature needs a manual setting, a scary warning screen or a dev tool, it's opt-in and asked at first use, not part of setup.

## Working conventions
- Measure before optimizing: every performance change should come with benchmark numbers.
- Keep the core UI-agnostic; platform code only calls the core's public API.



CURRENT FIXES
- Screen sharing reliability on Wi-Fi (plan 2026-11-28): step 0 done, a repeatable bad network (`core/src/realtime/netsim.rs`: bursty loss, bottleneck queue, jitter, stalls; profiles good/medium/poor/bad). `nudge mirror-bench --net all --seconds 30` sends like the phone (intra-refresh, `RateControl`) and prints a table (delay, freezes, stutters, damaged pictures, bitrate); `NUDGE_MIRROR_NETSIM=poor` impairs a real session on the side that runs with it. Baseline in `docs/BENCHMARKS.md`. Found: the rate controller treats random loss as congestion (0.1% loss: 30 → ~20-25 Mbit/s on good Wi-Fi; floor on poor/bad); poor/bad are dominated by given-up frames (damaged 64% / 92% of the time). Next: forward error correction + Wi-Fi QoS marking, then a delay-gradient rate controller; judge each against the baseline (two runs or more).
  - Tried and reverted 2026-11-28 (not good enough to ship; numbers in `docs/BENCHMARKS.md`): FEC (Reed-Solomon parity sized by loss reports), a rate controller that ignores random loss/stalls/jitter, a cautious start, give-up after 2 round trips. Poor Wi-Fi's damaged pictures fell 64% → 10%, but medium traded ~13 ms delay for sharpness and stalls still froze the picture: the link, not the protocol, is the limit. Kept: the simulator and bench.
  - Done 2026-11-29: Wi-Fi QoS marking (`core/src/realtime/qos.rs`): DSCP 40 (video queue) on every real-time packet; Android `IP_TOS`, Windows qWAVE per destination (no admin). `NUDGE_MIRROR_QOS=0` turns it off.
    - Measured on real Wi-Fi under a 160-215 Mbit/s competing transfer, 9 runs each: p99 29 → 23 ms, worst 63 → 45 ms, bitrate 23.5 → 27.3 Mbit/s; typical delay unchanged (`docs/BENCHMARKS.md`).
    - Real-Wi-Fi bench: `mirror-bench` for Android (`cargo build -p nudge-cli --target aarch64-linux-android` with the NDK clang), run from adb with `--listen --reverse --wifi-only`.
  - Direct link that keeps both devices on their Wi-Fi: feasibility test 2026-11-29, **not feasible on the S24 + this PC/home**:
    - The S24 can't hold a second, local-only Wi-Fi connection (`config_wifiMultiStaLocalOnlyConcurrencyEnabled: false`): joining a PC hotspot would drop its home Wi-Fi.
    - Wi-Fi Direct instead. The PC (MediaTek MT7925) hosts a group while staying on its Wi-Fi (`WiFiDirectAdvertisementPublisher`, test program in the session scratchpad, not kept), and the phone sees it. But:
      - joining by name and passphrase is rejected by Windows (assoc status 17);
      - a push-button P2P connect gets as far as provision discovery, then the phone finds "no suitable network": its radio avoids 5785-5825 MHz for Wi-Fi Direct (`CTRL-EVENT-AVOID-FREQ`, likely cellular coexistence), and the PC's group must sit on its home channel (157, 5785 MHz).
      - Windows never raised `ConnectionRequested`.
    - Found on the way: **the phone and PC use different mesh nodes on different channels** (phone `32:5b:99:..:14` ch 60 / 5300 MHz, PC `7a:8d:af:..:b4` ch 157). Every packet crosses the mesh backhaul, which likely explains the router pauses.
  - Screen mirroring on wifi is still laggy when playing games (and for some other stuff too)
  - Cause (log 2026-10-29): a fixed 30 Mbit/s overfills Wi-Fi with busy pictures: round trips 0.4-2 s, the path drops in and out, 150-630 frames given up per session, then keyframe requests make it worse.
  - Fix (needs trying on the phone): the bitrate follows the network (`core/src/realtime/rate.rs`, run by `Core.mirrorRate` from `MirrorService`): 70% when the round trip rises 25 ms above the best or lost-fragment requests pass 15/s, +8% a second when clear, floor 1/8 of the top. Phone log: "mirror rate:".
- Interacting with the mirrored device from the laptop screen doesn't work (clicking, dragging, etc)
  - Cause (log 2026-10-29): the phone answered "needs setup": Nudge's Accessibility switch was off, so it ignored the clicks; the notification asking was easy to miss.
  - Fix: "Allow control" on the "being shared" notification while it's off; the first click opens the switch directly when Nudge may draw over apps; the PC shows a message saying what to do (once per session).
- Typing from the PC lagged and lost keys (fix 2026-10-30, needs trying on the phone)
  - Cause: each Backspace/arrow read the field first (a blocking call into the app); Enter walked the whole window's nodes twice; typing waited behind both on the same thread. The fallback read the field from a stale cache (the service gets no text events), so fast typing overwrote earlier characters.
  - Fix (`ControlService.kt`): editing keys go as key presses through the keyboard connection (the app handles Ctrl/Shift as for a hardware keyboard); one ordered queue, with text that piled up inserted at once; `node.refresh()` in the fallback; Enter searches the field's surroundings first.
- Swipes not smooth (fix 2026-10-30, needs trying): the phone played whatever had queued in a fixed 8 ms, then stood still. Now each stretch lasts as long as the movement took to arrive, less how far behind it is (4-12 ms), through every point. The PC merges moves/touchpad scrolling to one message per 5 ms (was every mouse report, 4 copies each).
- Game mode latency (fix 2026-10-30, needs trying): the PC tells the phone (`Input::Mode`, kind 8); the phone captures at 1600 px long side instead of 2304 (about half the pixels to encode and send).
- Wi-Fi connecting (2026-10-30): not a bug. The phone was on "myvilla1", the PC joins "myhousevilla" (different networks). Windows also drops Wi-Fi while USB tethering is plugged in (its "minimize connections" policy): expected, the cable carries everything.
- Touchpad swipes 1:1 (2026-10-30, needs trying): the PC reads the precision touchpad's raw reports (`app/rust/src/mirror/touchpad.rs`, finger positions in mm from the device's physical units) and sends `Input::Swipe` (kind 9, 1/100 mm); the phone's finger moves the same mm on its screen (`ControlService.onSwipe`, real dpi), no slop jump, lifted with the fingers. Windows' own touchpad scrolling is ignored then. Before: Windows' scaled, accelerated scroll amounts moved the phone's finger up to 13,000 px per swipe. Log: "mirror: touchpad W x H mm".
- Mirror window lag on move/resize/minimize (2026-10-30, needs trying): Windows' modal move/size loop froze the window loop; a timer now steps the player meanwhile (`mirror::step_now`); presenting never blocks (`DXGI_PRESENT_DO_NOT_WAIT`), skipped while minimized. Log: "mirror window: closed in N ms".
- Enter in search bars cleared the text (2026-10-30): the chat-box fallback pressed a labelled "Clear" button. Now that fallback only takes unlabelled buttons, and a Search/Go keyboard action or a field named like a search/address bar runs its keyboard action first.
- Whole-screen changes "loading in" slowly (fix 2026-10-30, needs trying): CBR + intra-refresh gave such a frame only an ordinary frame's bytes, so it came out blocky and sharpened over ~0.5 s. Now a quantizer cap (`QP_MAX` 38, `KEY_VIDEO_QP_I/P_MAX`, Android 12+) sends it sharp as a bigger frame. If the encoder ignores the cap, nothing changes: check on the S24.

- "Play phone audio on this PC" with headphones (fix 2026-10-31, needs trying): the same Bluetooth earbuds (soundcore Liberty 5 Pro, multipoint) were on both. Muting the phone set the earbuds' own volume to 0 (Bluetooth absolute volume), and the phone kept them busy with a silent stream, so the PC's sound never reached them. Now, while the phone plays to headphones (Bluetooth or wired), the sound stays on the phone: no capture, no muting, and it tells the PC (`Input::AudioStays`, kind 14), whose "..." menu shows "Playing on the phone's <name>". Headphones coming or going mid-session switch it over (`PhoneSound.kt`); the speaker's volume goes back once the speaker plays again. Logcat: "mirror audio: stays on the ...".

- Copied images phone → PC not instant (fix 2026-11-13, phone side measured on the S24; PC side needs the new MSIX):
  - Cause: the PC decoded every image, made a bitmap and re-encoded a PNG on the UI thread before setting the clipboard: 4000x3000 JPEG ~780 ms (a 20 MB PNG), screenshot ~60 ms.
  - Fix: delayed rendering (`app/windows/runner/clipboard_image.cpp` `OfferClipboardImage`): the clipboard gets promises, made only when an app pastes (bitmap ~100 ms then); a PNG is offered as is. Offer: ~3 ms photo, 0.5 ms screenshot. The window reads the file itself (`setImageFile`).
  - Phone (S24, Wi-Fi): copy noticed → read 60 ms → 5 MB photo sent 230 ms (30 ms reading); text 66 ms. Logcat "NudgeClip".
- "Allow access to all device logs" asked again and again (fix 2026-11-13): Android 13+ asks once per log reader and keeps the answer 60 s in memory (AOSP LogcatManagerService; nothing persistent), and Nudge's process restarts on every update and when Android frees memory. Now copies are noticed by the Accessibility Service (`CopyHint.kt`: a tap on Copy/Cut, a "Copied" toast, the clipboard preview), switched on once; the log reader only runs while that switch is off. Echoes of a copy just read are ignored for 1.5 s; after a tap, focus is held up to 1.2 s for a copy that lands late.

- Background notification popping up again and again (fix 2026-11-20, needs trying on the S24): the service's "Ready to receive" shared its ID with transfer progress, so every finished send re-posted it (back after being swiped away, shade redrawn), and its channel was stuck at LOW importance (Android keeps a channel's first settings). Now it's posted once on a new MIN channel ("Running in background"; old "ready" and "mirror_spike" channels deleted) and progress has its own ID (`Notifications.PROGRESS_ID`).
- Idle wakeups (2026-11-20): the core's progress loop slept only 250 ms at a time forever; now it waits for a transfer to start (`Shared::transfer_started`). The window's ambient clock stops while the app is hidden (tray, background); progress rings spin only when the amount is unknown.
- Connection panel (2026-11-20, needs trying): Wi-Fi button on the home screen (`app/lib/ui/connection.dart`). This device's Wi-Fi (Android `Device.wifiInfo`, Windows `netsh wlan show interfaces`), the path to a paired device with round trip and spread (`Node::check_link`, 5 timed status exchanges, `core/src/node/check.rs`), file ETAs (measured speed per path, else ~35% of the Wi-Fi link rate; big files include the direct-link switch), screen-sharing delay / tap-to-response / picture quality estimates, and tips (2.4 GHz, weak signal, jitter, cable). Tests: `app/test/connection_test.dart`, `checks_the_link_to_a_paired_device`.

  - Simplified 2026-11-21: path line plus three tiles (files speed / 1 GB time, screen delay, mirroring feel), one tip. The home screen's Wi-Fi icon is green / amber / red (`ConnectionHealth`: checks the send target on start, when it changes, every minute while visible, and after the panel measures; neutral when unreachable).
- Connection panel readings (fix 2026-11-28, needs trying): the screen-sharing tile's colour also depended on jitter, so the same "~30 ms" was green or amber; now each tile is coloured only by the number it shows (rounded, so 35 stays green), steadiness only in the Stability tile. Readings jumped: 5 samples 60 ms apart (the phone's Wi-Fi dozed between them) and spread = slowest - fastest. Now a discarded warm-up exchange, then 15 samples 15 ms apart (`check::SAMPLES`), spread = p90 - p10 (core and panel). Tests: `app/test/connection_test.dart`.
- Mirror: touchpad swipes and the wheel acted wherever the cursor was (2026-11-21, needs trying): the touchpad's raw reports come whenever the window is in front, and the start point was clamped onto the picture. Now a swipe starts only with the cursor over the picture and no other window in the way (`control::cursor_on_picture`), the wheel and right/middle clicks only over the picture (not the black bars). Swipes snappier: PC sends moves every 4 ms (was 5), the phone plays stretches of 3-8 ms (was 4-12), a new touch's first 5 ms (was 8), touchpad swipes ×1.2 (`SWIPE_GAIN`).
- "Play phone audio on this PC" reworked (2026-11-29). Replaces the headphones rule of 2026-10-31 above.
  - Phone (`PhoneSound.kt`): always silent while on. Speaker/wired: media volume 0, kept there. Bluetooth: media is moved to the muted speaker with `MediaRouter2.transferTo` (BLUETOOTH_CONNECT + BLUETOOTH_SCAN, Android 12+, asked at first use). Muted volume saved, put back after a crash.
  - First version used the old `MediaRouter`: undone by other apps' players, 8 moves in 10 s (the "lag"), then the sound stayed on the phone.
  - Order (soundcore multipoint buds): if the PC already streams to them when the phone lets go, they send the PC "play" and Chrome's paused video starts. So the phone moves first, waits for its A2DP stream to stop (`PhoneSound.ready`), then sends sound; the PC closes its output when off or after 0.7 s without sound. Measured with silence on the PC: PC first: Chrome unpaused; phone first: 5 of 5 stayed paused, moved in 60-280 ms, one try each.
  - Volume buttons turn the PC's volume (`Input::Volume`, kind 22; `ControlService` key filter, on only meanwhile; switch off: noticed and put back, so volume down does nothing then).
  - PC (`mirror/audio.rs` `pick`): external output if one is connected and Windows' default is the built-in speakers, and it follows changes while playing. AMD's Bluetooth driver doesn't report BTHENUM/BTHHFENUM: its "Headset" is call sound.
  - Checked on the S24: speaker mute, real volume buttons, the Bluetooth move, PC moving to the buds. A whole session: works (2026-11-29). Logcat: "mirror audio: moved off the".
  - Headphone taps and media keys (2026-11-29): Windows sends them to its current media session, which was Chrome. The mirror window has one of its own while phone audio is on (`mirror/media.rs`, System Media Transport Controls) and passes Play/Pause/Next/Previous to the phone (`Input::Media`, 23; `dispatchMediaKeyEvent`); the phone says whether music plays (`Input::Playing`, 24), since headphones pick play or pause by that. Checked in a real session with media keys: Next, Previous, Pause reach YT Music, Chrome stays paused. Log: "mirror media:" on both.
  - Not covered: ringtones, notifications and alarms still sound on the phone.
- Touchpad swipes (2026-11-29, needs trying): Android reports only a stretch's end to the app, so its length was pure delay: 1 ms now (4 to catch up). S24, scripted swipes, waited + played p50: 2 + 8 -> 0 + 4 ms. Also: touch slop jumped, gain 1.2 -> 1.5, starts after 0.25 mm.
- PC rotate button and auto-rotate together (2026-11-29): the button's hold used to lock auto-rotate out for good. Now `TurnWatch.kt` watches how the phone is held: the button wins however it's held when pressed; holding it another clear way than then (settled 250 ms, at least 250 ms after the button) drops the hold and auto-rotate takes over. Flat, upside down and in between don't count; with auto-rotate off the button's choice stays. Checked on the S24 with fed-in angles. Logcat: "the phone was turned; auto-rotate takes over".
- Right click = long press, pinch to zoom (2026-11-29).
  - Right click (was Back) sends `Input::LongPress` (25): `ControlService.onLongPress` asks the view under it for its long press action (home icons: ~100 ms, no wait); web pages, text, games don't offer one, so a finger is held (500 ms to the menu; lifted 250 ms after, sooner turned it into a tap). One at a time. Game mode: still nothing.
  - Pinch: two touchpad fingers (`control.rs` `PadMove`: pinch once they're 1 mm further apart/closer and that's more than their middle moved), or Ctrl+wheel; `Input::Pinch` (26) carries scale/turn/movement since the start, the phone places the fingers where there's room (`onPinch`; the S24's minimum span is only 100 px, at least 130 dp used).
  - Still Back: Esc, mouse back button.

TODO LIST
- Custom phone share window
- Screenshot/screen recording on phone via sharing
- Orientation flipper
- Immediate error messages
- Sending consistency, times, and "they cancelled" glitch
- "Security" screen hiding fix + notification swipes
- Open file from notification (no need to open app)
- Controlled and better notifications
- Smoother transitions between window resizing and portrait/landscape
- Audio switching with headphones connected

POSSIBLE IDEAS
- Play sound to find device
- Nudge MCP for developing on mobile
- Shared notifications
- Double Screen Recording
- Shared VPN


FUTURE NEEDS
- Logo
- Better Readme + license
- Youtube Vids