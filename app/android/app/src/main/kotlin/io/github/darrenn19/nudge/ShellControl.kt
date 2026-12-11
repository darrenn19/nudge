package io.github.darrenn19.nudge

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.PointF
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.Parcel
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import android.view.InputEvent
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.view.WindowManager

/**
 * Remote control through [ShellHelper]: real touches and key presses, as if
 * from this phone's own screen and a keyboard, with no accessibility switch.
 *
 * Every event is played as it comes: no gestures to queue, so nothing waits
 * for the one before, and fingers don't cancel each other.
 *
 * Text and Enter go through [ControlService] when that's connected too (it
 * types as an on-screen keyboard does, in any language, and finds a chat's
 * Send button); otherwise as key presses.
 *
 * Everything runs on one thread of its own.
 */
@SuppressLint("StaticFieldLeak") // the application's context
object ShellControl : ControlTarget {
    private const val TAG = "Nudge"

    // As ControlService's, where they're explained.
    private const val SWIPE_GAIN = 1.5f
    private const val SWIPE_START_MM = 0.25f
    private const val PAN_IDLE_MS = 400L
    private const val SCROLL_IDLE_MS = 150L
    private const val NOTCH_DP = 64f
    private const val EDGE = 0.03f
    private const val SHIFT = 1
    private const val CTRL = 2

    /** Fingers of our own (the PC's are 0-255). */
    private const val SCROLLER = 1000
    private const val PINCH_A = 1001
    private const val PINCH_B = 1002
    private const val LONG = 1003

    @Volatile
    private var helper: IBinder? = null
    private lateinit var context: Context
    private val handler by lazy {
        Handler(HandlerThread("nudge-shell", android.os.Process.THREAD_PRIORITY_URGENT_DISPLAY).apply { start() }.looper)
    }

    val connected: Boolean get() = helper != null

    /** From [ShellProvider], once the helper has checked in. */
    fun attach(app: Context, binder: IBinder) {
        context = app
        val linked = runCatching {
            binder.linkToDeath({
                if (helper === binder) {
                    helper = null
                    handler.post { forget() }
                    Log.i(TAG, "control: the helper is gone")
                }
            }, 0)
        }
        if (linked.isFailure) return
        helper = binder
        Log.i(TAG, "control: the helper is here")
        // Android leaves the control service unconnected after killing Nudge
        // under it. It gets a moment to connect by itself first.
        Handler(Looper.getMainLooper()).postDelayed({
            if (helper === binder && ControlService.stuck(app)) {
                Log.i(TAG, "control: the switch is on but not connected; reconnecting it")
                send(ShellHelper.RECONNECT) {}
            }
        }, 6000)
    }

    private fun send(code: Int, fill: (Parcel) -> Unit) {
        val b = helper ?: return
        val data = Parcel.obtain()
        try {
            fill(data)
            b.transact(code, data, null, IBinder.FLAG_ONEWAY)
        } catch (e: Exception) {
            Log.w(TAG, "control: helper", e)
        } finally {
            data.recycle()
        }
    }

    private fun inject(e: InputEvent) = send(ShellHelper.INJECT) { it.writeParcelable(e, 0) }

    private fun command(what: Int) = send(ShellHelper.COMMAND) { it.writeInt(what) }

    /** The screen in front: its package and class. Waits for the helper: not on the main thread. */
    fun front(): Pair<String, String>? {
        val b = helper ?: return null
        val data = Parcel.obtain()
        val reply = Parcel.obtain()
        return try {
            b.transact(ShellHelper.FRONT, data, reply, 0)
            reply.readString()?.let(android.content.ComponentName::unflattenFromString)?.let { it.packageName to it.className }
        } catch (e: Exception) {
            null
        } finally {
            data.recycle()
            reply.recycle()
        }
    }

    // ---- Fingers ----

    /** [slot]: its number for Android, small and kept while it's down. */
    private class Finger(val id: Int, val slot: Int, var x: Float, var y: Float) {
        var heardAt = SystemClock.uptimeMillis()
    }

    /** Those down, in the order they went down. */
    private val fingers = ArrayList<Finger>()
    private var downAt = 0L
    private var width = 1f
    private var height = 1f

    private fun measure() {
        val wm = context.getSystemService(WindowManager::class.java)
        if (Build.VERSION.SDK_INT >= 30) {
            val b = wm.maximumWindowMetrics.bounds
            width = b.width().toFloat()
            height = b.height().toFloat()
        } else {
            val p = android.graphics.Point()
            @Suppress("DEPRECATION")
            wm.defaultDisplay.getRealSize(p)
            width = p.x.toFloat()
            height = p.y.toFloat()
        }
    }

    private fun px(x: Float, y: Float) = PointF(x.coerceIn(0f, 1f) * (width - 1), y.coerceIn(0f, 1f) * (height - 1))

    private fun motion(action: Int) {
        val n = fingers.size
        if (n == 0) return
        val props = Array(n) { i ->
            MotionEvent.PointerProperties().apply {
                id = fingers[i].slot
                toolType = MotionEvent.TOOL_TYPE_FINGER
            }
        }
        val at = Array(n) { i ->
            MotionEvent.PointerCoords().apply {
                x = fingers[i].x
                y = fingers[i].y
                pressure = 1f
                size = 0.1f
            }
        }
        val e = MotionEvent.obtain(
            downAt, SystemClock.uptimeMillis(), action, n, props, at,
            0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0,
        )
        inject(e)
        e.recycle()
    }

    private fun find(id: Int) = fingers.firstOrNull { it.id == id }

    private fun down(id: Int, p: PointF) {
        up(id) // if its "up" was lost
        val slot = (0..31).firstOrNull { s -> fingers.none { it.slot == s } } ?: return
        if (fingers.isEmpty()) downAt = SystemClock.uptimeMillis()
        fingers.add(Finger(id, slot, p.x, p.y))
        motion(
            if (fingers.size == 1) MotionEvent.ACTION_DOWN
            else MotionEvent.ACTION_POINTER_DOWN or ((fingers.size - 1) shl MotionEvent.ACTION_POINTER_INDEX_SHIFT),
        )
    }

    private fun move(id: Int, p: PointF) {
        val f = find(id) ?: return
        f.heardAt = SystemClock.uptimeMillis()
        if (f.x == p.x && f.y == p.y) return
        f.x = p.x
        f.y = p.y
        motion(MotionEvent.ACTION_MOVE)
    }

    private fun up(id: Int) {
        val i = fingers.indexOfFirst { it.id == id }
        if (i < 0) return
        motion(
            if (fingers.size == 1) MotionEvent.ACTION_UP
            else MotionEvent.ACTION_POINTER_UP or (i shl MotionEvent.ACTION_POINTER_INDEX_SHIFT),
        )
        fingers.removeAt(i)
    }

    /** Everything up, as cancelled: nothing gets pressed by it. */
    private fun cancelAll() {
        motion(MotionEvent.ACTION_CANCEL)
        forget()
    }

    private fun forget() {
        fingers.clear()
        scrolling = false
        pinch = null
        longHeld = false
        waiting = PointF()
    }

    private fun pcFingerDown() = fingers.any { it.id < SCROLLER }

    private fun act(block: () -> Unit) {
        handler.post {
            if (!connected) return@post
            runCatching(block).onFailure { Log.w(TAG, "control: input", it) }
        }
    }

    override fun touch(pointer: Int, action: Int, x: Float, y: Float) = act {
        when (action) {
            0 -> {
                endScroll()
                endPinch()
                if (!pcFingerDown()) measure()
                down(pointer, px(x, y))
            }
            1 -> move(pointer, px(x, y))
            2 -> {
                move(pointer, px(x, y))
                up(pointer)
            }
            3 -> if (fingers.size == 1 && find(pointer) != null) cancelAll() else up(pointer)
        }
    }

    override fun liftIfQuiet(quietMs: Long) = act {
        val now = SystemClock.uptimeMillis()
        for (f in fingers.filter { it.id < SCROLLER && now - it.heardAt >= quietMs }) up(f.id)
    }

    override fun release() = act { cancelAll() }

    // ---- Scrolling ----

    private var scrolling = false
    private var panning = false
    private var from = PointF()
    private var travel = PointF()
    private var slop: PointF? = null
    private var waiting = PointF()
    private var lastScroll = 0L

    private fun edgeX() = width * EDGE
    private fun edgeY() = height * EDGE

    override fun scroll(x: Float, y: Float, dx: Int, dy: Int) = act {
        if (pcFingerDown() || longHeld) return@act
        if (scrolling && panning) endScroll()
        val step = NOTCH_DP * context.resources.displayMetrics.density / 120f
        if (!scrolling) {
            endPinch()
            measure()
            from = px(x, y)
            scrolling = true
            panning = false
            down(SCROLLER, from)
        }
        val f = find(SCROLLER) ?: return@act
        var to = PointF(f.x - dx * step, f.y + dy * step)
        if (to.x !in edgeX()..(width - edgeX()) || to.y !in edgeY()..(height - edgeY())) {
            // Out of room: lift, and take hold again where scrolling started.
            up(SCROLLER)
            down(SCROLLER, from)
            to = PointF(
                (from.x - dx * step).coerceIn(edgeX(), width - edgeX()),
                (from.y + dy * step).coerceIn(edgeY(), height - edgeY()),
            )
        }
        move(SCROLLER, to)
        scrolled(SCROLL_IDLE_MS)
    }

    private fun perMm(): Float {
        val dm = context.resources.displayMetrics
        val dpi = ((dm.xdpi + dm.ydpi) / 2).takeIf { it in 100f..1000f } ?: dm.densityDpi.toFloat()
        return dpi / 25.4f * SWIPE_GAIN
    }

    override fun swipe(x: Float, y: Float, dxMm: Float, dyMm: Float) = act {
        if (dxMm == 0f && dyMm == 0f) {
            if (scrolling && panning) scrolled(PAN_IDLE_MS)
        } else if (scrolling && panning) {
            drag(x, y, dxMm * perMm(), dyMm * perMm())
        } else {
            waiting = PointF(waiting.x + dxMm, waiting.y + dyMm)
            if (Math.hypot(waiting.x.toDouble(), waiting.y.toDouble()) >= SWIPE_START_MM) {
                val w = waiting
                waiting = PointF()
                drag(x, y, w.x * perMm(), w.y * perMm())
            }
        }
    }

    override fun pan(x: Float, y: Float, fx: Float, fy: Float) = act {
        if (!scrolling) measure()
        drag(x, y, fx * width, fy * height)
    }

    /** A finger following the touchpad's, from exactly where the pointer is. */
    private fun drag(x: Float, y: Float, dx: Float, dy: Float) {
        if (pcFingerDown() || longHeld) return
        if (scrolling && !panning) endScroll()
        if (!scrolling) {
            endPinch()
            measure()
            from = px(x, y)
            // Right by the edge it's heading for: moved off it a little.
            if (Math.abs(dy) >= Math.abs(dx)) {
                from.y = if (dy < 0) from.y.coerceAtLeast(height * 0.05f) else from.y.coerceAtMost(height * 0.95f)
            } else {
                from.x = if (dx < 0) from.x.coerceAtLeast(width * 0.05f) else from.x.coerceAtMost(width * 0.95f)
            }
            travel = PointF()
            slop = null
            scrolling = true
            panning = true
            down(SCROLLER, from)
        }
        travel = PointF(travel.x + dx, travel.y + dy)
        // Android ignores a touch's first few mm: jumped at the first movement.
        val s = slop ?: run {
            val len = Math.hypot(travel.x.toDouble(), travel.y.toDouble()).toFloat()
            if (len < 0.5f) return@run PointF()
            val reach = ViewConfiguration.get(context).scaledTouchSlop + 2f
            val ax = Math.abs(travel.x)
            val ay = Math.abs(travel.y)
            when {
                ax > ay * 1.5f -> PointF(Math.copySign(reach, travel.x), 0f)
                ay > ax * 1.5f -> PointF(0f, Math.copySign(reach, travel.y))
                else -> PointF(travel.x / len * reach, travel.y / len * reach)
            }.also { slop = it }
        }
        move(
            SCROLLER,
            PointF(
                (from.x + s.x + travel.x).coerceIn(1f, width - 2),
                (from.y + s.y + travel.y).coerceIn(1f, height - 2),
            ),
        )
        scrolled(PAN_IDLE_MS)
    }

    override fun panEnd() = act {
        waiting = PointF()
        if (panning) endScroll()
        endPinch()
    }

    private fun scrolled(idle: Long) {
        lastScroll = SystemClock.uptimeMillis()
        handler.postDelayed({
            if (scrolling && SystemClock.uptimeMillis() - lastScroll >= idle) endScroll()
        }, idle)
    }

    private fun endScroll() {
        if (!scrolling) return
        scrolling = false
        up(SCROLLER)
    }

    // ---- Pinching ----

    private class Pinch(val centre: PointF, val half: Float, val axis: Double, val apart: Boolean) {
        var heardAt = SystemClock.uptimeMillis()
    }

    private var pinch: Pinch? = null

    /** See [ControlService]'s: the fingers start where there's room; only how much they move counts. */
    override fun pinch(x: Float, y: Float, scale: Float, angle: Float, dxMm: Float, dyMm: Float) = act {
        if (scale <= 0f) {
            pinch?.heardAt = SystemClock.uptimeMillis()
            return@act
        }
        if (pcFingerDown() || longHeld) return@act
        val p = pinch ?: startPinch(x, y, scale >= 1f)
        p.heardAt = SystemClock.uptimeMillis()
        val more = ViewConfiguration.get(context).scaledTouchSlop * (if (p.apart) 1f else -1f)
        val (a, b) = place(p, scale, angle, dxMm * perMm(), dyMm * perMm(), more)
        move(PINCH_A, a)
        move(PINCH_B, b)
    }

    private fun startPinch(x: Float, y: Float, apart: Boolean): Pinch {
        endScroll()
        measure()
        val density = context.resources.displayMetrics.density
        val span = if (Build.VERSION.SDK_INT >= 29) ViewConfiguration.get(context).scaledMinimumScalingSpan.toFloat() else 170f * density
        val min = maxOf(span, 130f * density) / 2f
        val c = px(x, y)
        val roomX = minOf(c.x - edgeX(), width - edgeX() - c.x)
        val roomY = minOf(c.y - edgeY(), height - edgeY() - c.y)
        val vertical = roomY >= roomX
        val most = if (vertical) height / 2 - edgeY() else width / 2 - edgeX()
        val half = minOf(min * (if (apart) 1.3f else 2.6f), maxOf(if (vertical) roomY else roomX, min * 1.15f), most)
        if (vertical) c.y = c.y.coerceIn(edgeY() + half, height - edgeY() - half)
        else c.x = c.x.coerceIn(edgeX() + half, width - edgeX() - half)
        val p = Pinch(c, half, if (vertical) Math.PI / 2 else 0.0, apart)
        val (a, b) = place(p, 1f, 0f, 0f, 0f, 0f)
        down(PINCH_A, a)
        down(PINCH_B, b)
        pinch = p
        watch(p)
        return p
    }

    private fun place(p: Pinch, scale: Float, angle: Float, dx: Float, dy: Float, more: Float): Pair<PointF, PointF> {
        val r = p.half * scale + more
        val ox = (Math.cos(p.axis + angle) * r).toFloat()
        val oy = (Math.sin(p.axis + angle) * r).toFloat()
        fun inside(x: Float, y: Float) = PointF(x.coerceIn(edgeX(), width - edgeX()), y.coerceIn(edgeY(), height - edgeY()))
        val cx = p.centre.x + dx
        val cy = p.centre.y + dy
        return inside(cx - ox, cy - oy) to inside(cx + ox, cy + oy)
    }

    private fun watch(p: Pinch) {
        handler.postDelayed({
            if (pinch === p) {
                if (SystemClock.uptimeMillis() - p.heardAt >= PAN_IDLE_MS) endPinch() else watch(p)
            }
        }, PAN_IDLE_MS)
    }

    private fun endPinch() {
        pinch ?: return
        pinch = null
        up(PINCH_B)
        up(PINCH_A)
    }

    // ---- Right click ----

    private var longHeld = false

    override fun longPress(x: Float, y: Float) = act {
        val service = ControlService.instance
        if (service != null && fingers.isEmpty()) {
            service.longPress(x, y) // what's there may do it without the wait
            return@act
        }
        if (pcFingerDown() || pinch != null || longHeld) return@act
        endScroll()
        measure()
        longHeld = true
        down(LONG, px(x, y))
        handler.postDelayed({
            longHeld = false
            up(LONG)
        }, ViewConfiguration.getLongPressTimeout() + 250L)
    }

    // ---- Keys ----

    private const val CTRL_ON = KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON
    private const val SHIFT_ON = KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_LEFT_ON

    private fun key(action: Int, code: Int, meta: Int) {
        val t = SystemClock.uptimeMillis()
        inject(KeyEvent(t, t, action, code, 0, meta, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD))
    }

    private fun press(code: Int, meta: Int = 0) {
        key(KeyEvent.ACTION_DOWN, code, meta)
        key(KeyEvent.ACTION_UP, code, meta)
    }

    override fun key(key: Int, mods: Int) = act {
        var meta = 0
        if (mods and SHIFT != 0) meta = meta or SHIFT_ON
        if (mods and CTRL != 0) meta = meta or CTRL_ON
        val service = ControlService.instance
        // Editing keys go the same way as letters, so they stay in order.
        if (key in 10..23 && service != null) {
            service.key(key, mods)
            return@act
        }
        when (key) {
            1 -> press(KeyEvent.KEYCODE_BACK)
            2 -> press(KeyEvent.KEYCODE_HOME)
            3 -> press(KeyEvent.KEYCODE_APP_SWITCH)
            4 -> command(1)
            5 -> command(2)
            8 -> press(KeyEvent.KEYCODE_POWER)
            9 -> command(3)
            10 -> press(KeyEvent.KEYCODE_ENTER, meta)
            11 -> press(KeyEvent.KEYCODE_DEL, meta)
            12 -> press(KeyEvent.KEYCODE_FORWARD_DEL, meta)
            13 -> press(KeyEvent.KEYCODE_DPAD_LEFT, meta)
            14 -> press(KeyEvent.KEYCODE_DPAD_RIGHT, meta)
            15 -> press(KeyEvent.KEYCODE_DPAD_UP, meta)
            16 -> press(KeyEvent.KEYCODE_DPAD_DOWN, meta)
            17 -> press(KeyEvent.KEYCODE_MOVE_HOME, meta)
            18 -> press(KeyEvent.KEYCODE_MOVE_END, meta)
            20 -> press(KeyEvent.KEYCODE_A, CTRL_ON)
            21 -> press(KeyEvent.KEYCODE_C, CTRL_ON)
            22 -> press(KeyEvent.KEYCODE_X, CTRL_ON)
            23 -> press(KeyEvent.KEYCODE_V, CTRL_ON)
        }
    }

    private val keyMap by lazy { KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD) }

    override fun text(text: String) = act {
        val service = ControlService.instance
        if (service != null) {
            service.text(text)
            return@act
        }
        val events = keyMap.getEvents(text.toCharArray())
        if (events != null) {
            for (e in events) key(e.action, e.keyCode, e.metaState)
        } else {
            // No key types this (accents, emoji, other scripts): pasted.
            context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("Nudge", text))
            press(KeyEvent.KEYCODE_V, CTRL_ON)
        }
    }
}
