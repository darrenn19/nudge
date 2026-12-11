# Nudge on macOS and iOS: plan

Goal: every Nudge feature on Mac and iPhone wherever the OS allows it, and
any two of the four systems (Android, Windows, macOS, iOS) working together
as well as Android and Windows do today. Where an Apple rule makes something
impossible, there's a planned alternative, and the UI only offers what a
pair of devices can actually do.

Written 2026-12-03, before any Apple hardware. Items marked **(verify)**
are API behaviour to confirm on a real device first.

---

## 1. Principles

1. **One protocol, one core.** Nothing Apple-specific goes into the wire
   protocol beyond new optional messages. A Mac is a desktop like Windows; an
   iPhone is a phone like Android. Older builds keep working with newer ones.
2. **Devices say what they can do.** Each device sends its *capabilities* (a
   new `Hello` field, below), so the menus only offer what makes sense ("Control
   this iPhone" never appears, "Show its screen" does).
3. **No server, still.** iOS can't keep a listener running in the background,
   so the usual fix is push notifications through Apple's servers. Nudge
   doesn't do that. It uses three things that need no server: Local Push
   Connectivity, offers that wait on the sender, and system-managed
   background transfers.
4. **The core runs where the work is.** On Android the core lives in the
   foreground service, not the UI. On Apple platforms it lives in whichever
   process does the work: the app, the share extension, the broadcast
   extension or the network extension. That needs a small "lite" mode (§5.2).
5. **Same rules as now:** paired devices only, no accept prompts between
   them, speed first, measure before optimising.

---

## 2. What each platform allows

### macOS: close to Windows
| Area | How | Notes |
|---|---|---|
| Background process | Menu-bar app (`LSUIElement`), login item via `SMAppService` | Same rule as Windows: closing the window hides it |
| Discovery | mDNS (Bonjour, native) + UDP broadcast | Local Network permission prompt (macOS 15+), once |
| Firewall | Application firewall prompt on first listen | Developer ID builds; signed apps can be pre-allowed by the user |
| Send from anywhere | Finder **Share** extension, **Services** menu ("Send with Nudge"), drag onto the menu-bar icon, global hotkey (`RegisterEventHotKey`), `nudge` CLI, `nudge://` URL scheme | Finder Sync extension can add a top-level right-click item |
| Clipboard | `NSPasteboard.changeCount` polling (cheap); full read/write in background | Instant clipboard both ways, no tricks needed |
| Notifications | `UNUserNotificationCenter`, actions: Open / Show in Finder / Accept / Decline | |
| Received files | `~/Downloads`; preallocate with `fcntl(F_PREALLOCATE)` | |
| Screen capture (others view the Mac) | ScreenCaptureKit → VideoToolbox H.264 (low-latency mode) | Screen Recording permission, once (plus macOS 15's monthly reminder) |
| Input (others control the Mac) | `CGEvent` posting | Accessibility permission, once; can't reach the login window |
| Viewing others | VideoToolbox decode → Metal layer (`CAMetalLayer`, `displaySyncEnabled = false`) | Native window, like Windows' D3D11 one |
| Direct link to Android | Join the phone's Wi-Fi Direct group or hotspot as ordinary Wi-Fi (CoreWLAN `associate`) | Changes the Mac's network: big file transfers only, never mirroring (the 2026-10-28 rule) |
| Direct link to iPhone | **AWDL** through Network.framework (`includePeerToPeer`) | AirDrop's own link: fast, keeps both devices on their Wi-Fi |
| Cable to Android | USB tethering works only when the phone uses **NCM** (macOS has no RNDIS driver) | (verify) which Samsung models use NCM; Pixels do |
| Cable to iPhone | Personal Hotspot over USB shows up as a network | Needs a carrier plan that allows hotspot; the app can't turn it on |

**Distribution:** Developer ID + notarization (direct download, GitHub
Releases, Homebrew). Remote control needs Accessibility, and joining Wi-Fi
needs CoreWLAN outside the sandbox. Both are awkward or blocked in the Mac App
Store, so the store build, if any, is a "lite" one without control and the
direct link.

### iOS: the hard one
| Area | What's possible | Nudge's answer |
|---|---|---|
| Background listener | **None.** Suspended apps can't hold sockets | Receiving: §3. Sending: background URLSession, §4.3 |
| Wake without a server | **Local Push Connectivity** (`NEAppPushProvider`): a network extension that iOS keeps running *on chosen Wi-Fi networks*, holding a connection to a local server | The paired PC/Mac (or Android) *is* the local server. Needs an Apple-granted entitlement (verify approval) |
| Discovery | Bonjour (declare `_nudge._tcp` in `NSBonjourServices`); Local Network prompt | UDP broadcast needs the **multicast entitlement** (request from Apple). Until then: Bonjour + known addresses |
| Share sheet | Share extension (~120 MB memory, short life) | Copies or links the files into the app group and starts a background upload (§4.3). Never runs Flutter |
| Direct share targets | `INSendMessageIntent` donations show paired devices in the share sheet's top row | Same idea as Android's Direct Share |
| Quick actions | Control Center controls (iOS 18+), Action button, Lock Screen widgets, Shortcuts/App Intents ("Send latest screenshot", "Send clipboard") | App Intents can run without opening the app (`openAppWhenRun = false`) for a short while |
| Clipboard out | Reading another app's copy prompts "Allow Paste", except through `UIPasteControl` or a Shortcut | "Send clipboard" control/shortcut/widget; in-app paste button |
| Clipboard in | Writing to the pasteboard while suspended: no | A notification "Copied from Laptop", applied when tapped or when Nudge opens |
| Received files | App container, shown in the Files app (`UIFileSharingEnabled`, `LSSupportsOpeningDocumentsInPlace`) | "Save to Photos" for media (asks for add-only Photos access) |
| Screen sharing (others view the iPhone) | ReplayKit **Broadcast Upload Extension** (50 MB memory). Started from the system picker every session | Encode in the extension with VideoToolbox, send over the real-time channel. App audio comes with it |
| Being controlled | **Impossible** (no input injection for apps) | Capability says no; the window shows "view only" |
| Viewing / controlling others | Full: decode with VideoToolbox, touches become `Input` messages | iPhone controls Android, Windows and Mac |
| Direct link | Can't host a hotspot. Can join Android's hotspot (`NEHotspotConfiguration`, system prompt) | Prompt the first time only for a saved config (verify). Big transfers only |
| Direct link to Mac | AWDL via Network.framework | Best Apple-to-Apple path |
| Cable | Personal Hotspot over USB only | Detected like any network if it's on |
| Locked | Data protection: write files with `completeUntilFirstUserAuthentication` | Before first unlock after a restart: "Unlock your iPhone once", same as Android |

---

## 3. Receiving on an iPhone (the central problem)

Sending is the easy direction for iPhones. Receiving is where they fall
behind Android. Three layers, best first:

1. **Nudge is open** (or opened in the last ~30 s, using
   `beginBackgroundTask`): exactly like Android. The listener is up and offers
   are accepted at once.
2. **Local Push Connectivity, on the user's own Wi-Fi networks.** iOS runs
   Nudge's `NEAppPushProvider` extension while the phone is on one of the
   networks the user picked ("Home", "Work"), even when Nudge is closed. The
   extension keeps one TLS connection to each paired computer, so the PC knows
   the iPhone is reachable. When a file arrives it posts a notification:
   "Laptop wants to send photo.jpg". Tapping it opens Nudge, which receives at
   full speed. Small things (clipboard text, files under a few MB) can be
   received inside the extension itself and shown as "Received" straight away
   (verify the extension's memory and time limits).
   - Needs the `app-push-provider` entitlement. Apple grants it for
     "restricted networks" apps; a no-cloud file-transfer app is a reasonable
     case, but **approval isn't guaranteed**.
   - On other networks (school, café) iOS doesn't run it. Layer 3 covers that.
3. **Offers that wait** (new, helps Android too). The sender keeps the offer
   with "Waiting for iPhone: opens when Nudge is opened there", and checks the
   iPhone's last addresses whenever it reappears. When the iPhone opens Nudge
   (or wakes it via layer 2), the transfer starts by itself and resumes from
   the exact byte, as now. Nothing goes through a server.

The **"pull" direction** works within these limits. An iPhone user opening
Nudge sees what's waiting for them on paired devices and takes it in one
tap.

---

## 4. Changes to the core and protocol

### 4.1 Capabilities in `Hello` (kind 14)
Add an optional bit set after the existing fields (older builds stop reading
before it):

| Bit | Meaning |
|---|---|
| `RECEIVES_IN_BACKGROUND` | Android, Windows, macOS: yes. iOS: only with layer 2 active |
| `CAN_SHARE_SCREEN` | all four |
| `CAN_BE_CONTROLLED` | Android (with Accessibility or the shell helper), Windows, macOS (with Accessibility). iOS: never |
| `CAN_CONTROL` | all four |
| `CLIPBOARD_AUTO_IN` / `CLIPBOARD_AUTO_OUT` | iOS: neither |
| `PHONE_AUDIO` | Android 10+, iOS (ReplayKit app audio) |
| `HOSTS_DIRECT_LINK` | Android only |
| `AWDL` | macOS, iOS |
| `HTTP_UPLOAD` | the endpoint in 4.3 |

The UI asks these (via `DiscoveredPeer`) instead of checking `platform ==
"android"`. Grep for platform checks in `app/lib` and `app/rust/src/mirror`
and replace each one with a capability check.

### 4.2 Waiting offers
`Node` keeps an outgoing offer that couldn't connect (unreachable, or the
peer says `Suspended`) in a queue, persisted to `waiting.txt`. It re-sends
when the peer is reached (`mark_reached`) or discovered. The UI shows them
as "Waiting for <device>" with a Cancel. They expire after 24 h. Tests
alongside `mirroring_*` in `core/src/node.rs`.

### 4.3 Authenticated HTTP upload endpoint (for iOS background sends)
iOS's background `URLSession` keeps uploading after the app or share
extension is gone, but it only speaks HTTP(S). The core already serves HTTP
for browser sharing (`core/src/node/web.rs`). Add `PUT /v1/upload/<offer-id>`:
- over the same TLS listener, with the **pairing certificate as the client
  certificate** (URLSession supports client certificates through its
  delegate, which iOS wakes the app to answer: verify in background sessions;
  fallback is a per-pair upload token derived from the pairing secret);
- `Content-Range` for resume, BLAKE3 in a trailer header, the same
  `Offer` metadata as a header block;
- lands in the same receive path as kind 1.

The receiving PC doesn't care whether a file came over kind 1 or HTTP.

### 4.4 Lite mode for extensions
Share (120 MB), broadcast (50 MB) and network (~15–50 MB) extensions can't
run the full node. Add `nudge_core::lite`: a single-threaded tokio runtime,
1 MB buffers, no discovery loop, no path upgrades; it connects to one known
peer by fingerprint and addresses read from the app group. Build it as its
own static library to keep the extensions small.

### 4.5 Bindings
- **App:** flutter_rust_bridge as today (macOS and iOS are supported
  targets).
- **Extensions and native helpers:** a new crate `apple/` (like
  `app/rust/src/android.rs`) exposing a small C ABI, wrapped in Swift by
  UniFFI: `lite_send`, `lite_receive_small`, `mirror_send_frame`,
  `push_provider_run`.
- Targets: `aarch64-apple-darwin`, `x86_64-apple-darwin` (universal),
  `aarch64-apple-ios`, `aarch64-apple-ios-sim`.

### 4.6 Paths
- Add an AWDL path kind (`LinkKind::PeerToPeer`), ranked after cable and
  before Wi-Fi. Only Apple-to-Apple. Network.framework's peer-to-peer
  listener runs on the Swift side; the core gets a socket handed over (a
  file descriptor), like Android's hotspot path.
- `Link::AskDirect` (unused today) gets a meaning for Apple pairs: "bring up
  AWDL".
- Speed history per pair and path works unchanged.

---

## 5. Screen mirroring between any two

Who can **view** whom: anyone can view anyone (after the screen's own
consent rules). Who can **control** whom:

| Viewer → shared | Android | Windows | macOS | iOS |
|---|---|---|---|---|
| **Android** | view + control | view + control | view + control | view only |
| **Windows** | view + control (built) | view + control | view + control | view only |
| **macOS** | view + control | view + control | view + control | view only |
| **iOS** | view + control | view + control | view + control | view only |

Pieces to build (each once, used by every pair):

| Piece | Android | Windows | macOS | iOS |
|---|---|---|---|---|
| Capture + encode | built (MediaProjection, MediaCodec) | mirroring step 7 (Windows Graphics Capture + Media Foundation) | ScreenCaptureKit + VideoToolbox | ReplayKit extension + VideoToolbox |
| Decode + show | **new** (MediaCodec → SurfaceView, own Activity) | built (D3D11) | VideoToolbox → Metal | VideoToolbox → Metal |
| Inject input | built (Accessibility, shell helper) | `SendInput` (step 7) | `CGEvent` | none |
| Send input | built (mouse, touchpad, keys) | built | port `control.rs` (NSEvent) | touches, keyboard |
| Audio out | built (AudioPlaybackCapture) | WASAPI loopback | ScreenCaptureKit audio | ReplayKit `audioApp` |
| Phone-shaped window | built | built | port `chrome.rs` drawing to Core Animation / Metal | n/a (full screen) |

**Encoder settings carry over.** H.264 High, CBR with the network-following
rate controller (`core/src/realtime/rate.rs`), intra-refresh, low-latency
flags. VideoToolbox has `kVTCompressionPropertyKey_RealTime`,
`PrioritizeEncodingSpeedOverQuality` and `MaxFrameDelayCount = 0`. Measure
against the Android numbers in `docs/BENCHMARKS.md`.

**iPhone side buttons:** Apple publishes exact button positions in its
*Accessory Design Guidelines* (dimensioned drawings per model). That's a
better source than renders: add an `iphone` section to
`side_buttons.json`, keyed by `hw.machine` ("iPhone16,1"). The PC draws the
buttons, but clicking them does nothing (no control).

---

## 6. Every feature, every pair

✅ works fully · 🟡 works with a limit (noted) · ❌ not possible

| Feature | Android | Windows | macOS | iOS |
|---|---|---|---|---|
| Discovery, QR / six-digit / nearby pairing | ✅ | ✅ | ✅ | ✅ (camera; Local Network prompt) |
| Send files and folders, resume, BLAKE3 | ✅ | ✅ | ✅ | ✅ |
| Receive with the app closed | ✅ | ✅ | ✅ | 🟡 §3 (Local Push on chosen Wi-Fi, else waiting offers) |
| Receive while locked | ✅ | ✅ | ✅ (locked session) | 🟡 only via the push extension, small items |
| No accept prompt between paired devices | ✅ | ✅ | ✅ | ✅ when open; a tap on the notification otherwise |
| Start then upgrade (direct link) | ✅ hosts | ✅ joins | 🟡 joins Android; AWDL with iPhone | 🟡 joins Android (prompt); AWDL with Mac |
| Cable | ✅ tethering | ✅ | 🟡 NCM phones only | 🟡 Personal Hotspot over USB |
| Share sheet / Send to / right-click | ✅ | ✅ | ✅ Share ext., Services, Finder Sync | ✅ Share ext. |
| Devices in the share sheet's top row | ✅ | ❌ (no such thing) | ✅ (share menu recents) | ✅ intents |
| Tray / menu-bar icon, drag onto it | – | ✅ | ✅ | – |
| Quick tile / Control Center control | ✅ | – | ✅ (Control Center, macOS 26) (verify) | ✅ iOS 18+ |
| Send latest screenshot | ✅ | ✅ | ✅ | ✅ (Shortcut / control; Photos access) |
| Clipboard out, automatic | ✅ (Accessibility trick) | ✅ | ✅ | ❌ → one tap (control/Shortcut) |
| Clipboard in, automatic | ✅ | ✅ | ✅ | 🟡 applied when tapped or opened |
| Received notification with Open | ✅ | ✅ | ✅ | ✅ (opens Quick Look in Nudge) |
| Browser sharing (web page) | ✅ | ✅ | ✅ | 🟡 while open |
| Connection panel | ✅ | ✅ | ✅ (CoreWLAN RSSI/rate) | 🟡 no Wi-Fi details from iOS |
| Share screen | ✅ | step 7 | ✅ | ✅ (picker each time) |
| Be controlled | ✅ | step 7 | ✅ | ❌ |
| View / control others | step 7 viewer | ✅ | ✅ | ✅ |
| Phone audio to viewer | ✅ | ✅ | ✅ | ✅ |
| Screenshot / record from the window | ✅ | ✅ | ✅ | 🟡 the viewer records what it shows |
| Pull from laptop (locked phone) | ✅ opt-in | – | – | ❌ (nothing runs to answer) |
| Activity / history | ✅ | ✅ | ✅ | ✅ |

---

## 7. UI

- **Flutter stays the UI** for the app on all four. It runs on macOS and
  iOS today, and `tray_manager` and `local_notifier` have macOS support (verify
  `local_notifier`'s actions on macOS; otherwise a small Swift plugin).
- **Native where Flutter can't go:** share, broadcast and network
  extensions, Control Center controls, widgets, App Intents (Swift/SwiftUI,
  tiny, no Flutter engine), plus the Metal mirror window on macOS (like
  Windows' native window).
- Platform feel: Cupertino widgets are already used; on macOS use the window
  material via `macos_window_utils` (or similar) and a unified toolbar.
- **Settings:** the same three-level layout as the new Android/Windows one
  (main / Permissions / Advanced). On iOS, Permissions lists Local Network,
  Notifications, Photos, Camera, and "Home networks" for Local Push.

---

## 8. Build order

Each step ends with tests between the new platform and both Android and
Windows. Effort assumes one person.

| # | Step | Effort | Done when |
|---|---|---|---|
| 0 | Hardware and accounts: Apple-silicon Mac, iPhone (iOS 18+), Apple Developer Program; **request** the multicast and Local Push entitlements on day one (approval takes weeks) | 1 day + waiting | Signed hello-world on both |
| 1 | Core builds for macOS and iOS; `cargo test` on macOS; capabilities in `Hello` (4.1), UI switched to capability checks | 3–4 days | Windows ↔ Android unchanged, tests green |
| 2 | **macOS app**: Flutter shell, menu bar, login item, discovery, pairing, send/receive, notifications, Downloads, preallocation | 1–1.5 weeks | Mac ↔ Windows and Mac ↔ Android transfers at full speed (benchmarked) |
| 3 | macOS integrations: Share extension, Services, Finder Sync menu, drag to menu bar, hotkey, CLI, URL scheme, instant clipboard | 1 week | |
| 4 | **iOS app (foreground)**: shell, pairing, send/receive while open, Files app integration, Save to Photos | 1–1.5 weeks | iPhone ↔ all three, open |
| 5 | Waiting offers (4.2), in the core: helps every platform | 3 days | Send to a closed iPhone, open it, it arrives |
| 6 | iOS share extension + HTTP upload (4.3, 4.4) + Direct Share intents | 1.5 weeks | Share a 2 GB video from Photos, close everything, it arrives |
| 7 | iOS Local Push provider (§3) | 1 week (if the entitlement is granted) | iPhone closed on home Wi-Fi: notification within 2 s of sending |
| 8 | iOS controls, widgets, App Intents (send latest screenshot, send clipboard), clipboard-in notification | 1 week | |
| 9 | AWDL path Mac ↔ iPhone (4.6) | 1 week | Measured faster than the router |
| 10 | Mirroring: Mac viewer (Metal) + Mac shares and is controlled (ScreenCaptureKit, CGEvent) | 2–3 weeks | Mac ↔ Windows, Mac ↔ Android both ways; latency in BENCHMARKS |
| 11 | Mirroring: iOS viewer + controller; iPhone shares (ReplayKit extension) | 2–3 weeks | iPhone ↔ every platform |
| 12 | Android viewer + Windows sharing (the existing mirroring step 7) | 2–3 weeks | The full grid in §5 |
| 13 | Polish and stores: notarization, App Store review (Local Network and Photos wording), side-button tables for iPhones, onboarding per platform | 1–2 weeks | |

Rough total: **4–5 months** full time. The Mac part (steps 1–3, 10) alone
is about 6 weeks and makes a good first release.

---

## 9. Test matrix

Six pairs (A–W, A–M, A–I, W–M, W–I, M–I), each run in **both directions**:
- pair (QR, digits, nearby), unpair, disconnect;
- 1 photo, 1 GB video, 1,000 small files, a folder with an empty folder;
- pull the network mid-transfer: it resumes from the byte;
- receiver closed / locked / asleep (iOS: each §3 layer separately);
- clipboard text and image;
- mirroring view, control (where the grid says so), audio, rotate, lock;
- on a network that blocks discovery (the school Wi-Fi): known addresses,
  then QR re-scan.

Keep a checked-in `docs/PAIRS.md` with the last result and date for each
cell, so regressions show.

---

## 10. Decisions for you

1. **Local Push Connectivity:** request the entitlement and build §3 layer 2
   around it, accepting that Apple may refuse? (Recommended: yes. Layer 3
   works without it.)
2. **macOS channel:** Developer ID direct download first (full features), Mac
   App Store later as a lite build? (Recommended.)
3. **iOS minimum:** iOS 18 (Control Center controls, current App Intents).
   iOS 17 would add about 10% of devices for a lot of `if #available`.
4. **Waiting offers** change today's behaviour on Android/Windows too (a send
   to an absent device waits instead of failing). Keep it, or iOS only?
5. **The Mac/iPhone AWDL link** is Apple-only. It's worth it (AirDrop-class
   speed without leaving Wi-Fi), but it's a path the Windows/Android world
   never gets.
