package io.github.darrenn19.nudge

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import java.io.File
import java.util.concurrent.atomic.AtomicInteger

/** Nudge's notifications: "ready to receive", transfer progress, and "received". */
object Notifications {
    /**
     * The service's quiet notification. A new ID: Android keeps a channel's
     * first settings forever, and "ready" was made at a louder level.
     */
    private const val READY = "service"
    /** For Settings: where the user hides the background notification. */
    const val SERVICE_CHANNEL = READY
    private const val OFFERS = "offers"
    private const val TRANSFERS = "transfers"
    private const val RECEIVED = "received"
    private const val RECEIVED_GROUP = "io.github.darrenn19.nudge.RECEIVED"
    /** The service's ongoing notification: posted once, never updated. */
    const val SERVICE_ID = 1
    /** Files moving: its own entry, so the service's never needs re-posting. */
    const val PROGRESS_ID = 3
    /** "Instant clipboard is paused" (see [clipboardPaused]). */
    private const val CLIP_PAUSED_ID = 2
    /** "Let <PC> control this phone?" (see [controlSetup]). */
    const val CONTROL_SETUP_ID = 7
    const val AUDIO_SETUP_ID = 9
    const val RESUME_ID = 10
    private val nextId = AtomicInteger(1000)

    fun createChannels(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val manager = context.getSystemService(NotificationManager::class.java)
        // Old channels: the louder "ready" one, the removed mirror spike's,
        // and "service_hidden" (tried 2026-12-01: a channel the app creates
        // switched off is raised to "low" once a foreground service uses it;
        // only the user's own switch hides the notification for good).
        for (old in listOf("ready", "mirror_spike", "service_hidden")) runCatching { manager.deleteNotificationChannel(old) }
        manager.createNotificationChannels(
            listOf(
                // Minimised: no status bar icon or sound, just a line at the
                // bottom of the shade. Users can turn it off here.
                NotificationChannel(READY, "Running in background", NotificationManager.IMPORTANCE_MIN)
                    .apply { setShowBadge(false) },
                // Someone wants to send you files: worth interrupting for.
                NotificationChannel(OFFERS, "Incoming files", NotificationManager.IMPORTANCE_HIGH),
                NotificationChannel(TRANSFERS, "Transfers in progress", NotificationManager.IMPORTANCE_LOW)
                    .apply { setShowBadge(false) },
                NotificationChannel(RECEIVED, "Received files", NotificationManager.IMPORTANCE_DEFAULT),
            ),
        )
    }

    /** Shown while Nudge waits in the background for files. */
    fun ready(context: Context): Notification =
        NotificationCompat.Builder(context, READY)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Ready to receive")
            .setContentText("Your paired devices can send files here")
            .setOngoing(true)
            .setSilent(true)
            .setShowWhen(false)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            // Android 12+ may hold it back a while: without this, having an
            // action makes it show at once, every time Nudge is restarted.
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_DEFERRED)
            .setContentIntent(openApp(context))
            // Android won't let Nudge read the clipboard in the background:
            // one tap here sends it (see ClipActivity).
            .addAction(0, "Send clipboard", sendClipboard(context))
            // Android raises a service's channel to "low" whatever the app
            // asks for; only the user can switch it off. Nudge keeps running.
            .apply { if (Build.VERSION.SDK_INT >= 26) addAction(0, "Hide for good", channelSettings(context)) }
            .build()

    /** Where the user can switch the background notification off. */
    @androidx.annotation.RequiresApi(26)
    private fun channelSettings(context: Context): PendingIntent = PendingIntent.getActivity(
        context,
        4,
        Intent(android.provider.Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
            .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, context.packageName)
            .putExtra(android.provider.Settings.EXTRA_CHANNEL_ID, READY)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        PendingIntent.FLAG_IMMUTABLE,
    )

    private fun sendClipboard(context: Context): PendingIntent = PendingIntent.getActivity(
        context,
        3,
        Intent(context, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        PendingIntent.FLAG_IMMUTABLE,
    )

    /**
     * The ongoing notification shown while files are moving. [progress] is
     * 0–100, or -1 if unknown. Its Cancel stops [ids].
     */
    fun progress(context: Context, title: String, text: String, progress: Int, ids: LongArray): Notification =
        NotificationCompat.Builder(context, TRANSFERS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setContentText(text)
            .setProgress(100, progress.coerceIn(0, 100), progress < 0)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
            .setContentIntent(openApp(context))
            .addAction(0, "Cancel", cancel(context, ids))
            .build()

    private fun cancel(context: Context, ids: LongArray): PendingIntent = PendingIntent.getBroadcast(
        context,
        CANCEL_REQUEST,
        Intent(context, CancelReceiver::class.java).putExtra(CancelReceiver.EXTRA_IDS, ids),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    private const val CANCEL_REQUEST = 1900

    /**
     * "Received photo.jpg from Laptop". Tapping it (or "Open") opens the
     * file in its viewer; "Show in folder" opens where it went. [title]
     * names what came ("photo.jpg", or for several files at once "Trip" or
     * "37 files"); [file] is the file, or the folder they went in (opened in
     * the files app). Neither opens Nudge (`OpenReceivedActivity`).
     */
    fun received(context: Context, file: File, from: String, title: String = file.name) {
        val id = nextId.getAndIncrement()
        fun action(folder: Boolean) = PendingIntent.getActivity(
            context,
            id * 2 + if (folder) 1 else 0,
            OpenReceivedActivity.intent(context, file, id, folder),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val open = action(folder = false)
        val notification = NotificationCompat.Builder(context, RECEIVED)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Received $title")
            .setContentText(if (from.isBlank()) "Saved to ${file.parentFile?.name ?: "Downloads"}" else "From $from")
            .setAutoCancel(true)
            .setGroup(RECEIVED_GROUP)
            // On the lock screen: no file or device names until unlocked.
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(lockScreen(context, RECEIVED, "File received"))
            .setContentIntent(open)
            .addAction(0, if (file.isDirectory) "Open folder" else "Open", open)
            .apply { if (!file.isDirectory) addAction(0, "Show in folder", action(folder = true)) }
            .build()
        notify(context, id, notification)
    }

    /**
     * "Darren's PC wants to send you 3 files", with Accept and Decline; with
     * [pairing], "Darren's PC wants to pair" instead; with [mirror], "wants to
     * see your screen", with Allow and Don't allow.
     */
    fun offer(
        context: Context,
        id: Long,
        title: String,
        text: String,
        pairing: Boolean = false,
        mirror: Boolean = false,
    ) {
        fun answer(accept: Boolean) = if (mirror && accept) {
            // Allow goes on to Android's own screen-capture prompt, which
            // only an activity can show.
            PendingIntent.getActivity(
                context,
                (id * 2 + 1).toInt(),
                Intent(context, MirrorConsentActivity::class.java)
                    .putExtra(MirrorConsentActivity.EXTRA_ASK, id)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
        } else PendingIntent.getBroadcast(
            context,
            (id * 2 + if (accept) 1 else 0).toInt(),
            Intent(context, OfferActionReceiver::class.java)
                .putExtra(OfferActionReceiver.EXTRA_ID, id)
                .putExtra(OfferActionReceiver.EXTRA_ACCEPT, accept)
                .putExtra(OfferActionReceiver.EXTRA_PAIRING, pairing)
                .putExtra(OfferActionReceiver.EXTRA_MIRROR, mirror),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = NotificationCompat.Builder(context, OFFERS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setContentText(text)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            // On the lock screen: no names, and answering needs an unlock.
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(
                lockScreen(context, OFFERS, if (mirror) "A device wants to see your screen" else "A device wants to send you files"),
            )
            .setAutoCancel(true)
            // Pairing and screen questions lapse after a minute. A
            // question about files stays until it's answered: the files
            // are already here, held, and only Accept or Decline settles them.
            .apply { if (pairing || mirror) setTimeoutAfter(60_000) }
            .setContentIntent(openApp(context))
            .addAction(0, if (mirror) "Don't allow" else "Decline", answer(false))
            .addAction(0, if (pairing) "Pair" else if (mirror) "Allow" else "Accept", answer(true))
            .build()
        notify(context, offerId(id), notification)
    }

    /**
     * "Your screen is being shared with Darren's PC" ([with] null: while it
     * connects), with Stop: [MirrorService]'s notification, for as long as
     * it runs. Can't be swiped away.
     */
    /** [controlled]: the other device can also control this phone. */
    fun sharing(context: Context, with: String?, controlled: Boolean = false): Notification {
        val stop = PendingIntent.getBroadcast(
            context,
            SHARING_REQUEST,
            Intent(context, OfferActionReceiver::class.java)
                .putExtra(OfferActionReceiver.EXTRA_ID, 0L)
                .putExtra(OfferActionReceiver.EXTRA_STOP_MIRROR, true),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        // Control needs Nudge's Accessibility switch: one tap away from here.
        val allowControl = if (ControlService.instance == null && !ShellControl.connected) {
            PendingIntent.getActivity(
                context,
                CONTROL_SETUP_ID + 1,
                ControlService.settingsIntent(context).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
        } else {
            null
        }
        return NotificationCompat.Builder(context, OFFERS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(if (controlled) "Your screen is being shared and controlled" else "Your screen is being shared")
            .setContentText(if (with == null) "Connecting…" else "With $with")
            .setOngoing(true)
            .setSilent(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_STATUS)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            // A group of its own: Android folds an app's ungrouped
            // notifications together, which hid this one behind "Nudge".
            .setGroup(MIRROR_GROUP)
            .setContentIntent(openApp(context))
            .addAction(0, "Stop", stop)
            .apply { if (allowControl != null) addAction(0, "Allow control", allowControl) }
            .build()
    }

    private const val MIRROR_GROUP = "io.github.darrenn19.nudge.MIRROR"

    /**
     * The PC tried to control this phone while Nudge's Accessibility switch
     * is off. Tapping leads there. Android 13+ greys the switch out for
     * apps installed from a downloaded APK until "Allow restricted settings"
     * is chosen in Nudge's App info (⋮ menu).
     */
    fun controlSetup(context: Context, with: String?): Notification {
        val open = PendingIntent.getActivity(
            context,
            CONTROL_SETUP_ID,
            ControlService.settingsIntent(context).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val who = with ?: "Your computer"
        val stuck = ControlService.stuck(context)
        return NotificationCompat.Builder(context, OFFERS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Let $who control this phone?")
            .setContentText(if (stuck) "Turn Nudge off and on again in Accessibility settings" else "Turn on Nudge in Accessibility settings")
            .setStyle(
                NotificationCompat.BigTextStyle().bigText(
                    if (stuck) {
                        "Nudge's switch is on, but Android hasn't started it (an update can do that). " +
                            "Turn Nudge off and on again in Accessibility settings."
                    } else {
                        "$who is trying to tap and type on this phone. To allow it, turn on Nudge in " +
                            "Accessibility settings. Nudge only uses it while you share your screen."
                    },
                ),
            )
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_RECOMMENDATION)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setGroup(MIRROR_GROUP)
            .setContentIntent(open)
            .addAction(0, "Open settings", open)
            .build()
    }

    /**
     * The PC wants to play this phone's sound, and Android needs the
     * record-audio permission for that: asked once, from here.
     */
    fun audioSetup(context: Context, with: String?, forRecording: Boolean = false): Notification {
        val open = PendingIntent.getActivity(
            context,
            AUDIO_SETUP_ID,
            AudioPermissionActivity.intent(context),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val who = with ?: "your computer"
        return NotificationCompat.Builder(context, OFFERS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(if (forRecording) "Record this phone's sound too?" else "Play this phone's sound on $who?")
            .setContentText("Android asks once for permission to capture it")
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_RECOMMENDATION)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setGroup(MIRROR_GROUP)
            .setContentIntent(open)
            .addAction(0, "Allow", open)
            .build()
    }

    /**
     * Android stopped the screen capture when the phone locked: tap to
     * allow sharing again (its prompt), and the PC's window carries on.
     */
    fun resumeSharing(context: Context, with: String?): Notification {
        val open = PendingIntent.getActivity(
            context,
            RESUME_ID,
            MirrorService.resumeIntent(context),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val who = with ?: "your computer"
        return NotificationCompat.Builder(context, OFFERS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Keep sharing your screen with $who?")
            .setContentText("Android stopped it when the phone locked")
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_RECOMMENDATION)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setGroup(MIRROR_GROUP)
            .setContentIntent(open)
            .addAction(0, "Keep sharing", open)
            .build()
    }

    private const val SHARING_REQUEST = 3000

    fun cancelOffer(context: Context, id: Long) = cancel(context, offerId(id))

    /** What a private notification shows on the lock screen. */
    private fun lockScreen(context: Context, channel: String, title: String): Notification =
        NotificationCompat.Builder(context, channel)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .build()

    private fun offerId(id: Long) = 2000 + (id % 100_000).toInt()

    fun notify(context: Context, id: Int, notification: Notification) {
        // Without the notification permission (Android 13+), this does nothing.
        runCatching { NotificationManagerCompat.from(context).notify(id, notification) }
    }

    fun cancel(context: Context, id: Int) = NotificationManagerCompat.from(context).cancel(id)

    /**
     * Instant clipboard stopped (Nudge restarted: a reboot, an update) and
     * Android only lets it start again while Nudge is on screen. Quiet.
     */
    fun clipboardPaused(context: Context) {
        val notification = NotificationCompat.Builder(context, TRANSFERS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Instant clipboard is paused")
            .setContentText("Tap to turn it back on")
            .setSilent(true)
            .setAutoCancel(true)
            .setContentIntent(openApp(context))
            .build()
        runCatching { NotificationManagerCompat.from(context).notify(CLIP_PAUSED_ID, notification) }
    }

    fun clipboardResumed(context: Context) = cancel(context, CLIP_PAUSED_ID)

    private fun openApp(context: Context): PendingIntent = PendingIntent.getActivity(
        context,
        0,
        Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )
}
