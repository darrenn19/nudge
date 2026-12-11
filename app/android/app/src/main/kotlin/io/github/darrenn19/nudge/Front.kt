package io.github.darrenn19.nudge

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager

/** Whether an app's screen keeps one orientation, from what it declares. */
class Front(context: Context) {
    private val packages = context.packageManager

    private val home: String? by lazy {
        val i = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
        packages.resolveActivity(i, PackageManager.MATCH_DEFAULT_ONLY)?.activityInfo?.packageName
    }

    /**
     * True (portrait or landscape only), false (it turns), null if [cls]
     * isn't one of [pkg]'s screens (a dialog, a popup: the screen under it
     * still counts). The home screen counts as upright (One UI asks for that
     * at run time).
     */
    fun fixed(pkg: String, cls: String): Boolean? {
        if (pkg == home) return true
        fun info(c: String) = runCatching { packages.getActivityInfo(ComponentName(pkg, c), 0) }.getOrNull()
        var info = info(cls) ?: return null
        // An alias (a launcher icon's, often): the screen it stands for.
        info.targetActivity?.let { target -> info(target)?.let { info = it } }
        return info.screenOrientation in FIXED
    }

    /** [fixed] for [pkg]'s main screen (the one its icon opens). */
    fun mainFixed(pkg: String): Boolean? {
        if (pkg == home) return true
        val main = packages.getLaunchIntentForPackage(pkg)?.component ?: return null
        return fixed(main.packageName, main.className)
    }

    fun label(pkg: String): String =
        runCatching { packages.getApplicationLabel(packages.getApplicationInfo(pkg, 0)).toString() }.getOrDefault(pkg)

    private companion object {
        /** Screen orientations that don't turn with the phone. */
        val FIXED = setOf(
            ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE,
            ActivityInfo.SCREEN_ORIENTATION_PORTRAIT,
            ActivityInfo.SCREEN_ORIENTATION_NOSENSOR,
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE,
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT,
            ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE,
            ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT,
            ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE,
            ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT,
            ActivityInfo.SCREEN_ORIENTATION_LOCKED,
        )
    }
}
