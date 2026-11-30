package io.github.darrenn19.nudge

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.OrientationEventListener

/**
 * Notices the user turning the phone in their hand after the PC's rotate
 * button turned its screen, so auto-rotate takes over again.
 *
 * The button goes first: how the phone is held when it's pressed may be at
 * odds with what it chose, and that changes nothing. Only holding it another
 * way than then counts, once it has settled ([SETTLE_MS]) and no sooner than
 * [QUIET_MS] after the button (a phone being put down or shifted). Lying
 * flat, upside down or in between (no clear way) is no turn.
 *
 * Main thread.
 */
class TurnWatch(context: Context, private val onTurned: () -> Unit) {
    companion object {
        private const val QUIET_MS = 250L
        private const val SETTLE_MS = 250L

        /** This close to upright or on a side is clearly that, degrees. */
        private const val CLEAR = 30

        /** How the phone is held, as a quarter turn (0 upright, 1 and 3 on its sides); null: not clear. */
        private fun quarter(angle: Int): Int? {
            if (angle < 0) return null // flat (ORIENTATION_UNKNOWN)
            val q = ((angle + 45) / 90) % 4
            val off = Math.abs((angle - q * 90 + 540) % 360 - 180)
            return q.takeIf { off <= CLEAR && q != 2 }
        }
    }

    private val main = Handler(Looper.getMainLooper())
    private val sensor = object : OrientationEventListener(context) {
        override fun onOrientationChanged(angle: Int) = held(angle)
    }

    private var running = false

    /** How it's held now; null: not clear. */
    private var now: Int? = null

    /** How it was held when the button was pressed. */
    private var before = 0
    private var pressedAt = 0L

    /**
     * The button was pressed. [screen]: how the phone was held going by its
     * screen then, if it isn't clear (flat) and wasn't known before.
     */
    fun pressed(screen: Int) {
        before = now ?: if (running) before else screen
        pressedAt = SystemClock.uptimeMillis()
        main.removeCallbacks(check)
        // Not known yet: the first readings, right after, are still "before".
        learning = !running
        if (!running) {
            running = true
            sensor.enable()
        }
    }

    private var learning = false

    fun stop() {
        running = false
        now = null
        sensor.disable()
        main.removeCallbacks(check)
    }

    /** A reading: the phone turned this far clockwise, degrees; -1: flat. */
    fun held(angle: Int) {
        if (!running) return
        val q = quarter(angle)
        if (learning && q != null) {
            learning = false
            if (SystemClock.uptimeMillis() - pressedAt < 500) before = q
        }
        if (q == now) return
        now = q
        main.removeCallbacks(check)
        if (q == null || q == before) return
        val quiet = pressedAt + QUIET_MS - SystemClock.uptimeMillis()
        main.postDelayed(check, maxOf(SETTLE_MS, quiet))
    }

    private val check = Runnable { if (running && now != null && now != before) onTurned() }
}
