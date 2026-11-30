package io.github.darrenn19.nudge

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import android.view.Display
import android.view.Surface
import androidx.core.app.ServiceCompat
import androidx.core.content.IntentCompat
import org.json.JSONArray
import kotlin.concurrent.thread

/**
 * Sharing this phone's screen with a paired device (screen mirroring).
 *
 * MediaProjection -> a virtual display -> the hardware H.264 encoder ->
 * [Core.mirrorSend] -> the core's real-time session (encrypted UDP, loss
 * recovery, pacing). Encoder settings are the ones measured best in
 * `spikes/mirror-latency` (docs/BENCHMARKS.md): Qualcomm's low-latency mode at
 * the highest clock (~11 ms to encode), intra-refresh instead of periodic
 * keyframes (no big bursts), 30 Mbit/s constant (lower when the network
 * can't carry it), with a quality floor for whole-screen changes ([QP_MAX]).
 * In the PC's game mode the picture is smaller ([GAME_MAX_SIDE]).
 *
 * The PC can also control the phone during the session ([RemoteControl],
 * carried out by [ControlService] once the user turns it on).
 *
 * Its notification is the "your screen is being shared" indicator, with
 * Stop. The session ends when either side stops, the phone locks (the core
 * ends it), or Android ends the capture.
 */
class MirrorService : Service() {
    companion object {
        private const val TAG = "Nudge"
        private const val EXTRA_RESULT_CODE = "resultCode"
        private const val EXTRA_DATA = "data"
        private const val EXTRA_ASK = "ask"
        private const val EXTRA_DEVICE = "device"
        private const val NOTIFICATION_ID = 6

        private const val MBPS = 30
        private const val MAX_SIDE = 2304
        private const val FPS = 60

        /**
         * Game mode on the PC: a smaller picture (about half the pixels), so
         * each frame takes about half as long to encode and to send, and the
         * same bitrate buys a cleaner picture per pixel.
         */
        private const val GAME_MAX_SIDE = 1600

        /**
         * The coarsest quantizer any frame may use (H.264: 0 finest, 51
         * coarsest). At a constant bitrate with intra-refresh, a frame that
         * changes the whole screen (next video, next home page) got only an
         * ordinary frame's bytes: it came out as coarse blocks that sharpened
         * over the next half second, as if loading in. With this limit such a
         * frame is sent sharp, as a bigger frame instead (a few ms more to
         * send, once). Ordinary frames stay well under it.
         */
        private const val QP_MAX = 38

        /** Intra-refresh: frames for one full sweep of the picture (0.5 s). */
        private const val REFRESH_FRAMES = 30

        /** Qualcomm's own low-latency switch (Snapdragon encoders). */
        private const val QTI_LOW_LATENCY = "vendor.qti-ext-enc-low-latency.enable"

        @Volatile
        private var running: MirrorService? = null

        /** A start that came while the last session was closing: started after it. */
        @Volatile
        private var pending: Intent? = null

        /**
         * Start capturing, with what the screen-capture prompt returned. Then
         * either answer the question [ask] with yes, or show the screen on
         * [device].
         */
        fun start(context: Context, resultCode: Int, data: Intent, ask: Long, device: String?) {
            val intent = Intent(context, MirrorService::class.java)
                .putExtra(EXTRA_RESULT_CODE, resultCode)
                .putExtra(EXTRA_DATA, data)
                .putExtra(EXTRA_ASK, ask)
                .putExtra(EXTRA_DEVICE, device)
            context.startForegroundService(intent)
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, MirrorService::class.java))
        }

        /** A session where this phone shares its screen started (from the core's events). */
        fun onStarted(id: Long, device: String) {
            running?.claim(id, device)
        }

        fun onEnded(id: Long) {
            running?.let { if (it.session == id) it.finish() }
        }

        /** Asks to share again after Android stopped the capture at the lock ([MirrorConsentActivity]). */
        fun resumeIntent(context: Context): Intent =
            Intent(context, MirrorConsentActivity::class.java)
                .putExtra(MirrorConsentActivity.EXTRA_RESUME, true)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

        /** What Android's capture prompt answered, after the lock. */
        fun resume(resultCode: Int, data: Intent?) {
            running?.let { s -> s.main.post { s.resumeCapture(resultCode, data) } }
        }

        /** RECORD_AUDIO was just granted ([AudioPermissionActivity]). */
        fun audioAllowed() {
            running?.let { s ->
                s.main.post {
                    PhoneSound.forgetStuck()
                    s.updateAudio()
                }
            }
        }
    }

    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var codec: MediaCodec? = null
    private val wifiLocks = mutableListOf<WifiManager.WifiLock>()
    internal val main = Handler(Looper.getMainLooper())

    @Volatile
    private var stopping = false

    /** The core's session ID, once there is one. */
    @Volatile
    private var session = -1L

    /** The PC's input for this session. */
    private var control: RemoteControl? = null

    /** The PC wants this phone's sound ([AudioCapture]); main thread. */
    private var audioWanted = false
    private var audio: AudioCapture? = null

    /** A recording is running and wants the sound too (captured, not muted); main thread. */
    private var recordSound = false

    /** The PC is in game mode: a smaller picture ([GAME_MAX_SIDE]). */
    @Volatile
    private var game = false

    /** Asked for a session (by answering yes): claim the next one that starts. */
    @Volatile
    private var awaiting = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent == null) return START_NOT_STICKY
        // Android 14+: the foreground service must exist before the projection
        // (and every start of a foreground service must say so, even one turned away).
        val type = if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION else 0
        ServiceCompat.startForeground(this, NOTIFICATION_ID, Notifications.sharing(this, deviceName), type)
        if (running != null) {
            if (stopping) {
                // The last session is still closing: this one starts once it's gone
                // (unanswered, the request would block the device's next tries).
                Log.i(TAG, "mirroring: starting once the last session has closed")
                pending = intent
                stopSelf()
            } else {
                // One shared screen at a time: say no rather than leave it waiting.
                val ask = intent.getLongExtra(EXTRA_ASK, -1)
                if (ask >= 0) Core.answerMirror(ask, false)
            }
            return START_NOT_STICKY
        }
        running = this

        val resultCode = intent.getIntExtra(EXTRA_RESULT_CODE, 0)
        val data = IntentCompat.getParcelableExtra(intent, EXTRA_DATA, Intent::class.java)
        val ask = intent.getLongExtra(EXTRA_ASK, -1)
        val device = intent.getStringExtra(EXTRA_DEVICE)
        val mp = data?.let { getSystemService(MediaProjectionManager::class.java).getMediaProjection(resultCode, it) }
        if (mp == null) {
            if (ask >= 0) Core.answerMirror(ask, false)
            finish()
            return START_NOT_STICKY
        }
        projection = mp
        watch(mp)

        try {
            startCapture(mp)
        } catch (e: Exception) {
            Log.e(TAG, "mirroring: couldn't start capturing", e)
            if (ask >= 0) Core.answerMirror(ask, false)
            finish()
            return START_NOT_STICKY
        }
        holdWifi()
        // Nothing came of it (the question lapsed, the other side gave up).
        main.postDelayed({ if (session < 0) finish() }, 30_000)
        // The user is here (they just answered Android's capture prompt): make
        // sure the core isn't still going by a stale "locked".
        LockState.refresh(this)
        if (ask >= 0) {
            // The core starts the session and says so ("mirrorStarted"): see onStarted.
            awaiting = true
            Core.answerMirror(ask, true)
        } else if (device != null) {
            thread(name = "nudge-mirror-start") {
                val id = Core.mirrorStart(device)
                if (id < 0) {
                    main.post { finish() }
                } else {
                    started(id, device)
                }
            }
        }
        return START_NOT_STICKY
    }

    /** The core started the session this service answered yes for. */
    private fun claim(id: Long, device: String) {
        if (!awaiting || session >= 0) return
        awaiting = false
        if (Core.mirrorTake(id)) started(id, device) else finish()
    }

    /** Ends with the capture, unless the lock ended it ([onCaptureEnded]). */
    private fun watch(mp: MediaProjection) {
        mp.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() {
                if (mp === projection) onCaptureEnded()
            }
        }, main)
    }

    /**
     * Android stopped the capture: the user, from the system, or (Android
     * 16+) the phone locking. Locked, the session stays (the core pauses it,
     * and ends it after 1 minute); on unlock the user is asked to share
     * again, as Android requires for every capture.
     */
    @Volatile
    private var waiting = false
    private var unlockWatch: android.content.BroadcastReceiver? = null

    /** Counts the times asked again, so an old minute's timer doesn't end a later wait. */
    private var asked = 0

    private fun onCaptureEnded() {
        if (stopping) return
        if (session < 0 || !LockState.isLocked(this)) {
            Log.i(TAG, "mirroring: Android ended the capture")
            finish()
            return
        }
        Log.i(TAG, "mirroring: Android ended the capture as the phone locked; asking again on unlock")
        waiting = true
        audio?.stop()
        audio = null // still wanted: back with the capture
        runCatching { getSystemService(DisplayManager::class.java).unregisterDisplayListener(turned) }
        val old = codec
        encoder = null
        codec = null
        display?.release()
        display = null
        runCatching { old?.stop() }
        old?.release()
        projection = null
        val receiver = object : android.content.BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                // "User present", or a screen on with no lock screen to pass.
                if (intent.action == Intent.ACTION_SCREEN_ON) {
                    main.postDelayed({ if (waiting && !LockState.isLocked(this@MirrorService)) askAgain() }, 1_000)
                } else {
                    askAgain()
                }
            }
        }
        unlockWatch = receiver
        androidx.core.content.ContextCompat.registerReceiver(
            this, receiver,
            android.content.IntentFilter().apply {
                addAction(Intent.ACTION_USER_PRESENT)
                addAction(Intent.ACTION_SCREEN_ON)
            },
            androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED,
        )
    }

    /** Unlocked after the capture ended: ask to share again, for up to a minute. */
    private fun askAgain() {
        if (!waiting || stopping || unlockWatch == null) return
        unlockWatch?.let { runCatching { unregisterReceiver(it) } }
        unlockWatch = null
        Log.i(TAG, "mirroring: unlocked; asking to share again")
        Core.mirrorResuming(session)
        Notifications.notify(this, Notifications.RESUME_ID, Notifications.resumeSharing(this, deviceName))
        // Straight to Android's prompt where Nudge may open a screen from the background.
        if (android.provider.Settings.canDrawOverlays(this)) {
            runCatching { startActivity(resumeIntent(this)) }
        }
        val ask = ++asked
        main.postDelayed({
            if (waiting && !stopping && ask == asked) {
                Log.i(TAG, "mirroring: not allowed again within a minute; ending")
                finish()
            }
        }, 60_000)
    }

    /** Android's prompt answered after the lock: capture again in the same session, or end it. */
    private fun resumeCapture(resultCode: Int, data: Intent?) {
        if (!waiting || stopping) return
        Notifications.cancel(this, Notifications.RESUME_ID)
        if (resultCode != android.app.Activity.RESULT_OK || data == null) {
            Log.i(TAG, "mirroring: not allowed again; ending")
            finish()
            return
        }
        try {
            // The service must hold the media-projection type before the projection is made.
            val type = if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION else 0
            ServiceCompat.startForeground(this, NOTIFICATION_ID, Notifications.sharing(this, deviceName), type)
            val mp = getSystemService(MediaProjectionManager::class.java).getMediaProjection(resultCode, data)
                ?: throw IllegalStateException("no projection")
            projection = mp
            watch(mp)
            waiting = false
            startCapture(mp)
            requestKeyframe()
            Log.i(TAG, "mirroring: sharing again")
            // The old capture ended with the old projection.
            stopAudioCapture()
            updateAudio()
        } catch (e: Exception) {
            Log.w(TAG, "mirroring: couldn't share again", e)
            finish()
        }
    }

    /** The PC's name and ID, once the session started. */
    private var deviceName: String? = null
    private var deviceId: String? = null

    private fun started(id: Long, device: String) {
        session = id
        Log.i(TAG, "mirroring: session $id with $device")
        // A fresh keyframe, for the decoder on the other side.
        requestKeyframe()
        main.post {
            toldShape = null // a new session: tell it
            tellShape()
        }
        val name = deviceName(device)
        deviceName = name
        deviceId = device
        main.post {
            if (stopping) return@post
            Notifications.notify(this, NOTIFICATION_ID, Notifications.sharing(this, name))
            control = RemoteControl(this, id, name, onControl = { controlled ->
                main.post {
                    if (!stopping) Notifications.notify(this, NOTIFICATION_ID, Notifications.sharing(this, name, controlled))
                }
            }, onGame = ::setGame, onAudio = ::setAudio, onView = ::setView,
                onRotate = { main.post { rotate() } }, onCapture = { kind -> main.post { capture(kind) } },
                onFixed = ::setFrontFixed).also { it.start() }
        }
    }

    private fun deviceName(device: String): String? = runCatching {
        val list = JSONArray(Core.devices())
        (0 until list.length()).map { list.getJSONObject(it) }.firstOrNull { it.getString("id") == device }?.getString("name")
    }.getOrNull()

    /** The screen's size as it's turned now, scaled to the encoding size. */
    private fun captureSize(): Pair<Int, Int> {
        val d = getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
        // The panel's own size (portrait on a phone), turned as the screen is.
        var sw = d.mode.physicalWidth
        var sh = d.mode.physicalHeight
        if (d.rotation == Surface.ROTATION_90 || d.rotation == Surface.ROTATION_270) {
            sw = sh.also { sh = sw }
        }
        // No more than the PC shows (rounded up a little, at least a sharp
        // 720); recording: the whole screen, for the file.
        var most = if (game && recorder == null) GAME_MAX_SIDE else MAX_SIDE
        if (viewLong > 0 && recorder == null) most = minOf(most, maxOf(720, (viewLong + 63) / 64 * 64))
        val scale = minOf(1.0, most.toDouble() / maxOf(sw, sh))
        return (sw * scale).toInt() / 8 * 8 to (sh * scale).toInt() / 8 * 8
    }

    /**
     * The encoder's bitrate now, kbit/s: follows the network ([Core.mirrorRate]),
     * from [MBPS] down when Wi-Fi can't carry it. A new encoder (the screen
     * turned) starts at it.
     */
    @Volatile
    private var kbps = MBPS * 1000
    private var lastRateCheck = 0L

    /** Every ~200 ms: the bitrate the network can carry now. */
    private fun followNetwork(c: MediaCodec, id: Long) {
        val now = System.nanoTime()
        if (id < 0 || now - lastRateCheck < 200_000_000L) return
        lastRateCheck = now
        val rate = Core.mirrorRate(id, MBPS * 1000)
        if (rate <= 0 || rate == kbps) return
        kbps = rate
        runCatching {
            c.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, rate * 1000) })
        }
    }

    /** The encoder in use and whether intra-refresh is on; replaced when the screen turns. */
    @Volatile
    private var encoder: Pair<MediaCodec, Boolean>? = null
    private var size = 0 to 0

    /**
     * Encoder settings, fastest first. Each step drops what some encoders
     * refuse: Samsung's Exynos encoders (Galaxy A54) accept the highest
     * clock and real-time priority when configured, then fail to start
     * ("can't get real-time resource"). So a step counts only once the
     * encoder has started.
     */
    private data class Tier(val profile: Boolean, val speedups: Boolean, val fastest: Boolean, val realtime: Boolean)

    private val tiers = listOf(
        Tier(profile = true, speedups = true, fastest = true, realtime = true),
        Tier(profile = true, speedups = true, fastest = false, realtime = true),
        Tier(profile = true, speedups = true, fastest = false, realtime = false),
        Tier(profile = true, speedups = false, fastest = false, realtime = false),
        Tier(profile = false, speedups = false, fastest = false, realtime = false),
    )

    /** The first step that worked on this phone: the screen turning starts there. */
    private var tier = 0

    /** An encoder for [w] x [h], started, with its input surface. */
    private fun startEncoder(w: Int, h: Int): Triple<MediaCodec, Boolean, android.view.Surface> {
        var failure: Exception? = null
        for (i in tier until tiers.size) {
            val t = tiers[i]
            var codec: MediaCodec? = null
            try {
                val (c, refresh) = createEncoder(w, h, t)
                codec = c
                val surface = c.createInputSurface()
                c.start()
                tier = i
                return started(c, refresh, surface)
            } catch (e: Exception) {
                Log.w(TAG, "mirroring: encoder refused $t", e)
                failure = e
                codec?.release()
            }
        }
        throw IllegalStateException("no encoder", failure)
    }

    private fun started(c: MediaCodec, refresh: Boolean, surface: android.view.Surface): Triple<MediaCodec, Boolean, android.view.Surface> {
        if (Build.VERSION.SDK_INT >= 31 && QTI_LOW_LATENCY in c.supportedVendorParameters) {
            // Some codecs only take vendor keys after start.
            runCatching { c.setParameters(Bundle().apply { putInt(QTI_LOW_LATENCY, 1) }) }
        }
        return Triple(c, refresh, surface)
    }

    private fun startCapture(mp: MediaProjection) {
        size = captureSize()
        val (w, h) = size
        val (c, refresh, surface) = startEncoder(w, h)
        encoderSurface = surface
        codec = c
        encoder = c to refresh
        display = mp.createVirtualDisplay(
            "nudge-mirror", w, h, resources.displayMetrics.densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, null,
        )
        getSystemService(DisplayManager::class.java).registerDisplayListener(turned, main)
        thread(name = "nudge-mirror") {
            try {
                // One encoder after another: the screen turning swaps it (see `turned`).
                while (!stopping) {
                    val (current, intraRefresh) = encoder ?: break
                    try {
                        encodeLoop(current, intraRefresh)
                        break // the session ended
                    } catch (e: IllegalStateException) {
                        if (encoder?.first === current) throw e // not a swap: a real failure
                    }
                }
            } catch (e: Exception) {
                if (!stopping) Log.w(TAG, "mirroring stopped", e)
            }
            // The lock ended the capture: the session waits (see onCaptureEnded).
            main.post { if (!waiting) finish() }
        }
    }

    /**
     * The screen turned: capture at the new shape, so the other side gets
     * a landscape picture rather than a small one inside a portrait frame.
     * A new encoder at the new size; the old one is stopped, which ends its
     * loop on the encoding thread, which moves on to the new one.
     */
    private val turned = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
        override fun onDisplayChanged(displayId: Int) {
            if (displayId == Display.DEFAULT_DISPLAY) {
                refit("turned")
                tellShape()
            }
        }
    }

    /** An encoder being replaced ([refit]): its frames aren't sent. */
    @Volatile
    private var retiring: MediaCodec? = null

    /** The encoder's input: where the capture goes when it isn't taking a screenshot. */
    @Volatile
    private var encoderSurface: android.view.Surface? = null

    /**
     * Holds the screen in the orientation the PC's rotate button chose: an
     * invisible overlay asking for it (Nudge may draw over other apps).
     * Removed when the user turns the phone itself ([turnWatch]) or the
     * session ends, so the phone turns freely again.
     */
    private var orientationHold: android.view.View? = null

    /** The orientation the PC's rotate button chose for the app in front (`ActivityInfo.SCREEN_ORIENTATION_*`); null: none. */
    private var wantedOrientation: Int? = null

    /**
     * The app in front keeps one orientation (a game, the home screen): the
     * rotate button doesn't apply to it, and the hold is let go so the phone
     * turns its way. Unknown (control off): treated as free.
     */
    private var frontFixed = false

    /** Auto-rotate takes over from the rotate button when the user turns the phone. */
    private val turnWatch by lazy { TurnWatch(this) { userTurned() } }

    private fun userTurned() {
        if (stopping || orientationHold == null) return
        val auto = android.provider.Settings.System.getInt(contentResolver, android.provider.Settings.System.ACCELEROMETER_ROTATION, 0) == 1
        if (!auto) return // turning the phone does nothing: the button's choice stays
        Log.i(TAG, "mirroring: the phone was turned; auto-rotate takes over")
        wantedOrientation = null
        applyOrientation()
    }

    /** The screen's orientation now, exactly (upside-down ones too). */
    private fun currentOrientation(): Int? {
        val d = getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY) ?: return null
        return when (d.rotation) {
            Surface.ROTATION_90 -> android.content.pm.ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
            Surface.ROTATION_270 -> android.content.pm.ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
            Surface.ROTATION_180 -> android.content.pm.ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT
            else -> android.content.pm.ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        }
    }

    /** The PC's rotate button: the other orientation, held while apps allow it. On the main thread. */
    private fun rotate() {
        if (stopping) return
        if (frontFixed) {
            Log.i(TAG, "mirroring: the app in front keeps its orientation; not turned")
            return
        }
        if (!android.provider.Settings.canDrawOverlays(this)) {
            Log.i(TAG, "mirroring: can't turn the screen (Nudge may not draw over other apps)")
            return
        }
        val d = getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY) ?: return
        val before = d.rotation
        val sideways = d.rotation == Surface.ROTATION_90 || d.rotation == Surface.ROTATION_270
        wantedOrientation = if (sideways) android.content.pm.ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        else android.content.pm.ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
        Log.i(TAG, "mirroring: turned to ${if (sideways) "portrait" else "landscape"} by the PC")
        applyOrientation()
        // Turned 90 degrees counterclockwise the phone's angle is 270.
        turnWatch.pressed((4 - before) % 4)
    }

    /**
     * From [ControlService]: another app came to the front (or the one in
     * front changed whether it keeps one orientation). The rotate button's
     * choice was for the app it was pressed in: let go, so this app opens
     * as the screen is now (or in its own orientation, if it keeps one).
     */
    private fun setFrontFixed(fixed: Boolean) {
        main.post {
            if (stopping) return@post
            val changed = fixed != frontFixed
            frontFixed = fixed
            // Turned with the button before: this app keeps the screen as
            // it is now (letting go could snap it to the phone's sensor).
            // Never turned: Android decides, as usual.
            wantedOrientation = if (!fixed && orientationHold != null) currentOrientation() else null
            applyOrientation()
            if (changed && session >= 0) Core.mirrorRotatable(session, !fixed)
        }
    }

    /**
     * Holds the chosen orientation while the app in front may turn; lets go
     * otherwise (and with nothing chosen), so the app's own orientation
     * wins at once.
     */
    private fun applyOrientation() {
        val want = wantedOrientation.takeIf { !frontFixed }
        val wm = getSystemService(android.view.WindowManager::class.java)
        if (want == null) {
            releaseOrientation()
            return
        }
        val params = android.view.WindowManager.LayoutParams(
            0, 0,
            android.view.WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
            android.view.WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                android.view.WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                android.view.WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            android.graphics.PixelFormat.TRANSLUCENT,
        ).apply { screenOrientation = want }
        runCatching {
            val v = orientationHold
            if (v == null) {
                orientationHold = android.view.View(this).also { wm.addView(it, params) }
            } else {
                wm.updateViewLayout(v, params)
            }
        }.onFailure { Log.w(TAG, "mirroring: couldn't turn the screen", it) }
    }

    private fun releaseOrientation() {
        val v = orientationHold ?: return
        orientationHold = null
        turnWatch.stop()
        runCatching { getSystemService(android.view.WindowManager::class.java).removeView(v) }
    }

    /** The PC's capture buttons: 1 screenshot, 2 start recording, 3 stop. On the main thread. */
    private fun capture(kind: Int) {
        if (stopping) return
        when (kind) {
            1 -> screenshot()
            2 -> startRecording()
            3 -> stopRecording()
        }
    }

    /** Taking a screenshot: the capture goes to it for a moment. */
    private var shooting = false

    /**
     * A full-size screenshot: the capture is pointed at an image reader at
     * the screen's own size for one frame, then back at the encoder (the
     * picture on the PC pauses for that moment). Kept and sent to the PC.
     */
    private fun screenshot() {
        val d = display ?: return
        if (shooting) return
        val screen = getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY) ?: return
        val real = android.graphics.Point()
        @Suppress("DEPRECATION")
        screen.getRealSize(real)
        val dpi = resources.displayMetrics.densityDpi
        val reader = android.media.ImageReader.newInstance(real.x, real.y, android.graphics.PixelFormat.RGBA_8888, 2)
        shooting = true
        var done = false
        val back = {
            shooting = false
            runCatching {
                d.resize(size.first, size.second, dpi)
                d.surface = encoderSurface
            }
            requestKeyframe()
            main.postDelayed({ runCatching { reader.close() } }, 500)
        }
        reader.setOnImageAvailableListener({ r ->
            if (done) return@setOnImageAvailableListener
            val image = runCatching { r.acquireLatestImage() }.getOrNull() ?: return@setOnImageAvailableListener
            done = true
            val bitmap = runCatching { MirrorCapture.bitmap(image) }.getOrNull()
            image.close()
            back()
            if (bitmap == null) {
                Log.w(TAG, "mirror capture: couldn't read the screenshot")
                return@setOnImageAvailableListener
            }
            val device = deviceId
            thread(name = "nudge-screenshot") { MirrorCapture.saveScreenshot(applicationContext, bitmap, device) }
        }, main)
        // A screen that doesn't change may draw nothing new: give up then.
        main.postDelayed({
            if (!done) {
                done = true
                back()
                Log.w(TAG, "mirror capture: no picture for the screenshot")
            }
        }, 1500)
        runCatching {
            d.resize(real.x, real.y, dpi)
            d.surface = reader.surface
        }.onFailure {
            done = true
            back()
            Log.w(TAG, "mirror capture: couldn't take the screenshot", it)
        }
    }

    /** Recording now: the encoder's frames also go into it. */
    @Volatile
    private var recorder: MirrorCapture.Recorder? = null

    private fun startRecording() {
        if (recorder != null) return
        // The sound first, so the file knows from the start whether it has a sound track.
        recordSound = true
        updateAudio()
        val r = runCatching { MirrorCapture.Recorder(applicationContext, deviceId, withAudio = audio != null) }
            .onFailure { Log.w(TAG, "mirror capture: couldn't start recording", it) }
            .getOrNull()
        if (r == null) {
            recordSound = false
            updateAudio()
            if (session >= 0) Core.mirrorRecording(session, false)
            return
        }
        recorder = r
        Log.i(TAG, "mirror capture: recording${if (audio != null) " with sound" else ", no sound"}")
        // The whole screen for the file (a new encoder starts with a keyframe).
        val was = size
        refit("recording")
        if (size == was) requestKeyframe()
        if (session >= 0) Core.mirrorRecording(session, true)
    }

    private fun stopRecording() {
        val r = recorder ?: return
        recorder = null
        thread(name = "nudge-recording") { r.finish() }
        recordSound = false
        updateAudio()
        refit("recording stopped")
        if (session >= 0 && !stopping) Core.mirrorRecording(session, false)
    }

    /** The encoder changed mid-recording (the screen turned): this part ends, the next begins. */
    private fun nextRecordingPart(done: MirrorCapture.Recorder) {
        if (recorder !== done) return
        recorder = runCatching { MirrorCapture.Recorder(applicationContext, deviceId, withAudio = audio != null) }.getOrNull()
        thread(name = "nudge-recording") { done.finish() }
        if (recorder == null) {
            recordSound = false
            updateAudio()
            if (session >= 0) Core.mirrorRecording(session, false)
        }
    }

    /** What the PC was last told about the screen's shape ([Core.mirrorScreen]). */
    private var toldShape: List<Int>? = null

    /**
     * Tells the PC the screen's shape as it's turned now: size, rounded
     * corners (Android 12+) and camera cut-outs, in the screen's pixels.
     * The PC draws the phone around the picture.
     */
    private fun tellShape() {
        val id = session
        if (id < 0 || stopping) return
        val d = getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY) ?: return
        val shape = runCatching {
            val size = android.graphics.Point()
            @Suppress("DEPRECATION")
            d.getRealSize(size)
            val radii = if (Build.VERSION.SDK_INT >= 31) {
                listOf(
                    android.view.RoundedCorner.POSITION_TOP_LEFT,
                    android.view.RoundedCorner.POSITION_TOP_RIGHT,
                    android.view.RoundedCorner.POSITION_BOTTOM_RIGHT,
                    android.view.RoundedCorner.POSITION_BOTTOM_LEFT,
                ).map { d.getRoundedCorner(it)?.radius ?: 0 }
            } else {
                listOf(0, 0, 0, 0)
            }
            // The rectangles reach the screen's edge (the area the hole blocks);
            // with one cut-out, its outline (Android 12+) is the hole itself.
            val rects = d.cutout?.boundingRects.orEmpty()
            val path = if (Build.VERSION.SDK_INT >= 31 && rects.size == 1) d.cutout?.cutoutPath else null
            val holes = if (path != null) {
                val b = android.graphics.RectF()
                @Suppress("DEPRECATION")
                path.computeBounds(b, true)
                listOf(android.graphics.Rect(b.left.toInt(), b.top.toInt(), b.right.toInt(), b.bottom.toInt()))
            } else {
                rects
            }
            val cutouts = holes.filter { !it.isEmpty }.flatMap { listOf(it.left, it.top, it.right, it.bottom) }
            listOf(size.x, size.y) + radii + cutouts
        }.getOrNull() ?: return
        if (shape == toldShape) return
        toldShape = shape
        Core.mirrorScreen(id, shape.toIntArray())
        // The side buttons, turned the same way.
        val buttons = SideButtons.places(this, d.rotation)
        Core.mirrorButtons(id, buttons)
        Log.i(TAG, "mirroring: screen shape $shape, buttons ${buttons.toList()}")
    }

    /** The PC wants this phone's sound (true), or for it to stay on the phone. */
    private fun setAudio(on: Boolean) {
        main.post {
            if (stopping) return@post
            audioWanted = on
            PhoneSound.forgetStuck()
            updateAudio()
        }
    }

    /** What the PC was last told about headphones ([Core.mirrorAudioStays]). */
    private var saidStays = ""

    /**
     * Where the sound goes: to the PC when it asks (captured, this phone
     * silent meanwhile, headphones or not: [PhoneSound]). Only if it can't
     * be moved off Bluetooth headphones does it stay on them, and the PC is
     * told why it hears nothing. Main thread.
     */
    private fun updateAudio() {
        if (stopping) return
        // Locked: the capture is gone for now; the phone stays silent meanwhile.
        if (waiting) return
        val stuck = if (audioWanted) PhoneSound.stuckOn else null
        val toPc = audioWanted && stuck == null
        // A recording captures the sound wherever it plays (headphones too), without muting it.
        if (toPc || recordSound) startAudioCapture() else stopAudioCapture()
        PhoneSound.onChange = if (audioWanted) ({ updateAudio() }) else null
        PhoneSound.onVolume = { by -> if (session >= 0) Core.mirrorVolume(session, by) }
        PhoneSound.setQuiet(this, audio != null && toPc)
        // Sound goes out only once this phone has let go of the headphones.
        audio?.toPc = toPc && PhoneSound.ready
        askToMove()
        val stays = stuck.orEmpty()
        if (session >= 0 && stays != saidStays) {
            saidStays = stays
            Core.mirrorAudioStays(session, stays)
            Log.i(TAG, if (stays.isEmpty()) "mirror audio: to the PC" else "mirror audio: stays on the $stays")
        }
    }

    /**
     * Captures the sound for the PC (capture is unaffected by the phone's
     * volume: "mirror audio: ... peak" in the log shows what's captured).
     * The first time, Android's permission is asked for from a notification.
     */
    private fun startAudioCapture() {
        val mp = projection ?: return
        if (audio != null || session < 0) return
        if (checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            Log.i(TAG, "mirror audio: wanted (${if (audioWanted) "the PC" else "a recording"}); asking for permission")
            Notifications.notify(
                this, Notifications.AUDIO_SETUP_ID,
                Notifications.audioSetup(this, deviceName, forRecording = !audioWanted),
            )
            return
        }
        // Capturing sound from the background needs the microphone type too (Android 14+).
        if (Build.VERSION.SDK_INT >= 30) {
            try {
                ServiceCompat.startForeground(
                    this, NOTIFICATION_ID, Notifications.sharing(this, deviceName),
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE,
                )
            } catch (e: Exception) {
                Log.w(TAG, "mirror audio: couldn't add the microphone type", e)
            }
        }
        val capture = AudioCapture(mp, session)
        capture.toPc = false // updateAudio says
        capture.onPcm = { pcm, n -> recorder?.audio(pcm, n) }
        if (!capture.start()) return
        audio = capture
    }

    private var askedToMove = false

    /** Moving the sound off Bluetooth headphones needs "nearby devices": asked once a session, when it's needed. */
    private fun askToMove() {
        if (!audioWanted || askedToMove || PhoneSound.mayMove(this) || !PhoneSound.onBluetooth(this)) return
        askedToMove = true
        if (android.provider.Settings.canDrawOverlays(this)) {
            runCatching { startActivity(AudioPermissionActivity.intent(this)) }
        } else {
            Notifications.notify(this, Notifications.AUDIO_SETUP_ID, Notifications.audioSetup(this, deviceName))
        }
    }

    private fun stopAudioCapture() {
        audio?.stop()
        audio = null
    }

    /**
     * The picture's longer side as the PC shows it (0: not said). Nothing
     * bigger is captured: the PC would only scale it down, and every extra
     * pixel costs time to encode and to send.
     */
    @Volatile
    private var viewLong = 0

    private fun setView(long: Int) {
        main.post {
            if (stopping || long <= 0 || long == viewLong) return@post
            viewLong = long
            refit("the PC shows it $long px long")
        }
    }

    /** The PC turned game mode on or off: a smaller or the full picture. */
    private fun setGame(on: Boolean) {
        main.post {
            if (stopping || game == on) return@post
            game = on
            refit(if (on) "game mode" else "game mode off")
        }
    }

    /**
     * Captures at the size wanted now (the screen turned, game mode), if
     * it changed. On the main thread.
     */
    private fun refit(why: String) {
        if (stopping) return
        val now = runCatching { captureSize() }.getOrNull() ?: return
        if (now == size) return
        size = now
        val old = codec
        // Its last frames show the new shape squeezed into the old one: not
        // sent; the PC keeps the last good picture until the new one comes.
        retiring = old
        try {
            val (c, refresh, surface) = startEncoder(now.first, now.second)
            codec = c
            encoder = c to refresh
            encoderSurface = surface
            display?.resize(now.first, now.second, resources.displayMetrics.densityDpi)
            if (!shooting) display?.surface = surface
            Log.i(TAG, "mirroring: $why, now ${now.first}x${now.second}")
        } catch (e: Exception) {
            Log.w(TAG, "mirroring: couldn't change the picture ($why)", e)
            return
        }
        runCatching { old?.stop() }
        old?.release()
    }

    /** The encoder, and whether intra-refresh is really on. */
    private fun createEncoder(w: Int, h: Int, t: Tier): Pair<MediaCodec, Boolean> {
        val withProfile = t.profile
        val speedups = t.speedups
        val mime = MediaFormat.MIMETYPE_VIDEO_AVC
        val c = MediaCodec.createEncoderByType(mime)
        val codecCaps = c.codecInfo.getCapabilitiesForType(mime)
        val cbr = codecCaps.encoderCapabilities.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
        val refresh = codecCaps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_IntraRefresh)
        val vendor = if (Build.VERSION.SDK_INT >= 31) c.supportedVendorParameters else null
        val qti = speedups && vendor != null && QTI_LOW_LATENCY in vendor
        val format = MediaFormat.createVideoFormat(mime, w, h).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, kbps * 1000)
            // Constant bitrate: in variable mode the encoder starved busy scenes.
            if (cbr) setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
            setInteger(MediaFormat.KEY_FRAME_RATE, FPS)
            if (refresh) {
                // No periodic keyframes: every frame refreshes a slice of the picture.
                setInteger(MediaFormat.KEY_INTRA_REFRESH_PERIOD, REFRESH_FRAMES)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 3600)
            } else {
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10) // plus on demand after a loss
            }
            if (t.realtime) setInteger(MediaFormat.KEY_PRIORITY, 0) // real time
            // Keep sending ~10 fps when the screen is still: the other side sees
            // a live stream, and the encoder sharpens the still picture.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000)
            if (Build.VERSION.SDK_INT >= 30) setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            if (Build.VERSION.SDK_INT >= 29) setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            if (Build.VERSION.SDK_INT >= 31) {
                // Sharp whole-screen changes (see QP_MAX); encoders without it ignore it.
                setInteger(MediaFormat.KEY_VIDEO_QP_I_MAX, QP_MAX)
                setInteger(MediaFormat.KEY_VIDEO_QP_P_MAX, QP_MAX)
            }
            if (speedups) {
                // The encoder at its highest clock, each frame out as soon as it's done.
                // Highest clock where allowed; else just enough for the frame rate.
                setInteger(MediaFormat.KEY_OPERATING_RATE, if (t.fastest) Short.MAX_VALUE.toInt() else FPS)
                if (Build.VERSION.SDK_INT >= 30) setInteger(MediaFormat.KEY_LATENCY, 1)
                if (qti) setInteger(QTI_LOW_LATENCY, 1)
            }
            // Say exactly which colours are meant, so the PC converts them back correctly.
            setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
            setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
            setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
            if (withProfile) {
                // High: noticeably sharper than Baseline at the same bitrate.
                setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileHigh)
                setInteger(MediaFormat.KEY_LEVEL, MediaCodecInfo.CodecProfileLevel.AVCLevel51)
            }
        }
        try {
            c.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        } catch (e: Exception) {
            c.release()
            throw e
        }
        Log.i(TAG, "mirroring: ${c.name} ${w}x$h ${kbps / 1000} Mbit/s, intra-refresh $refresh, game mode $game, $t (Qualcomm $qti)")
        return c to refresh
    }

    private fun requestKeyframe() {
        runCatching { codec?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }) }
    }

    private fun encodeLoop(c: MediaCodec, refresh: Boolean) {
        val info = MediaCodec.BufferInfo()
        var csd: ByteArray? = null
        var lastPoll = 0L
        while (!stopping) {
            val index = c.dequeueOutputBuffer(info, 10_000)
            val id = session
            followNetwork(c, id)
            if (index < 0) {
                // Nothing new (a still screen): check the session now and then.
                val now = System.nanoTime()
                if (id >= 0 && now - lastPoll > 200_000_000L) {
                    lastPoll = now
                    when (Core.mirrorPoll(id)) {
                        1 -> requestKeyframe()
                        -1 -> return
                    }
                }
                continue
            }
            val out = c.getOutputBuffer(index) ?: continue
            val bytes = ByteArray(info.size)
            out.position(info.offset)
            out.get(bytes)
            c.releaseOutputBuffer(index, false)
            if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                csd = bytes // SPS/PPS: sent in front of every keyframe
                continue
            }
            val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
            // Recording: the same frames into the file (a new encoder ends a part).
            val rec = recorder
            if (rec != null && !rec.write(c, bytes, info, key)) main.post { nextRecordingPart(rec) }
            if (id < 0) continue // no session yet
            if (c === retiring) continue // replaced (see refit)
            val payload = if (key && csd != null) csd + bytes else bytes
            // For surface input, the timestamp is when the compositor made the frame.
            val ageUs = System.nanoTime() / 1000 - info.presentationTimeUs
            when (Core.mirrorSend(id, payload, key, refresh, ageUs)) {
                1 -> requestKeyframe()
                -1 -> return // the session ended
            }
        }
    }

    /**
     * Keeps Wi-Fi out of power saving while mirroring: otherwise it naps
     * between packets and wakes on the router's schedule (~100 ms).
     */
    private fun holdWifi() {
        val wm = applicationContext.getSystemService(WifiManager::class.java) ?: return
        val modes = buildList {
            if (Build.VERSION.SDK_INT >= 29) add(WifiManager.WIFI_MODE_FULL_LOW_LATENCY)
            @Suppress("DEPRECATION")
            add(WifiManager.WIFI_MODE_FULL_HIGH_PERF)
        }
        for (mode in modes) {
            runCatching {
                wm.createWifiLock(mode, "nudge:mirror").apply {
                    setReferenceCounted(false)
                    acquire()
                    wifiLocks += this
                }
            }
        }
    }

    private fun finish() {
        if (stopping) return
        stopping = true
        stopSelf()
    }

    override fun onDestroy() {
        stopping = true
        running = null
        pending?.let { next ->
            pending = null
            main.post { runCatching { applicationContext.startForegroundService(next) } }
        }
        control?.stop()
        stopAudioCapture()
        // A recording in progress is kept (and sent); the screen turns freely again.
        recorder?.let { r -> recorder = null; thread(name = "nudge-recording") { r.finish() } }
        releaseOrientation()
        PhoneSound.onChange = null
        PhoneSound.onVolume = null
        PhoneSound.forgetStuck()
        PhoneSound.setQuiet(this, false)
        unlockWatch?.let { runCatching { unregisterReceiver(it) } }
        unlockWatch = null
        Notifications.cancel(this, Notifications.RESUME_ID)
        if (session >= 0) Core.mirrorClose(session)
        wifiLocks.forEach { if (it.isHeld) it.release() }
        wifiLocks.clear()
        runCatching { getSystemService(DisplayManager::class.java).unregisterDisplayListener(turned) }
        display?.release()
        runCatching { codec?.stop() }
        codec?.release()
        projection?.stop()
        super.onDestroy()
    }
}
