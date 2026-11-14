package io.github.darrenn19.nudge

import android.Manifest
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.PixelFormat
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.WindowManager

/**
 * Sends what's copied on the phone to your other devices the moment it's
 * copied, with Nudge in the background.
 *
 * Android (10+) lets only the app in front read the clipboard, and doesn't
 * even tell background apps it changed. So:
 *  - Noticing, best: Nudge's Accessibility Service (the one that lets a PC
 *    control the phone) sees a tap on "Copy", a "Copied" toast... (see
 *    [CopyHint]). Its switch stays on through restarts and updates, so it's
 *    set up once.
 *  - Noticing, otherwise: Android logs "Denying clipboard access to <app>"
 *    each time it skips telling us about a change. Reading the log needs
 *    READ_LOGS (granted from a computer, once), and since Android 13 a
 *    one-time "Allow access to all device logs?" each time the reader
 *    starts, which is every time Nudge's process does (an update, Android
 *    freeing memory). Android keeps no lasting answer: in AOSP's
 *    LogcatManagerService approvals live 60 s, in memory. So the log is only
 *    used while the Accessibility switch is off.
 *  - Reading: a 1-pixel invisible window takes focus for a moment (needs
 *    "Appear on top"); while it has focus, the clipboard can be read.
 *
 * Without these this does nothing, and the notification's "Send clipboard"
 * button and opening Nudge still work.
 */
object ClipWatch {
    private val main = Handler(Looper.getMainLooper())
    @Volatile private var reader: Thread? = null

    /** Changes Nudge made itself (text from another device) aren't sent back. */
    @Volatile private var quietUntil = 0L

    private var grabbing: View? = null

    /** Registering is what makes Android log the denial we watch for. */
    private val listener = ClipboardManager.OnPrimaryClipChangedListener { }

    fun canDrawOverlay(context: Context) = Settings.canDrawOverlays(context)

    fun canReadLogs(context: Context) =
        context.checkSelfPermission(Manifest.permission.READ_LOGS) == PackageManager.PERMISSION_GRANTED

    /**
     * Nudge's Accessibility switch is on (it may not be connected yet, just
     * after Nudge starts): copies are noticed through it.
     */
    fun accessibilityEnabled(context: Context): Boolean {
        val enabled = Settings.Secure.getString(
            context.contentResolver,
            Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
        ) ?: return false
        val me = ComponentName(context, ControlService::class.java)
        return enabled.split(':').any { ComponentName.unflattenFromString(it) == me }
    }

    /** Copies made on this phone are noticed and sent with Nudge in the background. */
    fun running(context: Context) = canDrawOverlay(context) &&
        (accessibilityEnabled(context) || reader?.isAlive == true && allowed)

    @Volatile private var process: Process? = null

    /**
     * Whether Android lets the reader see other apps' lines. Since Android
     * 13 it asks "Allow access to all device logs?" when the reader starts,
     * and only while Nudge is on screen; otherwise (or if declined) the
     * reader sees only Nudge's own lines, with no error. Seeing any line
     * from another process proves it was allowed.
     */
    @Volatile private var allowed = false

    /** The reader started while Nudge was on screen, so Android asked. */
    @Volatile private var askedOnScreen = false

    private val pidOf = Regex("""\(\s*(\d+)\)""")

    /**
     * Start watching, if the permissions are there. Called whenever Nudge
     * opens: a reader Android never asked about (started while Nudge wasn't
     * on screen) is replaced, so it asks. With [again], also one it asked
     * about and was refused (the user chose to try again).
     */
    fun start(context: Context, again: Boolean = false) {
        val app = context.applicationContext
        if (accessibilityEnabled(app)) {
            stopReader()
            return
        }
        if (!canDrawOverlay(app) || !canReadLogs(app)) return
        val alive = reader?.isAlive == true
        if (alive && (allowed || askedOnScreen && !again)) return
        askedOnScreen = Background.inFront
        process?.destroy()
        reader?.interrupt()
        allowed = false
        main.post {
            val clipboard = app.getSystemService(ClipboardManager::class.java) ?: return@post
            clipboard.removePrimaryClipChangedListener(listener)
            clipboard.addPrimaryClipChangedListener(listener)
        }
        val me = app.packageName
        val myPid = android.os.Process.myPid().toString()
        reader = Thread({
            val started = runCatching {
                // From now on: the clipboard service's refusals, and app
                // launches (frequent, so they show whether we're allowed).
                ProcessBuilder(
                    "logcat", "-T", "1", "-v", "brief",
                    "ClipboardService:E", "ActivityTaskManager:I", "*:S",
                ).redirectErrorStream(true).start()
            }.getOrNull() ?: return@Thread
            process = started
            try {
                started.inputStream.bufferedReader().useLines { lines ->
                    Log.i(TAG, "watching the clipboard")
                    for (line in lines) {
                        val pid = pidOf.find(line)?.groupValues?.get(1)
                        if (!allowed && pid != null && pid != myPid) {
                            allowed = true
                            Notifications.clipboardResumed(app)
                            Log.i(TAG, "log access allowed")
                        }
                        if (line.contains("Denying clipboard access to $me")) changed(app)
                    }
                    Log.i(TAG, "log closed")
                }
            } catch (_: Exception) {
                // The log closed; start() runs again when Nudge opens.
            } finally {
                started.destroy()
            }
        }, "nudge-clipwatch").apply {
            isDaemon = true
            start()
        }
    }

    /**
     * The background service started (after a reboot, an update...): if
     * instant clipboard is set up, say it's paused until Nudge is opened.
     */
    fun serviceStarted(context: Context) {
        if (canDrawOverlay(context) && canReadLogs(context) && !running(context)) {
            Notifications.clipboardPaused(context)
        }
    }

    /** The Accessibility Service connected: it notices copies now. */
    fun accessibilityOn(context: Context) {
        stopReader()
        Notifications.clipboardResumed(context)
    }

    private fun stopReader() {
        if (reader == null) return
        process?.destroy()
        process = null
        reader?.interrupt()
        reader = null
        allowed = false
        Log.i(TAG, "log reader stopped: the Accessibility Service notices copies")
    }

    /**
     * The Accessibility Service saw what looks like a copy (see [CopyHint]):
     * read it now, and if the app hasn't put it on the clipboard yet (an
     * image is often copied a moment after the tap), catch it as it lands.
     */
    fun copyHinted(context: Context, wait: Boolean) {
        val app = context.applicationContext
        val at = SystemClock.uptimeMillis()
        // The "Copied" toast and the system's preview echo a copy just read.
        if (!canDrawOverlay(app) || isQuiet() || at - lastRead < ECHO_MS) return
        main.post { grab(app, wait, since = at) }
    }

    /** When a copy was last read (uptime), to ignore its echoes. */
    @Volatile private var lastRead = 0L
    private const val ECHO_MS = 1500L

    /** Nudge is about to put text from another device on the clipboard. */
    fun quietForOwnChange() {
        quietUntil = SystemClock.uptimeMillis() + 1500
    }

    /** Within a moment of Nudge putting another device's copy on the clipboard. */
    fun isQuiet() = SystemClock.uptimeMillis() < quietUntil

    private var pending = false

    /** Something was copied (or cut, or cleared). Several log lines can come at once. */
    private fun changed(context: Context) {
        val quiet = SystemClock.uptimeMillis() < quietUntil
        Log.i(TAG, if (quiet) "clipboard changed (by Nudge)" else "clipboard changed")
        if (quiet) return
        main.post {
            if (pending) return@post
            pending = true
            val at = SystemClock.uptimeMillis()
            main.postDelayed({
                pending = false
                grab(context, wait = false, since = at)
            }, 60)
        }
    }

    /** While [grab] waits for a copy to land: told when the clipboard changes. */
    private var waiting: ClipboardManager.OnPrimaryClipChangedListener? = null

    /**
     * Take focus for a moment with an invisible window, read, let go. With
     * [wait], if nothing new is there yet, keep focus (and with it the right
     * to be told about changes) a little longer for the copy to land.
     * [since]: when the copy was noticed, for the log.
     */
    private fun grab(context: Context, wait: Boolean, since: Long) {
        if (grabbing != null || !canDrawOverlay(context)) return
        val windows = context.getSystemService(WindowManager::class.java) ?: return
        val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return
        fun took() = SystemClock.uptimeMillis() - since
        // Only the reading needs focus; sending (and reading an image's
        // bytes) happens after, off the main thread.
        fun readAndSend(): Boolean {
            val item = ClipSync.copiedItem(context) ?: return false
            lastRead = SystemClock.uptimeMillis()
            Log.i(TAG, "copy read ${took()} ms after it was noticed; sending")
            Thread { ClipSync.send(context, item) }.start()
            return true
        }
        val view = object : View(context) {
            override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
                super.onWindowFocusChanged(hasWindowFocus)
                if (!hasWindowFocus || grabbing !== this) return
                Log.i(TAG, "focus after ${took()} ms")
                if (readAndSend() || !wait) {
                    // Not from inside the focus callback: Android is still
                    // handling it, and removing the window now crashes.
                    main.post { release(windows) }
                    return
                }
                if (waiting != null) return
                val listener = ClipboardManager.OnPrimaryClipChangedListener {
                    if (!isQuiet() && readAndSend()) main.post { release(windows) }
                }
                waiting = listener
                clipboard.addPrimaryClipChangedListener(listener)
            }
        }
        val params = WindowManager.LayoutParams(
            1,
            1,
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
            // Focusable (that's the point), but touches pass through.
            WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM,
            PixelFormat.TRANSLUCENT,
        ).apply { gravity = Gravity.TOP or Gravity.START }
        try {
            windows.addView(view, params)
            grabbing = view
        } catch (e: Exception) {
            Log.w(TAG, "no window: $e")
            return
        }
        // Never keep focus for long, whatever happens.
        main.postDelayed({
            if (grabbing === view) {
                if (waiting != null) Log.i(TAG, "nothing new copied after ${took()} ms")
                release(windows)
            }
        }, if (wait) 1200 else 800)
    }

    private fun release(windows: WindowManager) {
        val view = grabbing ?: return
        grabbing = null
        waiting?.let { listener ->
            view.context.getSystemService(ClipboardManager::class.java)
                ?.removePrimaryClipChangedListener(listener)
        }
        waiting = null
        runCatching { windows.removeView(view) }
    }

    private const val TAG = "NudgeClip"
}
