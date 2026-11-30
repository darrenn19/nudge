package io.github.darrenn19.nudge

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothA2dp
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.MediaRoute2Info
import android.media.MediaRouter2
import android.media.RouteDiscoveryPreference
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import androidx.core.content.ContextCompat

/**
 * Keeps this phone silent while a PC plays its sound ([AudioCapture]: the
 * capture hears the apps whatever the volume or the output).
 *
 * - Speaker, wired: media volume 0, and kept there. The volume buttons go to
 *   the PC instead ([step]): caught by [ControlService] before Android acts
 *   on them, or noticed afterwards and put back when its switch is off.
 * - Bluetooth: muting isn't enough. The volume there is the headphones' own
 *   (the same pair may be on the PC), and a phone that streams to them, even
 *   silence, keeps them from playing the PC's sound. So media is moved off
 *   Bluetooth to the (muted) speaker, as Android's output picker would. The
 *   headphones stay connected.
 *
 * Moving it: [MediaRouter2], the way the output picker does, which Android
 * leaves alone (allowed with both Bluetooth permissions, Android 12+). The
 * older MediaRouter is undone by every other app's player.
 *
 * The order matters ([ready]): headphones connected to both devices tell the
 * PC to play (unpausing whatever was paused there) when the phone lets go of
 * them while the PC streams to them. So the phone lets go first, and the PC
 * gets sound once the phone's Bluetooth stream has stopped; before moving
 * again mid-session, the PC is given time to stop ([PC_STOPS_MS]).
 *
 * Android keeps a volume per kind of output and only sets the current one's,
 * so a muted output's volume is put back when it's next the one playing. It's
 * also saved, in case the process ends meanwhile.
 *
 * Main thread, except [active] and [step].
 */
object PhoneSound {
    private const val TAG = "Nudge"
    private const val PREFS = "phone_sound"
    private const val VOLUME_CHANGED = "android.media.VOLUME_CHANGED_ACTION"
    private const val MAX_MOVES = 4
    private const val MOVES_MS = 10_000L
    private const val PC_STOPS_MS = 1_200L

    /** Bluetooth's stream stops a moment after media left it; waited for at most this long. */
    private const val STREAM_STOPS_MS = 2_000L

    private val BLUETOOTH = setOf(
        AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
        AudioDeviceInfo.TYPE_HEARING_AID,
        AudioDeviceInfo.TYPE_BLE_HEADSET,
        AudioDeviceInfo.TYPE_BLE_SPEAKER,
    )
    private val WIRED = setOf(
        AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
        AudioDeviceInfo.TYPE_WIRED_HEADSET,
        AudioDeviceInfo.TYPE_USB_HEADSET,
    )

    private val MEDIA = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build()
    private val main = Handler(Looper.getMainLooper())

    private var app: Context? = null

    /** The PC plays the sound: this phone stays silent (volume buttons are the PC's). */
    @Volatile
    var active = false
        private set

    /** Media couldn't be moved off these headphones (their name): the sound stays there. */
    var stuckOn: String? = null
        private set

    /** Told when [stuckOn] or [ready] changes. */
    var onChange: (() -> Unit)? = null

    /** Volume buttons pressed while [active]: steps for the PC (positive: louder). */
    @Volatile
    var onVolume: ((Int) -> Unit)? = null

    /** Muted by Nudge: kind of output to its volume before. */
    private val muted = HashMap<Int, Int>()

    /** This phone is silent and off Bluetooth: the PC may play. [onChange] when it changes. */
    @Volatile
    var ready = false
        private set

    private var router: MediaRouter2? = null
    private var a2dp: BluetoothA2dp? = null
    private var a2dpAsked = false

    /** The Bluetooth volume before media moved off it. */
    private var bluetoothLevel = -1

    /** Media was moved off Bluetooth by Nudge. */
    private var moved = false
    private var moving = false
    private val moves = ArrayDeque<Long>()
    private var devices: AudioDeviceCallback? = null
    private var volume: BroadcastReceiver? = null

    /** Counts [setQuiet] changes: steps of an older one stop. */
    private var turn = 0

    /** Where media plays now. */
    fun output(context: Context): AudioDeviceInfo? {
        val am = audio(context)
        if (Build.VERSION.SDK_INT >= 33) {
            runCatching { am.getAudioDevicesForAttributes(MEDIA).firstOrNull() }.getOrNull()?.let { return it }
        }
        // Older: connected headphones.
        val outs = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        return outs.firstOrNull { it.type in BLUETOOTH }
            ?: outs.firstOrNull { it.type in WIRED }
            ?: outs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }
    }

    private fun audio(context: Context) = context.getSystemService(AudioManager::class.java)
    private fun level(am: AudioManager) = am.getStreamVolume(AudioManager.STREAM_MUSIC)
    private fun setLevel(am: AudioManager, v: Int) {
        runCatching { am.setStreamVolume(AudioManager.STREAM_MUSIC, v, 0) }
            .onFailure { Log.w(TAG, "mirror audio: couldn't set the volume", it) }
    }

    private fun name(d: AudioDeviceInfo): String =
        d.productName?.toString()?.trim().orEmpty().let { if (it.isEmpty() || it == Build.MODEL) "headphones" else it }

    private fun bluetoothConnected(context: Context) =
        audio(context).getDevices(AudioManager.GET_DEVICES_OUTPUTS).any { it.type in BLUETOOTH }

    /** The volume an earlier run muted and never put back (it was killed). Call once at start. */
    fun recover(context: Context) {
        app = context.applicationContext
        for ((k, v) in context.getSharedPreferences(PREFS, 0).all) {
            val type = k.toIntOrNull() ?: continue
            muted[type] = v as? Int ?: continue
        }
        if (muted.isEmpty()) return
        main.post {
            if (!active) putBack()
            listen(active || muted.isNotEmpty())
        }
    }

    private fun save() {
        val e = (app ?: return).getSharedPreferences(PREFS, 0).edit().clear()
        muted.forEach { (type, v) -> e.putInt(type.toString(), v) }
        e.apply()
    }

    /** Keep this phone silent (the PC plays the sound), or not. */
    fun setQuiet(context: Context, on: Boolean) {
        app = context.applicationContext
        if (active == on) {
            if (on) apply()
            return
        }
        active = on
        turn++
        moving = false
        ready = false
        ControlService.instance?.catchVolumeKeys(on)
        if (on) {
            moves.clear()
            listen(true)
            apply()
        } else {
            release()
        }
    }

    /** The user asks again, or the session ended: moving media is worth another try. */
    fun forgetStuck() {
        stuckOn = null
        moves.clear()
    }

    /** A volume button while [active]. Any thread. */
    fun step(by: Int) {
        onVolume?.invoke(by)
    }

    private fun apply() {
        val context = app ?: return
        if (!active) return
        val out = output(context) ?: return
        if (out.type in BLUETOOTH) {
            move(context, out)
        } else {
            mute(context, out)
            if (!moving) becomeReady()
        }
    }

    private fun becomeReady() {
        if (ready) return
        ready = true
        main.post { onChange?.invoke() }
    }

    /** Whether media can be moved off Bluetooth: the permissions for it. */
    fun mayMove(context: Context) = Build.VERSION.SDK_INT < 31 || PERMISSIONS.all {
        context.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED
    }

    val PERMISSIONS = if (Build.VERSION.SDK_INT >= 31) {
        arrayOf(Manifest.permission.BLUETOOTH_CONNECT, Manifest.permission.BLUETOOTH_SCAN)
    } else {
        emptyArray()
    }

    /** Media plays on Bluetooth now. */
    fun onBluetooth(context: Context) = output(context)?.type in BLUETOOTH

    private fun mute(context: Context, out: AudioDeviceInfo) {
        val am = audio(context)
        val v = level(am)
        if (out.type !in muted) {
            muted[out.type] = v
            save()
            Log.i(TAG, "mirror audio: muted the ${out.productName} (was $v)")
        }
        if (v > 0) setLevel(am, 0)
    }

    @SuppressLint("MissingPermission") // checked
    private fun prepare(context: Context) {
        if (Build.VERSION.SDK_INT < 31 || !mayMove(context)) return
        if (router == null) {
            val r = MediaRouter2.getInstance(context)
            // Registered while the process lives: without it the list of routes is empty.
            r.registerRouteCallback(
                context.mainExecutor, object : MediaRouter2.RouteCallback() {},
                RouteDiscoveryPreference.Builder(listOf(MediaRoute2Info.FEATURE_LIVE_AUDIO), false).build(),
            )
            r.registerControllerCallback(context.mainExecutor, object : MediaRouter2.ControllerCallback() {
                override fun onControllerUpdated(controller: MediaRouter2.RoutingController) {
                    if (active) changed()
                }
            })
            router = r
        }
        if (!a2dpAsked) {
            val adapter = context.getSystemService(BluetoothManager::class.java)?.adapter
            a2dpAsked = adapter?.getProfileProxy(context, object : BluetoothProfile.ServiceListener {
                override fun onServiceConnected(profile: Int, proxy: BluetoothProfile) {
                    a2dp = proxy as? BluetoothA2dp
                }

                override fun onServiceDisconnected(profile: Int) {
                    a2dp = null
                    a2dpAsked = false
                }
            }, BluetoothProfile.A2DP) == true
        }
    }

    @SuppressLint("MissingPermission") // checked
    private fun streaming(): Boolean = runCatching {
        a2dp?.let { p -> p.connectedDevices.any { p.isA2dpPlaying(it) } }
    }.getOrNull() ?: true // unknown: wait it out

    /** [type]s, as [MediaRoute2Info] numbers them: the same as [AudioDeviceInfo]'s. */
    private fun route(types: Set<Int>): Boolean {
        if (Build.VERSION.SDK_INT < 31) return false
        val r = router ?: return false
        val to = r.routes.firstOrNull { it.isSystemRoute && it.type(types) } ?: return false
        return runCatching { r.transferTo(to) }.onFailure { Log.w(TAG, "mirror audio: couldn't move the sound", it) }.isSuccess
    }

    @SuppressLint("NewApi") // callers are on 31+
    private fun MediaRoute2Info.type(types: Set<Int>) =
        if (Build.VERSION.SDK_INT >= 34) type in types
        // Older: the type isn't public. The phone itself is the default route.
        else (id.contains("DEFAULT_ROUTE") || id.contains("BUILTIN")) == (AudioDeviceInfo.TYPE_BUILTIN_SPEAKER in types)

    private val PHONE = setOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)

    /** Media off Bluetooth, onto the muted speaker. */
    private fun move(context: Context, from: AudioDeviceInfo) {
        if (moving || stuckOn != null) return
        val now = SystemClock.uptimeMillis()
        while (moves.isNotEmpty() && now - moves.first() > MOVES_MS) moves.removeFirst()
        if (moves.size >= MAX_MOVES || !mayMove(context) || Build.VERSION.SDK_INT < 31) {
            Log.w(TAG, "mirror audio: couldn't move the sound off the ${name(from)}; it stays there")
            stuckOn = name(from)
            ready = false
            main.post { onChange?.invoke() }
            return
        }
        moves.addLast(now)
        moving = true
        prepare(context)
        if (!moved) bluetoothLevel = level(audio(context))
        val t = turn
        val wasReady = ready
        if (wasReady) {
            // The PC is playing: it stops first (see the class).
            ready = false
            main.post { onChange?.invoke() }
        }
        main.postDelayed({
            if (t != turn) return@postDelayed
            val asked = route(PHONE)
            val started = SystemClock.uptimeMillis()
            var mutedAt = 0L
            val check = object : Runnable {
                override fun run() {
                    if (t != turn) return
                    val out = output(context)
                    val ms = SystemClock.uptimeMillis() - started
                    when {
                        out != null && out.type !in BLUETOOTH -> {
                            if (mutedAt == 0L) {
                                mutedAt = ms + 1
                                moved = true
                                mute(context, out)
                            }
                            if (streaming() && ms - mutedAt < STREAM_STOPS_MS) {
                                main.postDelayed(this, 20)
                            } else {
                                moving = false
                                Log.i(TAG, "mirror audio: moved off the ${name(from)} in $mutedAt ms, its stream stopped at $ms ms (try ${moves.size})")
                                becomeReady()
                            }
                        }
                        // Nothing to ask for yet (the routes are still coming): again soon.
                        ms < (if (asked) 1_500 else 150) -> main.postDelayed(this, 10)
                        else -> {
                            moving = false
                            apply()
                        }
                    }
                }
            }
            check.run()
        }, if (wasReady) PC_STOPS_MS else 0)
    }

    /** The sound comes back to this phone: its volume, and Bluetooth. */
    private fun release() {
        val context = app ?: return
        val t = turn
        val out = output(context)
        if (moved && out != null && out.type !in BLUETOOTH && bluetoothConnected(context)) {
            // Once the PC has stopped. The speaker stays muted, so nothing
            // is heard from it as media moves away: its volume is put back
            // when it's next the one playing.
            main.postDelayed({
                if (t != turn) return@postDelayed
                route(BLUETOOTH)
                done(t, 1_000)
            }, 300)
        } else {
            done(t, 0)
        }
        moved = false
    }

    private fun done(t: Int, wait: Long) {
        main.postDelayed({
            if (t != turn) return@postDelayed
            val context = app ?: return@postDelayed
            val am = audio(context)
            if (onBluetooth(context)) {
                if (bluetoothLevel > 0 && level(am) == 0) setLevel(am, bluetoothLevel)
                Log.i(TAG, "mirror audio: sound back on Bluetooth")
            }
            bluetoothLevel = -1
            putBack()
            listen(muted.isNotEmpty())
        }, wait)
    }

    /** The current output's volume, if Nudge muted it. */
    private fun putBack() {
        val context = app ?: return
        val out = output(context) ?: return
        val before = muted.remove(out.type) ?: return
        save()
        val am = audio(context)
        // Only if still at 0: the user didn't turn it up themselves.
        if (level(am) == 0) setLevel(am, before)
        Log.i(TAG, "mirror audio: volume back to $before")
    }

    private val recheck = Runnable {
        val context = app ?: return@Runnable
        if (active || stuckOn != null) {
            // The headphones it's stuck on are gone.
            if (stuckOn != null && !bluetoothConnected(context)) {
                forgetStuck()
                onChange?.invoke()
            }
            apply()
        } else {
            putBack()
            listen(muted.isNotEmpty())
        }
    }

    /** Media moves to a new output a moment after it appears. */
    private fun changed() {
        main.removeCallbacks(recheck)
        main.postDelayed(recheck, 300)
    }

    /** Watches outputs coming and going, and the volume. */
    private fun listen(on: Boolean) {
        val context = app ?: return
        val am = audio(context)
        val wanted = on || stuckOn != null
        if (wanted && devices == null) {
            devices = object : AudioDeviceCallback() {
                override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>?) = changed()
                override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>?) = changed()
            }.also { am.registerAudioDeviceCallback(it, main) }
            volume = object : BroadcastReceiver() {
                override fun onReceive(c: Context, i: Intent) {
                    if (!active || i.getIntExtra("android.media.EXTRA_VOLUME_STREAM_TYPE", -1) != AudioManager.STREAM_MUSIC) return
                    val out = output(context) ?: return
                    if (out.type in BLUETOOTH || out.type !in muted || level(am) == 0) return
                    // Turned up here: silent again, and the PC is turned up
                    // instead (one step: this may be a slider dragged far).
                    setLevel(am, 0)
                    step(1)
                }
            }.also {
                ContextCompat.registerReceiver(context, it, IntentFilter(VOLUME_CHANGED), ContextCompat.RECEIVER_NOT_EXPORTED)
            }
        } else if (!wanted) {
            devices?.let { am.unregisterAudioDeviceCallback(it) }
            devices = null
            volume?.let { runCatching { context.unregisterReceiver(it) } }
            volume = null
        }
    }
}
