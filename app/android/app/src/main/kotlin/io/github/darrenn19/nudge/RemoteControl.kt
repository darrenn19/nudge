package io.github.darrenn19.nudge

import android.content.Context
import android.media.AudioManager
import android.os.SystemClock
import android.util.Log
import android.view.KeyEvent
import kotlin.concurrent.thread

/**
 * The PC's input during one mirroring session where this phone shares its
 * screen: read from the session ([Core.mirrorInput]) and handed to
 * [ShellControl] or [ControlService], which carry it out.
 *
 * The PC hears whether control works ([Core.mirrorControlStatus]) once it
 * has sent something (so a PC that doesn't know about control never gets a
 * message it can't read), and again when it changes. If Nudge's
 * Accessibility switch is off, the first input shows a notification that
 * leads there; nothing is carried out until it's on.
 *
 * Wire format: `nudge_core::input` (core/src/input.rs).
 */
class RemoteControl(
    private val context: Context,
    private val session: Long,
    private val device: String?,
    /** Control became possible (true) or stopped being (false). */
    private val onControl: (Boolean) -> Unit,
    /** The PC turned game mode on (true) or off. */
    private val onGame: (Boolean) -> Unit = {},
    /** The PC wants this phone's sound (true), or for it to stay here. */
    private val onAudio: (Boolean) -> Unit = {},
    /** The picture's longer side as the PC shows it, px. */
    private val onView: (Int) -> Unit = {},
    /** The PC's rotate button: turn the screen the other way. */
    private val onRotate: () -> Unit = {},
    /** The PC asks for a screenshot (1), to start (2) or stop (3) recording. */
    private val onCapture: (Int) -> Unit = {},
    /** The app in front keeps one orientation (true) or turns ([ControlService.frontFixed]). */
    private val onFixed: (Boolean) -> Unit = {},
) {
    companion object {
        private const val TAG = "Nudge"
        private const val WAIT_MS = 250

        /** A held pointer with no word for this long is lifted (`input::HOLD_TIMEOUT_MS`). */
        private const val HOLD_TIMEOUT_MS = 1000L

        private const val READY = 1
        private const val NEEDS_SETUP = 2

        /** The `Mode` message and its game-mode flag. */
        private const val MODE = 8
        private const val GAME = 1

        /** The `Audio` message: play this phone's sound on the PC. */
        private const val AUDIO = 11

        /** The `View` message: how big the PC shows the picture. */
        private const val VIEW = 13

        /** The `Rotate` and `Capture` messages (the PC's pill). */
        private const val ROTATE = 17
        private const val CAPTURE = 18

        /** The `Key` message, and the volume buttons' keys. */
        private const val KEY = 3
        private const val VOLUME_UP = 6
        private const val VOLUME_DOWN = 7

        /** The `Media` message: a media button on the PC (its headphones, its keyboard). */
        private const val MEDIA = 23
        private val MEDIA_KEYS = mapOf(
            1 to KeyEvent.KEYCODE_MEDIA_PLAY,
            2 to KeyEvent.KEYCODE_MEDIA_PAUSE,
            3 to KeyEvent.KEYCODE_MEDIA_NEXT,
            4 to KeyEvent.KEYCODE_MEDIA_PREVIOUS,
        )

        /** Media has stopped once nothing played for this long (tracks change with a gap). */
        private const val STOPPED_MS = 600L
    }

    @Volatile
    private var stopped = false

    /** What the PC was last told; 0 until it has sent something. */
    private var told = 0
    private var asked = false

    /** When the app in front was last checked ([ControlService.checkFront]), ns. */
    private var lastFrontCheck = 0L

    /** The app in front the PC was last told about ([Core.mirrorApp]). */
    private var toldApp: ControlService.App? = null

    private val audio = context.getSystemService(AudioManager::class.java)

    /** Whether media plays, as the PC was last told; null: not told (it doesn't play this phone's sound). */
    private var toldPlaying: Boolean? = null
    private var playedAt = 0L
    private var checkedPlaying = 0L

    /** While the PC plays this phone's sound: tells it when media starts or stops. */
    private fun tellPlaying() {
        if (!PhoneSound.active) {
            toldPlaying = null
            return
        }
        val now = SystemClock.uptimeMillis()
        // Asking Android takes a moment: not for every one of a swipe's messages.
        if (now - checkedPlaying < 150) return
        checkedPlaying = now
        val sounding = audio?.isMusicActive == true
        if (sounding) playedAt = now
        val playing = sounding || (toldPlaying == true && now - playedAt < STOPPED_MS)
        if (playing == toldPlaying) return
        toldPlaying = playing
        Core.mirrorPlaying(session, playing)
        Log.i(TAG, "mirror media: ${if (playing) "playing" else "not playing"}")
    }

    private fun mediaButton(button: Int) {
        val key = MEDIA_KEYS[button] ?: return
        if (!PhoneSound.active) return
        Log.i(TAG, "mirror media: ${KeyEvent.keyCodeToString(key)} from the PC")
        runCatching {
            audio?.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, key))
            audio?.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_UP, key))
        }.onFailure { Log.w(TAG, "mirror media", it) }
    }

    fun start() {
        ControlService.watching = true
        thread(name = "nudge-control-in") {
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_DISPLAY)
            try {
                loop()
            } catch (e: Exception) {
                Log.w(TAG, "control: input stopped", e)
            }
            ControlService.watching = false
            ControlService.instance?.onFrontFixed = null
            ControlService.instance?.release()
            if (ShellControl.connected) ShellControl.release()
            Notifications.cancel(context, Notifications.CONTROL_SETUP_ID)
        }
    }

    fun stop() {
        stopped = true
    }

    private val screens = Front(context)

    /** The app in front and whether its screen turns, when only the helper is there to say. */
    private var shellApp: ControlService.App? = null
    private var shellFixed: Boolean? = null

    private fun checkFront() {
        val (pkg, cls) = ShellControl.front() ?: return
        if (pkg == context.packageName) return
        val fixed = screens.fixed(pkg, cls) ?: screens.mainFixed(pkg) ?: false
        if (pkg == shellApp?.id && fixed == shellFixed) return
        if (pkg != shellApp?.id) shellApp = ControlService.App(pkg, screens.label(pkg))
        shellFixed = fixed
        onFixed(fixed)
    }

    private fun loop() {
        var by: ControlTarget? = null
        while (!stopped) {
            val m = Core.mirrorInput(session, WAIT_MS)
            if (m != null && m.isEmpty()) return // the session ended
            val service = ControlService.instance
            // The helper first: it needs no switch, and plays touches as they come.
            val target: ControlTarget? = if (ShellControl.connected) ShellControl else service
            if (target !== by) {
                // Nothing stays held by the one that's no longer used.
                if (by !== service || service != null) runCatching { by?.release() }
                by = target
                Log.i(TAG, "control: by ${if (target === ShellControl) "the helper" else if (target != null) "the accessibility service" else "nothing"}")
            }
            // Whether the app in front may be turned: told at once by the
            // service (an app opening), and checked here (the service
            // turned on mid-session).
            if (service != null && service.onFrontFixed == null) service.onFrontFixed = onFixed
            val now = System.nanoTime()
            if (now - lastFrontCheck > 300_000_000L) {
                lastFrontCheck = now
                if (service != null) android.os.Handler(android.os.Looper.getMainLooper()).post { service.checkFront() }
                else if (target != null) checkFront()
            }
            tellPlaying()
            if (m != null && told == 0) told = -1 // heard from the PC: it can be told now
            if (told != 0) status(target)
            // The PC keeps game controls per app: it hears which is in front.
            val app = if (service != null) service.frontApp else shellApp
            if (told != 0 && app != null && app != toldApp) {
                toldApp = app
                Core.mirrorApp(session, app.id, app.name)
                Log.i(TAG, "control: in front: ${app.name} (${app.id})")
            }
            if (m == null) {
                target?.liftIfQuiet(HOLD_TIMEOUT_MS)
                continue
            }
            // The PC's mode is about the picture: it counts with control off too.
            if (m[0].toInt() == MODE) {
                if (m.size >= 2) onGame(m[1].toInt() and GAME != 0)
                continue
            }
            if (m[0].toInt() == AUDIO) {
                if (m.size >= 2) onAudio(m[1].toInt() != 0)
                continue
            }
            if (m[0].toInt() == MEDIA) {
                if (m.size >= 2) mediaButton(m[1].toInt())
                continue
            }
            if (m[0].toInt() == VIEW) {
                if (m.size >= 3) onView(((m[1].toInt() and 0xFF) shl 8) or (m[2].toInt() and 0xFF))
                continue
            }
            // The pill's buttons: about the screen, not control (no switch needed).
            if (m[0].toInt() == ROTATE) {
                onRotate()
                continue
            }
            if (m[0].toInt() == CAPTURE) {
                if (m.size >= 2) onCapture(m[1].toInt())
                continue
            }
            // The volume buttons: any app may change the volume (no switch
            // needed); Android shows its volume panel.
            if (m[0].toInt() == KEY && m.size >= 2 && (m[1].toInt() == VOLUME_UP || m[1].toInt() == VOLUME_DOWN)) {
                // The PC plays the sound: it's the PC's volume.
                if (PhoneSound.active) {
                    PhoneSound.step(if (m[1].toInt() == VOLUME_UP) 1 else -1)
                    continue
                }
                val audio = context.getSystemService(android.media.AudioManager::class.java)
                val way = if (m[1].toInt() == VOLUME_UP) android.media.AudioManager.ADJUST_RAISE else android.media.AudioManager.ADJUST_LOWER
                runCatching { audio?.adjustStreamVolume(android.media.AudioManager.STREAM_MUSIC, way, android.media.AudioManager.FLAG_SHOW_UI) }
                continue
            }
            if (target == null) {
                askToTurnOn()
                continue
            }
            handle(target, m)
        }
    }

    private fun status(target: ControlTarget?) {
        val now = if (target != null) READY else NEEDS_SETUP
        if (now == told) return
        told = now
        Core.mirrorControlStatus(session, now)
        if (now == READY) Notifications.cancel(context, Notifications.CONTROL_SETUP_ID)
        onControl(now == READY)
    }

    /** Once per session: the switch is off, and the PC is trying to control the phone. */
    private fun askToTurnOn() {
        if (asked) return
        asked = true
        Log.i(TAG, "control: the PC wants control; Accessibility switch is ${if (ControlService.stuck(context)) "on, but Android hasn't connected it" else "off"}")
        Notifications.notify(context, Notifications.CONTROL_SETUP_ID, Notifications.controlSetup(context, device))
        // Straight to the switch where Android allows it (Nudge may draw over
        // other apps, which lets it open a screen from the background).
        if (android.provider.Settings.canDrawOverlays(context)) {
            runCatching {
                context.startActivity(ControlService.settingsIntent(context).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))
            }
        }
    }

    private fun handle(s: ControlTarget, m: ByteArray) {
        fun u16(i: Int) = ((m[i].toInt() and 0xFF) shl 8) or (m[i + 1].toInt() and 0xFF)
        fun s16(i: Int) = u16(i).toShort().toInt()
        fun frac(v: Int) = v / 65535f
        when (m[0].toInt()) {
            1 -> if (m.size >= 7) s.touch(m[2].toInt() and 0xFF, m[1].toInt(), frac(u16(3)), frac(u16(5)))
            2 -> if (m.size >= 9) s.scroll(frac(u16(1)), frac(u16(3)), s16(5), s16(7))
            3 -> if (m.size >= 2) s.key(m[1].toInt() and 0xFF, if (m.size >= 3) m[2].toInt() and 0xFF else 0)
            4 -> s.text(String(m, 1, m.size - 1, Charsets.UTF_8))
            6 -> if (m.size >= 9) s.pan(frac(u16(1)), frac(u16(3)), s16(5) / 32767f, s16(7) / 32767f)
            7 -> s.panEnd()
            25 -> if (m.size >= 5) s.longPress(frac(u16(1)), frac(u16(3)))
            26 -> if (m.size >= 13) s.pinch(frac(u16(1)), frac(u16(3)), u16(5) / 1000f, s16(7) / 1000f, s16(9) / 100f, s16(11) / 100f)
            9 -> if (m.size >= 9) s.swipe(frac(u16(1)), frac(u16(3)), s16(5) / 100f, s16(7) / 100f)
        }
    }
}
