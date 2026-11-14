package io.github.darrenn19.nudge

import android.app.Notification
import android.content.Context
import android.view.accessibility.AccessibilityEvent

/**
 * Whether an accessibility event looks like something was just copied: a
 * tap on a "Copy", "Copy image", "Copy link" or "Cut" button or menu item, a
 * "Copied" toast, or the system's clipboard preview appearing.
 *
 * Only a hint: [ClipWatch] then reads the clipboard and sends only a copy
 * that's really new (by its timestamp), so a wrong guess costs a split
 * second of focus and nothing else. Labels are matched as whole words, in
 * the phone's language (Android's own "Copy"/"Cut") and English.
 */
object CopyHint {
    @Volatile private var words: Set<String>? = null

    private fun words(context: Context): Set<String> = words ?: buildSet {
        add("copy")
        add("cut")
        for (id in intArrayOf(android.R.string.copy, android.R.string.cut, android.R.string.copyUrl)) {
            runCatching { context.getString(id) }.getOrNull()
                ?.lowercase()?.split(splitter)?.firstOrNull { it.isNotEmpty() }?.let(::add)
        }
    }.also { words = it }

    private val splitter = Regex("""[^\p{L}\p{N}]+""")

    /** Toasts and snackbars that say a copy happened. */
    private val copiedNote = Regex("""\b(copied|clipboard)\b""", RegexOption.IGNORE_CASE)

    fun looksLikeCopy(context: Context, event: AccessibilityEvent): Boolean {
        val pkg = event.packageName?.toString() ?: return false
        if (pkg == context.packageName) return false
        return when (event.eventType) {
            AccessibilityEvent.TYPE_VIEW_CLICKED -> isCopyLabel(context, event)
            // A toast (a notification's data is the Notification itself).
            AccessibilityEvent.TYPE_NOTIFICATION_STATE_CHANGED ->
                event.parcelableData !is Notification && event.text.any { copiedNote.containsMatchIn(it) }
            // Android 13+'s clipboard preview, or a clipboard app's window.
            AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED ->
                event.className?.contains("clipboard", ignoreCase = true) == true ||
                    pkg.contains("clipboard", ignoreCase = true)
            else -> false
        }
    }

    private fun isCopyLabel(context: Context, event: AccessibilityEvent): Boolean {
        val words = words(context)
        fun matches(label: CharSequence?): Boolean {
            if (label.isNullOrBlank() || label.length > 40) return false
            return label.toString().lowercase().split(splitter).any { it in words }
        }
        if (event.text.any(::matches) || matches(event.contentDescription)) return true
        // An icon button: its label (or ID) is only on the view itself.
        val source = runCatching { event.source }.getOrNull() ?: return false
        return try {
            matches(source.text) || matches(source.contentDescription) ||
                source.viewIdResourceName?.substringAfterLast('/')
                    ?.split('_', '.')?.any { it.lowercase() in words } == true
        } finally {
            @Suppress("DEPRECATION")
            runCatching { source.recycle() }
        }
    }
}
