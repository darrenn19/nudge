package io.github.darrenn19.nudge

import android.app.Activity
import android.app.DownloadManager
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Environment
import android.provider.DocumentsContract
import android.util.Log
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import java.io.File

/**
 * The "received" notification's tap, "Open" and "Show in folder": opens the
 * file in the app that views it, or the folder in the phone's files app,
 * without Nudge's window. No window of its own; finishes at once.
 *
 * Each step falls back to the next, so a tap always leads somewhere:
 * the file's viewer → any app that opens it (Android's chooser) → its folder
 * → the Downloads list → Nudge.
 */
class OpenReceivedActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val path = intent.getStringExtra(EXTRA_PATH)
        val id = intent.getIntExtra(EXTRA_NOTIFICATION, -1)
        // An action button doesn't take the notification down by itself.
        if (id >= 0) Notifications.cancel(this, id)
        if (path != null) {
            val file = File(path)
            val folder = intent.getBooleanExtra(EXTRA_FOLDER, false) || file.isDirectory
            val opened = if (folder) {
                showFolder(if (file.isDirectory) file else file.parentFile)
            } else {
                openFile(file) || showFolder(file.parentFile)
            }
            if (!opened) openNudge()
        } else {
            openNudge()
        }
        finish()
    }

    private fun tryStart(intent: Intent): Boolean = try {
        startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        true
    } catch (e: ActivityNotFoundException) {
        false
    } catch (e: SecurityException) {
        Log.w(TAG, "couldn't open: $e")
        false
    }

    private fun openFile(file: File): Boolean {
        if (!file.exists()) return false
        val uri = runCatching {
            FileProvider.getUriForFile(this, "$packageName.files", file)
        }.getOrNull() ?: return false
        val type = mimeOf(file)
        val view = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, type)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        if (tryStart(view)) return true
        // Nothing claims that type: let the user pick any app.
        val any = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, "*/*")
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        return tryStart(Intent.createChooser(any, "Open ${file.name} with"))
    }

    /**
     * Android has no standard "show this folder" intent. The files apps
     * (Samsung My Files, Files by Google) open a folder given as the system
     * documents provider's URI; else the Downloads list, where Nudge's
     * files are.
     */
    private fun showFolder(folder: File?): Boolean {
        if (folder != null) {
            val documentId = documentIdOf(folder)
            if (documentId != null) {
                val uri = DocumentsContract.buildDocumentUri(EXTERNAL_STORAGE, documentId)
                val view = Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uri, DocumentsContract.Document.MIME_TYPE_DIR)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                if (tryStart(view)) return true
            }
        }
        return tryStart(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS))
    }

    private fun openNudge() {
        packageManager.getLaunchIntentForPackage(packageName)?.let { tryStart(it) }
    }

    companion object {
        private const val TAG = "NudgeOpen"
        private const val EXTRA_PATH = "path"
        private const val EXTRA_FOLDER = "folder"
        private const val EXTRA_NOTIFICATION = "notification"
        private const val EXTERNAL_STORAGE = "com.android.externalstorage.documents"

        /** For a PendingIntent: open [file] (or, with [folder], show where it is). */
        fun intent(context: Context, file: File, notification: Int, folder: Boolean = false): Intent =
            Intent(context, OpenReceivedActivity::class.java)
                .putExtra(EXTRA_PATH, file.path)
                .putExtra(EXTRA_FOLDER, folder)
                .putExtra(EXTRA_NOTIFICATION, notification)
                // Each notification its own intent, so extras aren't shared.
                .setData(Uri.fromParts("nudge-open", "$notification/${if (folder) "folder" else "file"}", null))

        fun mimeOf(file: File): String =
            MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase())
                ?: "application/octet-stream"

        /** "primary:Download/Trip" for /storage/emulated/0/Download/Trip. */
        internal fun documentIdOf(folder: File): String? {
            @Suppress("DEPRECATION")
            val root = Environment.getExternalStorageDirectory().absolutePath.trimEnd('/')
            val path = folder.absolutePath.trimEnd('/')
            return when {
                path == root -> "primary:"
                path.startsWith("$root/") -> "primary:" + path.removePrefix("$root/")
                else -> null
            }
        }
    }
}
