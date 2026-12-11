# Nudge

Nudge is a free, open-source app for fast, seamless file transfer between phones and computers — an AirDrop-style experience for people outside the Apple ecosystem. The first target is **Android (Samsung) ↔ Windows**; macOS and iOS come later (plan: `docs/APPLE.md`).

**Docs** (read the relevant one before changing that area):
- `docs/DESIGN.md`: why the architecture is what it is. Read before architectural changes.
- `docs/PROTOCOL.md`: the wire protocol, every message kind.
- `docs/MIRRORING.md`: screen mirroring in full: decisions with dates, what was tried, measurements.
- `docs/SEAMLESS.md`: background running, locked devices, OS integrations in full.
- `docs/FIXES.md`: the fix log: each bug's cause, fix, measurements, what still needs trying. Add new entries there.
- `docs/BENCHMARKS.md`: all measurements. `docs/APPLE.md`: the macOS/iOS plan.

## Goals (in priority order)
1. **Speed** — transfers should be as fast as the hardware allows, for any file size.
2. **Seamless feel** — one tap to send, no accept prompts between paired devices, no choices the app can make itself.
3. **Clean UI** — minimal, calm, native-feeling on each platform.
4. **Private** — no cloud, no accounts, no telemetry. Data goes device to device only.

## Key decisions (don't change without discussion)
- **License:** MIT or Apache-2.0 (permissive — GPL conflicts with the iOS App Store).
- **Core engine in Rust**, shared by every platform (tokio). Networking, crypto, discovery, file handling all live there. Keep it UI-agnostic; platform code only calls its public API.
- **UI:** Flutter + flutter_rust_bridge (one UI codebase); native code where Flutter can't go (services, extensions, the mirror window).
- **Transport:** TLS 1.3 over TCP on the local network (not QUIC: more CPU on phones). Mirroring uses its own encrypted UDP channel.
- **Never route files through a server.**

## Transfer strategy: "start then upgrade"
The app never asks which path to use. Start over the router at once; bring up a direct link (Android hotspot / Wi-Fi Direct) in the background; switch, resuming from the exact byte, if it's ≥20% faster AND saves ≥10 s (`core/src/node/paths.rs`). A data cable (USB tethering) beats both: the phone asks once, steering to Developer options → Default USB configuration → USB tethering (`UsbCable.kt`); a phone's cable is recognised by its driver (`core/src/link.rs`). Estimates come from measured speeds per device pair and path. ETA is information, never a question; "always use router" stays in settings.

## Performance rules
- One continuous stream, 1–4 MB buffers, no chunk-and-ack. Many small files packed into one stream (`core/src/pack.rs`).
- BLAKE3 while streaming, verified on arrival. Byte offsets tracked: interrupted transfers resume.
- Encryption always on (AES-GCM). Don't compress media.
- Android: raw file descriptors, foreground service, battery-optimization exemption. Windows: preallocate.
- Warm the connection when the share sheet opens.
- **Measure before optimizing:** every performance change comes with numbers in `docs/BENCHMARKS.md`.

## Discovery & pairing
- mDNS + UDP broadcast, plus each paired device's last 8 addresses, re-checked every 30 s (`State::known`, `check_up`): networks that block discovery (schools) still work while addresses stay the same. When they change: scan the QR code once. The network is never scanned.
- Pair by QR code, or by typing the six digits shown beside it (SPAKE2, then "Pair with <name>?"; `core/src/pairing.rs`). Paired devices auto-accept.
- Home screen: paired devices only (and open browser pages). Unpaired Nudge devices appear on the Pair screen ("Nearby").
- Device menu: **Disconnect** (hidden and ignored, still paired; `Node::set_connected`) | **Unpair** (forgotten).
- The log (`%APPDATA%\Nudge\nudge.log`, logcat on Android) has `networks now:` and `reach:` lines for diagnosing a device that isn't found.

## Seamless mode (details: `docs/SEAMLESS.md`)
- **The listener and transfer engine run in a background process, never in the UI.** Android: the Rust core in a Kotlin foreground service via JNI (`app/rust/src/android.rs` ↔ `Core.kt`; `Background.kt` handles events with no window; `connectedDevice` type, never `dataSync` for the listener), started at boot. Windows: tray app, auto-start, close hides to tray, Quit in the tray menu.
- Samsung: onboarding steers to **Never sleeping apps**. Doze and sleeping-apps behaviour only shows on a real phone locked overnight, never in emulators.
- Locked: only paired devices may send ("Accept files while locked: Paired / Ask / Never"); private lock-screen notifications; before the first unlock after a reboot: "unlock phone once".
- Integrations built: share sheet + Direct Share, Quick Settings tiles, text selection, "received" notification with Open / Show in folder (`OpenReceivedActivity.kt`), Windows Send to, Win11 right-click (`app/windows/shell`), Share panel, tray drag-and-drop, CLI, `nudge://`.

## Screen mirroring (details: `docs/MIRRORING.md`)
Status: the laptop views and controls the phone (steps 1–5 done; most of step 5 needs trying on the S24). Next: connected mode (step 6), phone views/controls the laptop (step 7).
- **Rules:** paired devices only. Pairing is the consent (decided 2026-10-30); the Pair screen warns to pair only your own devices. Always a visible "being shared" indicator. Never starts from a locked phone; pauses while it's locked (nothing shared), ends after 1 minute locked.
- **Mirroring never changes the PC's Wi-Fi network** (decided 2026-10-28): a cable if there is one, else the router.
- Video: MediaProjection → hardware H.264 (High, CBR with a network-following rate controller `core/src/realtime/rate.rs`, intra-refresh, low-latency flags) → encrypted UDP channel (`core/src/realtime/`, request kind 11) → GPU decode and a native Windows window (`app/rust/src/mirror/`), not a Flutter texture.
- Control: Accessibility Service (`ControlService.kt`) or, opt-in over USB debugging, the shell helper (`ShellHelper.kt`, survives memory kills). Input messages: `core/src/input.rs`.
- The phone-shaped window, side buttons (`SideButtons.kt`, table `assets/side_buttons.json`, measured with `tools/side-buttons`; never placed by the user dragging), pill, rotate, screenshot/record, phone audio, media keys: see `docs/MIRRORING.md`.
- Android limits: a consent prompt per session (skippable only via adb `appops ... PROJECT_MEDIA allow`); Android 16 stops capture at the lock screen; `FLAG_SECURE` content is black.
- Google Play restricts non-accessibility uses of Accessibility Services: expect review friction; sideloaded builds aren't affected.

## Building and testing
- Windows MSIX: `powershell -File app\windows\packaging\package.ps1` (`-Install` registers it on this PC in Developer Mode). Provides the Win11 menu, Share panel, startup task and firewall rules.
- Windows build failing with missing `cpp_client_wrapper/*.cc` (after an Android build): delete `app/.dart_tool/flutter_build` and `app/windows/flutter/ephemeral`, then build again.
- Phone: `powershell -ExecutionPolicy Bypass -File tools\install-phone.ps1 -Setup` builds, installs over what's there, checks it's that build and starts (`-Check` only looks, `-Serial` for two phones). Never uninstalls.
- Tests: `cargo test` in `core/` and `app/rust/`; `flutter test` in `app/`; `python -m unittest discover -s tools/side-buttons`.
- Mirroring bench: `nudge mirror-bench` (`--net all` for the Wi-Fi simulator, `--listen`/`--to` for two machines).
- Testing gotchas: `uiautomator dump` disconnects the Accessibility service for a moment (not during a session). Test clicks in the mirror window: post mouse messages without a `WM_MOUSEMOVE` first.

## Build order
1–6 done: Rust core, Android + Windows shells, seamless mode, multi-file packing, direct link and switching, cable path.
7. **Screen mirroring** ← current (see above).
8. macOS, then iOS (`docs/APPLE.md`). Needs a Mac, an iPhone and an Apple Developer account.

## Windows installer (removed 2026-12-03)
The `NudgeSetup` installer (`app/windows/installer`) was removed; its user and release steps are kept in `docs/INSTALL-WINDOWS.md` for reference. Install on this PC with `package.ps1 -Install`.

## macOS and iOS plan (details: `docs/APPLE.md`)
Goal: all four systems (Android, Windows, macOS, iOS) work with each other, with the same core and protocol. Devices announce **capabilities** in `Hello`, so the UI offers only what a pair can do (no platform checks).
- **macOS ≈ Windows:** menu-bar app, login item, Bonjour, Share extension / Services / Finder menu, instant clipboard, ScreenCaptureKit + VideoToolbox, `CGEvent` control. Ships via Developer ID + notarization (full features); a Mac App Store build would be "lite".
- **iOS is the hard one:** no background listener, can't be controlled (view only), no automatic clipboard. Receiving with the app closed, without a server: (1) open → as Android; (2) **Local Push Connectivity** on the user's chosen Wi-Fi (needs an Apple entitlement, not guaranteed); (3) **waiting offers**: the sender holds the transfer until the iPhone opens Nudge, then resumes. Sending from the share sheet uses a background HTTP upload to the paired PC.
- **New pieces:** capabilities bit set, waiting offers (all platforms), HTTP upload endpoint, a "lite" core for extensions, an AWDL direct link Mac ↔ iPhone.
- **Order:** hardware + request entitlements on day one → core builds on Apple → macOS app → Mac integrations → iOS app (foreground) → waiting offers → iOS share extension → Local Push → iOS controls/widgets → AWDL → Mac mirroring → iOS mirroring → Android viewer / Windows sharing → stores. About 4–5 months; the Mac alone (~6 weeks) is a good first release.
- **Open decisions:** request Local Push (recommended yes); Developer ID first, Mac App Store later (recommended); iOS 18 minimum; waiting offers on every platform or iOS only; build the Apple-only AWDL link.

## Distribution & first run
Goal: install from a store and be sending within a minute. No dev tools, adb or Developer options for core features.
- Ships on Google Play, F-Droid, GitHub Releases (APK + Windows installer), Microsoft Store (MSIX). Store builds need nothing else installed (H.264 by default; H.265 only if the PC has it).
- Phone first run, asking only when needed, each with a one-line reason: Notifications → Camera (only when pairing) → Nearby Wi-Fi devices → Battery exemption → Samsung: "Never sleeping apps". Everything else at first use.
- Core (no setup): send/receive, pairing, share sheet, tile, clipboard with a tap, mirroring over Wi-Fi. Extras (labelled, never in onboarding): cable auto-tethering, tap-free clipboard via adb `READ_LOGS`, H.265, the USB-debugging control helper.
- Permissions a store may reject (`READ_LOGS`, possibly `SYSTEM_ALERT_WINDOW`) only in a separate (GitHub/F-Droid) build.
- Unavoidable prompts: screen-capture consent per mirroring session; the Accessibility switch for control (asked at first use).
- Windows: installer handles auto-start and firewall; sign it outside the Store (e.g. Azure Trusted Signing).
- **Rule:** a feature needing a manual setting, a scary warning or a dev tool is opt-in and asked at first use, not part of setup.

## Platform notes
- Android 10+ blocks background clipboard reads: phone → PC copies are noticed by the Accessibility service (`CopyHint.kt`) or the log reader.
- iOS (later): see `docs/APPLE.md`.

## Open (details and history in `docs/FIXES.md`)
- **Needs trying on the S24:** most of mirroring step 5 (games, mixed strokes, click-to-screen latency), Wi-Fi rate controller, typing/swipe/game-mode fixes, quantizer cap, connection panel readings, the 2026-12-01 shell helper over a day of memory kills and after unplugging, power side key.
- **School Wi-Fi, devices not found:** confirmed 2026-12-04: discovery is blocked and both devices get new addresses every visit. Workaround: scan the QR code once there. A Bluetooth LE address hint (phone advertised its Wi-Fi address, PC listened) was built and removed on 2026-12-10: it doesn't work over school Wi-Fi.
- **Side buttons:** the S24 entry (set by eye) disagrees with Samsung's render by 5–7 mm (`tools/side-buttons/README.md`); check against the phone. 17 phones in the table (Samsung only); Pixel and others need a render source.
- A54: control complaint open (needs its logcat: "control:").
- Wi-Fi mirroring lag: the phone and PC used different mesh nodes/channels (the backhaul likely causes the router pauses); a direct link that keeps both on Wi-Fi isn't feasible on the S24.

## TODO
- Sending consistency, times, and "they cancelled" glitch
- "Security" screen hiding fix + notification swipes
- Controlled and better notifications

## Possible ideas
- Mouse Mode
- Nudge MCP for developing on mobile
- Shared notifications

## Future needs
- Logo
- Better README + license
- YouTube videos
