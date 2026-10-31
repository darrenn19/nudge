package io.github.darrenn19.nudge

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log

/**
 * Where this phone's media sound plays, and keeping the speaker quiet
 * while a PC plays it (screen mirroring's "Play phone audio on this PC").
 * Main thread only.
 *
 * Only a speaker is ever muted. Headphones keep the sound ([headphones]):
 * they're often the same pair the PC plays to, which plays one device at a
 * time and would stay with the phone, and over Bluetooth the phone's volume
 * is the headphones' own, so muting the phone would mute the PC too.
 *
 * Android keeps a volume per output, and the media volume can only be set
 * for the one playing now. So the muted output is remembered and its
 * volume put back once it plays again (headphones connected meanwhile),
 * and only if still at 0 (the user didn't turn it up themselves).
 */
object PhoneSound {
    private const val TAG = "Nudge"

    private val HEADPHONES = setOf(
        AudioDeviceInfo.TYPE_WIRED_HEADSET,
        AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
        AudioDeviceInfo.TYPE_USB_HEADSET,
        AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
        AudioDeviceInfo.TYPE_HEARING_AID,
        AudioDeviceInfo.TYPE_BLE_HEADSET,
        AudioDeviceInfo.TYPE_BLE_SPEAKER,
    )

    private val MEDIA = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build()
    private val main = Handler(Looper.getMainLooper())

    private var app: Context? = null

    /** The PC plays the sound: a speaker stays silent. */
    private var quiet = false

    /** Muted by Nudge: the output's ID and its volume before. */
    private var muted: Pair<Int, Int>? = null

    private var callback: AudioDeviceCallback? = null

    /** Told when the outputs change (headphones on or off), after [quiet] was applied. */
    var onChange: (() -> Unit)? = null

    /** Where media plays now. */
    fun output(context: Context): AudioDeviceInfo? {
        val am = context.getSystemService(AudioManager::class.java)
        if (Build.VERSION.SDK_INT >= 33) {
            runCatching { am.getAudioDevicesForAttributes(MEDIA).firstOrNull() }.getOrNull()?.let { return it }
        }
        // Older: connected headphones take media.
        val outs = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        return outs.firstOrNull { it.type in HEADPHONES }
            ?: outs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }
    }

    /** The headphones media plays on now (their name), or null. */
    fun headphones(context: Context): String? {
        val out = output(context) ?: return null
        if (out.type !in HEADPHONES) return null
        val name = out.productName?.toString()?.trim().orEmpty()
        return if (name.isEmpty() || name == Build.MODEL) "headphones" else name
    }

    /** Keep the speaker silent (the PC plays the sound), or not. */
    fun setQuiet(context: Context, on: Boolean) {
        app = context.applicationContext
        quiet = on
        apply()
    }

    private fun apply() {
        val context = app ?: return
        val am = context.getSystemService(AudioManager::class.java)
        val out = output(context)
        val m = muted
        if (quiet && out != null && out.type !in HEADPHONES) {
            if (m == null) {
                muted = out.id to am.getStreamVolume(AudioManager.STREAM_MUSIC)
                runCatching { am.setStreamVolume(AudioManager.STREAM_MUSIC, 0, 0) }
                Log.i(TAG, "mirror audio: muted the ${out.productName} (was ${muted?.second})")
            }
        } else if (m != null && out?.id == m.first) {
            if (am.getStreamVolume(AudioManager.STREAM_MUSIC) == 0) {
                runCatching { am.setStreamVolume(AudioManager.STREAM_MUSIC, m.second, 0) }
            }
            muted = null
            Log.i(TAG, "mirror audio: volume back to ${m.second}")
        }
        // Watch while there's something to do when headphones come or go.
        val watch = quiet || muted != null
        if (watch && callback == null) {
            val cb = object : AudioDeviceCallback() {
                override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>?) = changed()
                override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>?) = changed()
            }
            callback = cb
            am.registerAudioDeviceCallback(cb, main)
        } else if (!watch) {
            callback?.let { am.unregisterAudioDeviceCallback(it) }
            callback = null
        }
    }

    private val recheck = Runnable {
        apply()
        onChange?.invoke()
    }

    /** Media moves to the new output a moment after it appears. */
    private fun changed() {
        main.removeCallbacks(recheck)
        main.postDelayed(recheck, 500)
    }
}
