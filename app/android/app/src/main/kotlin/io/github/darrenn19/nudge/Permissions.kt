package io.github.darrenn19.nudge

import android.Manifest
import android.app.AppOpsManager
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import androidx.core.app.NotificationManagerCompat

/**
 * Everything Nudge can be allowed, for the Settings screen: whether it is,
 * and the settings page where the user turns it on or off.
 *
 * Status: "on", "off", or "unknown" (Android doesn't say, e.g. Samsung's
 * "Never sleeping apps"). Only what this phone's Android version has is
 * listed.
 */
object Permissions {
    fun status(context: Context): List<Map<String, Any>> = buildList {
        fun add(key: String, on: Boolean?) = add(
            mapOf("key" to key, "status" to when (on) { true -> "on"; false -> "off"; null -> "unknown" }),
        )
        add("notifications", NotificationManagerCompat.from(context).areNotificationsEnabled())
        add("background", context.getSystemService(PowerManager::class.java)?.isIgnoringBatteryOptimizations(context.packageName) == true)
        if (samsung) add("sleeping", null)
        add("backgroundNotice", !serviceNoticeHidden(context))
        add("camera", granted(context, Manifest.permission.CAMERA))
        add("photos", Latest.allowed(context))
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) add("nearbyWifi", Hotspot.allowed(context))
        add("overlay", Settings.canDrawOverlays(context))
        add("accessibility", ClipWatch.accessibilityEnabled(context) && !ControlService.stuck(context))
        add("microphone", granted(context, Manifest.permission.RECORD_AUDIO))
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) add("bluetooth", granted(context, Manifest.permission.BLUETOOTH_CONNECT))
        add("screenWithoutAsking", projectMediaAllowed(context))
        add("logs", ClipWatch.canReadLogs(context))
    }

    /** The settings page for [key]. False if there's none to open. */
    fun open(context: Context, key: String): Boolean {
        val pkg = context.packageName
        val intent = when (key) {
            "notifications" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, pkg)
            } else {
                appInfo(pkg)
            }
            // The system's own yes/no while not exempt; the list once it is
            // (Android has no direct way back to "optimised").
            "background" -> if (context.getSystemService(PowerManager::class.java)?.isIgnoringBatteryOptimizations(pkg) == true) {
                Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
            } else {
                @Suppress("BatteryLife")
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$pkg"))
            }
            "sleeping" -> Intent("com.samsung.android.sm.ACTION_START_APP_POWER_MANAGEMENT_SETTING")
            "backgroundNotice" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, pkg)
                    .putExtra(Settings.EXTRA_CHANNEL_ID, Notifications.SERVICE_CHANNEL)
            } else {
                appInfo(pkg)
            }
            "overlay" -> Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:$pkg"))
            "accessibility" -> ControlService.settingsIntent(context)
            // Runtime permissions: Android has no public page for just one,
            // so App info, where "Permissions" is the first entry.
            "camera", "photos", "nearbyWifi", "microphone", "bluetooth" -> appInfo(pkg)
            else -> return false
        }.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (runCatching { context.startActivity(intent) }.isSuccess) return true
        // Some builds lack the exact page: App info always exists.
        return runCatching { context.startActivity(appInfo(pkg).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }.isSuccess
    }

    /** "1.2.0", for About. */
    fun version(context: Context): String =
        runCatching { context.packageManager.getPackageInfo(context.packageName, 0).versionName }.getOrNull() ?: ""

    private val samsung get() = Build.MANUFACTURER.equals("samsung", ignoreCase = true)

    private fun granted(context: Context, permission: String) =
        context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    private fun appInfo(pkg: String) = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$pkg"))

    /** The user switched off the "Running in background" notification. */
    private fun serviceNoticeHidden(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return false
        val channel = context.getSystemService(NotificationManager::class.java)
            ?.getNotificationChannel(Notifications.SERVICE_CHANNEL) ?: return false
        return channel.importance == NotificationManager.IMPORTANCE_NONE
    }

    /** Screen sharing without Android's question each time (granted with adb). */
    private fun projectMediaAllowed(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
        val ops = context.getSystemService(AppOpsManager::class.java) ?: return false
        val mode = runCatching {
            ops.unsafeCheckOpNoThrow("android:project_media", android.os.Process.myUid(), context.packageName)
        }.getOrDefault(AppOpsManager.MODE_DEFAULT)
        return mode == AppOpsManager.MODE_ALLOWED
    }
}
