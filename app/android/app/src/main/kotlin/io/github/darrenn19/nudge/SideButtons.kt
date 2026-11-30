package io.github.darrenn19.nudge

import android.content.Context
import android.content.res.Resources
import android.hardware.display.DisplayManager
import android.os.Build
import android.util.Log
import android.view.Display
import android.view.Surface
import org.json.JSONObject

/**
 * Where this phone's physical side buttons are, for the PC to draw them on
 * the phone around the mirrored picture (`Input::Buttons`), where they are
 * in real life.
 *
 * Android has no public way to ask, so, best first:
 * 1. The system's own data: a phone whose fingerprint sensor is in its power
 *    key keeps that sensor's place in its resources (`config_sfps_sensor_props`):
 *    the power key, exactly. The volume keys still come from 2 or 3.
 * 2. A table shipped in the app (`assets/side_buttons.json`), by exact model,
 *    measured from makers' straight-on renders (`tools/side-buttons`).
 * 3. The maker's usual layout.
 *
 * Places are shares of the body's height from its top, held upright.
 */
object SideButtons {
    private const val TAG = "Nudge"

    private const val VOLUME_UP = 1
    private const val VOLUME_DOWN = 2
    private const val POWER = 3

    /** Edges, upright: 0 left, 1 top, 2 right, 3 bottom. */
    private const val LEFT = 0
    private const val RIGHT = 2

    /** One button: which, on which edge, from and to (share of the height from the top). */
    private data class Place(val button: Int, val edge: Int, val from: Float, val to: Float)

    /** A volume rocker from [from] to [to] (up on top), split in two. */
    private fun rocker(edge: Int, from: Float, to: Float): List<Place> {
        val mid = (from + to) / 2
        return listOf(Place(VOLUME_UP, edge, from, mid), Place(VOLUME_DOWN, edge, mid, to))
    }

    /** This phone's layout, upright, and where it came from (for the log). Worked out once. */
    @Volatile
    private var found: Pair<List<Place>, String>? = null

    private fun upright(context: Context): Pair<List<Place>, String> {
        found?.let { return it }
        val (table, source) = fromTable(context)?.let { it to "table" } ?: (maker() to "maker's usual layout")
        // The system's own power key place wins over the table's or the guess.
        val power = systemPower(context)
        val result = if (power != null) {
            (table.filter { it.button != POWER } + power) to "$source, power key from the system"
        } else {
            table to source
        }
        found = result
        Log.i(TAG, "side buttons (${Build.MANUFACTURER} ${Build.MODEL}, ${Build.DEVICE}): ${result.second}")
        return result
    }

    /**
     * The power key from the side fingerprint sensor's place, if the system
     * has one: `config_sfps_sensor_props`, "display, x, y, radius" in the
     * panel's pixels, upright (AOSP, Android 12+; empty on phones without
     * one, like the S24, whose sensor is under the screen).
     */
    private fun systemPower(context: Context): Place? = runCatching { readSystemPower(context) }.getOrNull()

    private fun readSystemPower(context: Context): Place? {
        val res = Resources.getSystem()
        val id = res.getIdentifier("config_sfps_sensor_props", "array", "android")
        if (id == 0) return null
        val item = res.getStringArray(id).firstOrNull() ?: return null
        val v = item.split(",").map { it.trim() }
        if (v.size < 4) return null
        val x = v[1].toFloat()
        val y = v[2].toFloat()
        val r = v[3].toFloat()
        val d = context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY) ?: return null
        // The panel's full size, upright (the sensor's place is given at it).
        val mode = d.supportedModes.maxByOrNull { it.physicalWidth * it.physicalHeight } ?: d.mode
        val w = minOf(mode.physicalWidth, mode.physicalHeight).toFloat()
        val h = maxOf(mode.physicalWidth, mode.physicalHeight).toFloat()
        if (y <= 0 || y >= h || r <= 0) return null
        // The key is at least about as long as the sensor in it.
        val half = maxOf(r, 0.03f * h)
        return Place(POWER, if (x < w / 2) LEFT else RIGHT, ((y - half) / h).coerceIn(0f, 1f), ((y + half) / h).coerceIn(0f, 1f))
    }

    /**
     * This model's entry in the shipped table: matched by device code
     * (`Build.DEVICE`), else by model number prefix (`Build.MODEL`).
     */
    private fun fromTable(context: Context): List<Place>? = runCatching { readTable(context) }
        .onFailure { Log.w(TAG, "side buttons: couldn't read the table", it) }
        .getOrNull()

    private fun readTable(context: Context): List<Place>? {
        val json = context.assets.open("side_buttons.json").bufferedReader().use { JSONObject(it.readText()) }
        val phones = json.getJSONArray("phones")
        val device = Build.DEVICE.lowercase()
        val model = Build.MODEL.uppercase()
        fun matches(p: JSONObject, key: String, test: (String) -> Boolean): Boolean {
            val list = p.optJSONArray(key) ?: return false
            return (0 until list.length()).any { test(list.getString(it)) }
        }
        val all = (0 until phones.length()).map { phones.getJSONObject(it) }
        val phone = all.firstOrNull { matches(it, "devices") { d -> d.lowercase() == device } }
            ?: all.firstOrNull { matches(it, "models") { m -> model.startsWith(m.uppercase()) } }
            ?: return null
        val buttons = phone.getJSONArray("buttons")
        return (0 until buttons.length()).flatMap { i ->
            val b = buttons.getJSONObject(i)
            val edge = if (b.getString("edge") == "left") LEFT else RIGHT
            val from = b.getDouble("from").toFloat()
            val to = b.getDouble("to").toFloat()
            when (b.getString("button")) {
                "volume" -> rocker(edge, from, to)
                "volume_up" -> listOf(Place(VOLUME_UP, edge, from, to))
                "volume_down" -> listOf(Place(VOLUME_DOWN, edge, from, to))
                "power" -> listOf(Place(POWER, edge, from, to))
                else -> emptyList() // a kind this version doesn't know
            }
        }.takeIf { it.isNotEmpty() }
    }

    /** The maker's usual layout, for phones not in the table. */
    private fun maker(): List<Place> {
        val maker = Build.MANUFACTURER.lowercase()
        val model = Build.MODEL.uppercase()
        return when {
            maker == "samsung" && model.startsWith("SM-F") ->
                rocker(RIGHT, 0.30f, 0.42f) + Place(POWER, RIGHT, 0.46f, 0.56f) // Fold/Flip
            maker == "samsung" ->
                rocker(RIGHT, 0.215f, 0.385f) + Place(POWER, RIGHT, 0.425f, 0.51f)
            // Pixel: power above the rocker, right side.
            maker == "google" ->
                listOf(Place(POWER, RIGHT, 0.22f, 0.31f)) + rocker(RIGHT, 0.36f, 0.52f)
            // OnePlus and Nothing: volume on the left, power on the right.
            maker == "oneplus" ->
                rocker(LEFT, 0.24f, 0.38f) + Place(POWER, RIGHT, 0.36f, 0.45f)
            maker == "nothing" ->
                rocker(LEFT, 0.24f, 0.38f) + Place(POWER, RIGHT, 0.33f, 0.41f)
            // Sony: the rocker above the power/fingerprint key, mid right.
            maker == "sony" ->
                rocker(RIGHT, 0.36f, 0.48f) + Place(POWER, RIGHT, 0.52f, 0.60f)
            // Xiaomi, Redmi, POCO, Motorola and most others.
            else ->
                rocker(RIGHT, 0.22f, 0.36f) + Place(POWER, RIGHT, 0.40f, 0.47f)
        }
    }

    /**
     * The buttons as the screen is turned now ([rotation]: `Surface.ROTATION_*`,
     * each a quarter turn the other way round): button, edge, from, to
     * (0..65535 from the edge's left or top end), flat, for `Core.mirrorButtons`.
     */
    fun places(context: Context, rotation: Int): IntArray {
        val turns = when (rotation) {
            Surface.ROTATION_90 -> 1
            Surface.ROTATION_180 -> 2
            Surface.ROTATION_270 -> 3
            else -> 0
        }
        val out = ArrayList<Int>()
        for (p in upright(context).first) {
            var edge = p.edge
            var from = p.from
            var to = p.to
            // Each quarter turn: an edge moves round one (right becomes top);
            // a top or bottom edge becoming a side one runs the other way.
            repeat(turns) {
                val flip = edge == 1 || edge == 3
                edge = (edge + 3) % 4
                if (flip) {
                    val f = 1 - to
                    to = 1 - from
                    from = f
                }
            }
            out += listOf(p.button, edge, (from * 65535).toInt(), (to * 65535).toInt())
        }
        return out.toIntArray()
    }
}
