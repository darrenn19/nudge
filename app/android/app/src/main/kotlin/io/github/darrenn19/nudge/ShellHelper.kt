package io.github.darrenn19.nudge

import android.annotation.SuppressLint
import android.os.Binder
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.Parcel
import android.util.Log
import android.view.InputEvent
import java.lang.reflect.Method
import kotlin.system.exitProcess

/**
 * The helper: not part of the app's process. A computer allowed to debug this
 * phone (USB debugging, the owner's choice) starts it as Android's "shell"
 * user, from this same APK:
 *
 *   CLASSPATH=<apk> app_process / io.github.darrenn19.nudge.ShellHelper
 *
 * Shell may inject touches and keys, so a PC can control the phone with no
 * permission given to Nudge at all, and Android killing Nudge for memory
 * doesn't take control with it. It ends when the phone restarts.
 *
 * It gives Nudge (and only Nudge: every call checks the caller) a binder
 * through [ShellProvider]. While it holds on to that provider, Android
 * counts Nudge as in use, and if Nudge is killed anyway it's started again;
 * not if the user stopped it: then the helper ends too.
 */
@SuppressLint("PrivateApi", "DiscouragedPrivateApi", "BlockedPrivateApi")
object ShellHelper {
    private const val TAG = "NudgeHelper"
    private const val PKG = "io.github.darrenn19.nudge"
    const val INJECT = IBinder.FIRST_CALL_TRANSACTION
    const val FRONT = INJECT + 1
    const val RECONNECT = INJECT + 2
    const val COMMAND = INJECT + 3

    private lateinit var apk: String

    @Volatile
    private var appUid = -1
    private val token = Binder()

    private val am: Any by lazy { Class.forName("android.app.ActivityManager").getMethod("getService").invoke(null)!! }
    private val atm: Any by lazy { Class.forName("android.app.ActivityTaskManager").getMethod("getService").invoke(null)!! }

    private val input: Pair<Any, Method> by lazy {
        val c = runCatching { Class.forName("android.hardware.input.InputManagerGlobal") }
            .getOrElse { Class.forName("android.hardware.input.InputManager") }
        c.getDeclaredMethod("getInstance").invoke(null)!! to
            c.getMethod("injectInputEvent", InputEvent::class.java, Int::class.javaPrimitiveType)
    }

    private val binder = object : Binder() {
        override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
            if (code < INJECT || code > COMMAND) return super.onTransact(code, data, reply, flags)
            if (getCallingUid() != appUid) throw SecurityException("not Nudge")
            // From here on as shell: the calls below are this process's own.
            val caller = clearCallingIdentity()
            try {
                when (code) {
                    INJECT -> {
                        @Suppress("DEPRECATION")
                        val e = data.readParcelable<InputEvent>(InputEvent::class.java.classLoader)
                        // 0: don't wait for the app to handle it.
                        runCatching { input.second.invoke(input.first, e, 0) }.onFailure { Log.w(TAG, "inject", it) }
                    }
                    FRONT -> reply?.writeString(runCatching { front() }.getOrNull())
                    RECONNECT -> Thread { runCatching { reconnect() }.onFailure { Log.w(TAG, "reconnect", it) } }.start()
                    COMMAND -> when (data.readInt()) {
                        1 -> run("cmd", "statusbar", "expand-notifications")
                        2 -> run("cmd", "statusbar", "expand-settings")
                        3 -> run("input", "keyevent", "--longpress", "KEYCODE_POWER")
                    }
                }
            } finally {
                restoreCallingIdentity(caller)
            }
            return true
        }
    }

    @JvmStatic
    fun main(args: Array<String>) {
        apk = System.getenv("CLASSPATH") ?: exitProcess(1)
        val uid = android.os.Process.myUid()
        if (uid != 2000 && uid != 0) exitProcess(1)
        Log.i(TAG, "started")
        var failed = 0
        var shortLives = 0
        while (true) {
            // An update moved the APK: this code is the old one's. The
            // package goes missing for a moment while it's replaced.
            val now = run("pm", "path", PKG).trim().removePrefix("package:")
            if (now != apk && now.startsWith("/")) {
                Log.i(TAG, "Nudge was updated; starting the new helper")
                relaunch(now)
                exitProcess(0)
            }
            val over = Object()
            var gone = false
            val attached = now == apk && runCatching {
                attach { synchronized(over) { gone = true; over.notifyAll() } }
            }.onFailure { Log.w(TAG, "attach", it) }.getOrDefault(false)
            if (!attached) {
                release()
                if (++failed >= 12) exitProcess(1)
                Thread.sleep(minOf(30_000L, 1000L shl minOf(failed, 5)))
                continue
            }
            failed = 0
            val since = android.os.SystemClock.elapsedRealtime()
            synchronized(over) { while (!gone) over.wait() }
            release()
            // The end's reason is written a moment after it.
            Thread.sleep(1500)
            if (userStopped()) {
                Log.i(TAG, "the user stopped Nudge; ending")
                exitProcess(0)
            }
            // Ending again and again right after it starts: something's wrong
            // with it, and starting it each time would only slow the phone.
            shortLives = if (android.os.SystemClock.elapsedRealtime() - since < 60_000) shortLives + 1 else 0
            if (shortLives >= 5) {
                Log.w(TAG, "Nudge keeps ending; leaving it")
                exitProcess(0)
            }
            Thread.sleep(2000L * shortLives)
            Log.i(TAG, "Nudge ended; starting it again")
        }
    }

    /** The new version's helper, in a session of its own. */
    private fun relaunch(path: String) {
        runCatching {
            ProcessBuilder(
                "sh", "-c",
                "CLASSPATH='$path' exec setsid app_process / ${ShellHelper::class.java.name} </dev/null >/dev/null 2>&1",
            ).start()
        }
    }

    /** Gives Nudge the binder (starting it if needed); [onDeath] once it's gone. */
    private fun attach(onDeath: () -> Unit): Boolean {
        val get = am.javaClass.methods.first { it.name == "getContentProviderExternal" }
        // (Android 8 and 9: no tag.)
        val holder = (
            if (get.parameterTypes.size == 4) get.invoke(am, ShellProvider.AUTHORITY, 0, token, TAG)
            else get.invoke(am, ShellProvider.AUTHORITY, 0, token)
            ) ?: return false
        val provider = holder.javaClass.getDeclaredField("provider").apply { isAccessible = true }.get(holder) ?: return false
        val extras = Bundle().apply { putBinder("helper", binder) }
        val calls = Class.forName("android.content.IContentProvider").methods.filter { it.name == "call" }
        val shell = "com.android.shell"
        val m = calls.first { it.parameterTypes.size == calls.maxOf { c -> c.parameterTypes.size } }
        val reply = when {
            Build.VERSION.SDK_INT >= 31 -> {
                val who = android.content.AttributionSource.Builder(android.os.Process.myUid()).setPackageName(shell).build()
                m.invoke(provider, who, ShellProvider.AUTHORITY, "attach", null, extras)
            }
            Build.VERSION.SDK_INT == 30 -> m.invoke(provider, shell, null, ShellProvider.AUTHORITY, "attach", null, extras)
            Build.VERSION.SDK_INT == 29 -> m.invoke(provider, shell, ShellProvider.AUTHORITY, "attach", null, extras)
            else -> m.invoke(provider, shell, "attach", null, extras)
        } as? Bundle ?: return false
        appUid = reply.getInt("uid", -1)
        val life = reply.getBinder("life") ?: return false
        life.linkToDeath({ onDeath() }, 0)
        Log.i(TAG, "attached to Nudge")
        return true
    }

    private fun release() {
        runCatching {
            val all = am.javaClass.methods
            val asUser = all.firstOrNull { it.name == "removeContentProviderExternalAsUser" }
            if (asUser != null) asUser.invoke(am, ShellProvider.AUTHORITY, token, 0)
            else all.first { it.name == "removeContentProviderExternal" }.invoke(am, ShellProvider.AUTHORITY, token)
        }
    }

    /** Nudge's last end was the user's doing ("Force stop", "Stop" among active apps), not an update's. */
    private fun userStopped(): Boolean {
        if (Build.VERSION.SDK_INT < 30) return false
        return runCatching {
            val m = am.javaClass.methods.first { it.name == "getHistoricalProcessExitReasons" }
            val slice = m.invoke(am, PKG, 0, 5, 0) ?: return@runCatching false
            val list = slice.javaClass.getMethod("getList").invoke(slice) as List<*>
            // Nudge's own process only.
            val last = list.filterIsInstance<android.app.ApplicationExitInfo>().firstOrNull { it.processName == PKG }
            last?.reason == android.app.ApplicationExitInfo.REASON_USER_REQUESTED &&
                last.description?.contains("pkg removed") != true
        }.getOrDefault(false)
    }

    /** "package/class" of the screen in front. */
    private fun front(): String? {
        val info = atm.javaClass.getMethod("getFocusedRootTaskInfo").invoke(atm) ?: return null
        return (info as android.app.TaskInfo).topActivity?.flattenToString()
    }

    /**
     * Android marked the control service crashed (Nudge was killed under it)
     * and won't connect it again, with its switch on: off and on again. Only
     * when it's on: the switch stays the owner's.
     */
    private fun reconnect() {
        val key = "enabled_accessibility_services"
        val on = run("settings", "get", "secure", key).trim()
        val all = on.split(':')
        if (all.none { it.startsWith("$PKG/") }) return
        val others = all.filterNot { it.startsWith("$PKG/") }.joinToString(":")
        Log.i(TAG, "reconnecting the control service")
        try {
            if (others.isEmpty()) run("settings", "delete", "secure", key) else run("settings", "put", "secure", key, others)
            Thread.sleep(800)
        } finally {
            // Both at once: without the others, Android may turn accessibility off as a whole.
            run("settings", "put", "secure", key, on)
            run("settings", "put", "secure", "accessibility_enabled", "1")
        }
    }

    private fun run(vararg command: String): String {
        val p = ProcessBuilder(*command).redirectErrorStream(true).start()
        val said = p.inputStream.bufferedReader().readText()
        p.waitFor()
        return said
    }
}
