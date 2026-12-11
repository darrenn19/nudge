package io.github.darrenn19.nudge

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.Binder
import android.os.Bundle

/** Where [ShellHelper] hands over its binder. Nobody but Android's shell (or root) gets in. */
class ShellProvider : ContentProvider() {
    companion object {
        const val AUTHORITY = "io.github.darrenn19.nudge.helper"

        /** Lives as long as this process: how the helper notices it's gone. */
        private val life = Binder()
    }

    override fun onCreate() = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        val uid = Binder.getCallingUid()
        if (uid != 2000 && uid != 0) throw SecurityException("shell only")
        if (method != "attach") return null
        val helper = extras?.getBinder("helper") ?: return null
        ShellControl.attach(context!!.applicationContext, helper)
        return Bundle().apply {
            putInt("uid", android.os.Process.myUid())
            putBinder("life", life)
        }
    }

    override fun query(u: Uri, p: Array<String>?, s: String?, a: Array<String>?, o: String?): Cursor? = null
    override fun getType(u: Uri): String? = null
    override fun insert(u: Uri, v: ContentValues?): Uri? = null
    override fun delete(u: Uri, s: String?, a: Array<String>?) = 0
    override fun update(u: Uri, v: ContentValues?, s: String?, a: Array<String>?) = 0
}
