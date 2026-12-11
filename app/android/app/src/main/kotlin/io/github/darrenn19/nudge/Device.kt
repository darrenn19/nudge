package io.github.darrenn19.nudge

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.provider.Settings
import java.io.File

/** This phone's name and folders, as the core and the app both see them. */
object Device {
    /** The name the user gave the phone (Settings → About phone), else the model. */
    fun name(context: Context): String {
        val named = Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
        if (!named.isNullOrBlank()) return named
        val model = Build.MODEL ?: "Android phone"
        val maker = Build.MANUFACTURER ?: ""
        return if (model.startsWith(maker, ignoreCase = true)) model else "$maker $model".trim()
    }

    /** Identity and paired devices (the app's `dataDir()`). */
    fun dataDir(context: Context): File = context.filesDir

    /** Download/Nudge, as the app asks for it, before checking it's writable. */
    @Suppress("DEPRECATION") // Still the only way to get the shared Downloads path.
    fun wantedDownloads(): File =
        File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "Nudge")

    /**
     * Where received files go: Download/Nudge, or the app's own folder if
     * that isn't writable (Android 10 without storage permission). Same as
     * the app's `downloadDir()`.
     */
    fun downloads(context: Context): File {
        val wanted = wantedDownloads()
        if (writable(wanted)) return wanted
        return File(context.getExternalFilesDir(null) ?: context.filesDir, "Received")
    }

    private fun writable(dir: File): Boolean = runCatching {
        dir.mkdirs()
        val probe = File(dir, ".nudge-write-test")
        probe.writeText("")
        probe.delete()
        true
    }.getOrDefault(false)

    /**
     * The Wi-Fi connection now, for the app's connection panel: signal,
     * link rates, band. Empty when not on Wi-Fi. The network's name needs
     * location access, so it's often missing.
     */
    fun wifiInfo(context: Context): Map<String, Any?> {
        val connectivity = context.getSystemService(ConnectivityManager::class.java)
        val caps = connectivity?.getNetworkCapabilities(connectivity.activeNetwork)
        val onWifi = caps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true
        if (!onWifi) return mapOf("wifi" to false)
        val fromCaps = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) caps?.transportInfo as? WifiInfo else null
        @Suppress("DEPRECATION") // The fallback before Android 10.
        val info: WifiInfo? = fromCaps
            ?: (context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager)?.connectionInfo
        if (info == null) return mapOf("wifi" to true)
        // Without location access Android says "<unknown ssid>".
        val ssid = info.ssid?.trim('"')?.takeUnless { it.isBlank() || it == WifiManager.UNKNOWN_SSID }
        val standard = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            when (info.wifiStandard) {
                ScanResultStandards.LEGACY -> "Wi-Fi 1-3"
                ScanResultStandards.N -> "Wi-Fi 4"
                ScanResultStandards.AC -> "Wi-Fi 5"
                ScanResultStandards.AX -> "Wi-Fi 6"
                ScanResultStandards.BE -> "Wi-Fi 7"
                else -> null
            }
        } else {
            null
        }
        return mapOf(
            "wifi" to true,
            "name" to ssid,
            "rssi" to info.rssi.takeIf { it in -126..0 },
            "rxMbps" to (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) info.rxLinkSpeedMbps else info.linkSpeed).takeIf { it > 0 },
            "txMbps" to (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) info.txLinkSpeedMbps else info.linkSpeed).takeIf { it > 0 },
            "mhz" to info.frequency.takeIf { it > 0 },
            "standard" to standard,
        )
    }

    /** `ScanResult.WIFI_STANDARD_*`, by value (some aren't in older SDKs). */
    private object ScanResultStandards {
        const val LEGACY = 1
        const val N = 4
        const val AC = 5
        const val AX = 6
        const val BE = 8
    }

    private var multicastLock: WifiManager.MulticastLock? = null

    /** Android filters multicast on Wi-Fi unless an app holds this; without it, discovery hears nothing. */
    @Synchronized
    fun holdMulticast(context: Context) {
        if (multicastLock?.isHeld == true) return
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        multicastLock = wifi.createMulticastLock("nudge-discovery").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    @Synchronized
    fun releaseMulticast() {
        multicastLock?.takeIf { it.isHeld }?.release()
        multicastLock = null
    }
}
