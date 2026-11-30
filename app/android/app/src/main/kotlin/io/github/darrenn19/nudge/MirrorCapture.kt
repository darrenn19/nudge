package io.github.darrenn19.nudge

import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.util.Log
import java.io.File
import java.nio.ByteBuffer
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * Screenshots and recordings of this phone's screen, asked for by the PC
 * during mirroring (`Input::Capture`). Each is made here at full size, kept
 * in the gallery (Pictures/Nudge, Movies/Nudge; before Android 10 in
 * Nudge's own folder) and sent to the PC like any file.
 */
object MirrorCapture {
    private const val TAG = "Nudge"

    fun name(kind: String, ext: String): String =
        "${kind}_${SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())}_Nudge.$ext"

    /** A new gallery entry for [name] ([mime]), pending until [publish]. */
    private class Entry(val uri: Uri?, val file: File?) {
        fun open(context: Context, mode: String): ParcelFileDescriptor? {
            val u = uri
            val f = file
            return when {
                u != null -> context.contentResolver.openFileDescriptor(u, mode)
                f != null -> ParcelFileDescriptor.open(
                    f,
                    if (mode == "r") ParcelFileDescriptor.MODE_READ_ONLY
                    else ParcelFileDescriptor.MODE_READ_WRITE or ParcelFileDescriptor.MODE_CREATE or ParcelFileDescriptor.MODE_TRUNCATE,
                )
                else -> null
            }
        }

        fun publish(context: Context) {
            val u = uri ?: return
            if (Build.VERSION.SDK_INT >= 29) {
                context.contentResolver.update(u, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
            }
        }

        fun delete(context: Context) {
            val u = uri
            if (u != null) runCatching { context.contentResolver.delete(u, null, null) }
            file?.delete()
        }
    }

    private fun entry(context: Context, name: String, mime: String, video: Boolean): Entry {
        if (Build.VERSION.SDK_INT >= 29) {
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, name)
                put(MediaStore.MediaColumns.MIME_TYPE, mime)
                put(
                    MediaStore.MediaColumns.RELATIVE_PATH,
                    (if (video) Environment.DIRECTORY_MOVIES else Environment.DIRECTORY_PICTURES) + "/Nudge",
                )
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val collection = if (video) MediaStore.Video.Media.EXTERNAL_CONTENT_URI else MediaStore.Images.Media.EXTERNAL_CONTENT_URI
            return Entry(context.contentResolver.insert(collection, values), null)
        }
        // Before Android 10 the shared folders need a storage permission.
        val dir = context.getExternalFilesDir(if (video) Environment.DIRECTORY_MOVIES else Environment.DIRECTORY_PICTURES)
        return Entry(null, File(dir ?: context.filesDir, name))
    }

    /** Sends a finished capture to the PC ([device]: its ID). */
    private fun send(context: Context, e: Entry, name: String, device: String?) {
        if (device == null) return
        val fd = runCatching { e.open(context, "r")?.detachFd() }.getOrNull() ?: return
        val ok = Core.sendOpenFiles(device, intArrayOf(fd), arrayOf(name))
        Log.i(TAG, "mirror capture: $name ${if (ok) "sent to the PC" else "not sent"}")
    }

    /** The picture in [image] (RGBA, rows maybe padded) as a bitmap. */
    fun bitmap(image: Image): Bitmap {
        val plane = image.planes[0]
        val pixel = plane.pixelStride
        val rowPixels = plane.rowStride / pixel
        val padded = Bitmap.createBitmap(rowPixels, image.height, Bitmap.Config.ARGB_8888)
        padded.copyPixelsFromBuffer(plane.buffer)
        if (rowPixels == image.width) return padded
        return Bitmap.createBitmap(padded, 0, 0, image.width, image.height).also { padded.recycle() }
    }

    /** Keeps [bitmap] as a PNG in the gallery and sends it to [device]. Off the main thread. */
    fun saveScreenshot(context: Context, bitmap: Bitmap, device: String?) {
        val name = name("Screenshot", "png")
        val size = "${bitmap.width}x${bitmap.height}"
        val e = entry(context, name, "image/png", video = false)
        val ok = runCatching {
            e.open(context, "w")?.use { pfd ->
                ParcelFileDescriptor.AutoCloseOutputStream(pfd).use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
            } ?: error("no file")
            e.publish(context)
        }
        bitmap.recycle()
        if (ok.isFailure) {
            Log.w(TAG, "mirror capture: couldn't save the screenshot", ok.exceptionOrNull())
            e.delete(context)
            return
        }
        Log.i(TAG, "mirror capture: screenshot $size saved")
        send(context, e, name, device)
    }

    /**
     * A recording: the encoder's own output (the same frames the PC gets)
     * into an MP4, from a keyframe on, with the phone's sound ([audio], the
     * playback capture as AAC) when [withAudio]. An MP4 keeps one picture
     * size, so a new encoder (the screen turned) ends it: [write] returns
     * false and the caller starts the next part.
     */
    class Recorder(private val context: Context, private val device: String?, withAudio: Boolean) {
        private val name = name("ScreenRecording", "mp4")
        private val entry = entry(context, name, "video/mp4", video = true)
        private val pfd = entry.open(context, "rw") ?: error("no file for the recording")
        private val muxer = MediaMuxer(pfd.fileDescriptor, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        private var track = -1
        private var codec: MediaCodec? = null
        private var first = 0L
        private var frames = 0
        private var closed = false

        // The sound: AAC-LC, 48 kHz stereo, its own track (added with the picture's).
        private val aac: MediaCodec? = if (withAudio) startAac() else null
        private var audioTrack = -1
        private val aacInfo = MediaCodec.BufferInfo()

        /** The capture's clock: when the current run's first sample was heard, and samples since. */
        private var audioAnchorUs = -1L
        private var audioSamples = 0L
        private var lastAudioUs = -1L
        private var audioFrames = 0

        private fun aacFormat(): MediaFormat =
            MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, AUDIO_RATE, 2).apply {
                setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
                setInteger(MediaFormat.KEY_BIT_RATE, 160_000)
            }

        private fun startAac(): MediaCodec? = runCatching {
            val format = aacFormat().apply { setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 16 * 1024) }
            MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC).apply {
                configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                start()
            }
        }.onFailure { Log.w(TAG, "mirror capture: no sound in the recording (no AAC encoder)", it) }.getOrNull()

        /**
         * The sound track's format, known up front (AudioSpecificConfig for
         * AAC-LC, 48 kHz, stereo), so both tracks are added at the first
         * keyframe without waiting for the encoder.
         */
        private fun trackFormat(): MediaFormat = aacFormat().apply {
            setByteBuffer("csd-0", ByteBuffer.wrap(byteArrayOf(0x11, 0x90.toByte())))
        }

        /** Adds an encoded frame from [c]; false if it's another encoder's (this part is over). */
        @Synchronized
        fun write(c: MediaCodec, data: ByteArray, info: MediaCodec.BufferInfo, key: Boolean): Boolean {
            if (closed) return true
            if (codec != null && codec !== c) return false
            if (track < 0) {
                if (!key) return true // from a keyframe on
                track = muxer.addTrack(c.outputFormat)
                if (aac != null) {
                    audioTrack = runCatching { muxer.addTrack(trackFormat()) }
                        .onFailure { Log.w(TAG, "mirror capture: no sound track", it) }
                        .getOrDefault(-1)
                }
                muxer.start()
                codec = c
                first = info.presentationTimeUs
            }
            val at = MediaCodec.BufferInfo().apply { set(0, data.size, info.presentationTimeUs - first, info.flags) }
            muxer.writeSampleData(track, ByteBuffer.wrap(data), at)
            frames++
            return true
        }

        /**
         * [n] bytes of captured sound (48 kHz stereo 16-bit), just read, so
         * it ended about now. Timed on the picture's clock
         * (`System.nanoTime`), so the two stay in step. Capture thread.
         */
        @Synchronized
        fun audio(pcm: ByteArray, n: Int) {
            val enc = aac ?: return
            if (closed || n <= 0) return
            val samples = n / 4L
            val heardUs = System.nanoTime() / 1000 - samples * 1_000_000 / AUDIO_RATE
            // Counted from the run's start, so reads arriving unevenly don't
            // wobble the timing; a gap (the capture paused, a slow read)
            // starts a new run.
            var startUs = audioAnchorUs + audioSamples * 1_000_000 / AUDIO_RATE
            if (audioAnchorUs < 0 || kotlin.math.abs(heardUs - startUs) > 40_000) {
                audioAnchorUs = heardUs
                audioSamples = 0
                startUs = heardUs
            }
            audioSamples += samples
            runCatching {
                val index = enc.dequeueInputBuffer(5_000)
                if (index >= 0) {
                    val inBuf = enc.getInputBuffer(index) ?: error("no input buffer")
                    inBuf.clear()
                    val len = minOf(n, inBuf.remaining())
                    inBuf.put(pcm, 0, len)
                    enc.queueInputBuffer(index, 0, len, startUs, 0)
                }
                drainAac(enc)
            }.onFailure { Log.w(TAG, "mirror capture: sound encoding failed", it) }
        }

        private fun drainAac(enc: MediaCodec) {
            while (true) {
                val index = enc.dequeueOutputBuffer(aacInfo, 0)
                if (index < 0) {
                    if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) continue
                    return
                }
                val out = enc.getOutputBuffer(index)
                val config = aacInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
                // Before the picture's first keyframe there's no file yet: dropped.
                val atUs = aacInfo.presentationTimeUs - first
                if (out != null && !config && aacInfo.size > 0 && track >= 0 && audioTrack >= 0 && atUs >= 0 && atUs > lastAudioUs) {
                    out.position(aacInfo.offset)
                    out.limit(aacInfo.offset + aacInfo.size)
                    val at = MediaCodec.BufferInfo().apply { set(aacInfo.offset, aacInfo.size, atUs, 0) }
                    muxer.writeSampleData(audioTrack, out, at)
                    lastAudioUs = atUs
                    audioFrames++
                }
                enc.releaseOutputBuffer(index, false)
            }
        }

        /** Ends it: kept and sent if anything was recorded. Off the main thread. */
        fun finish() {
            synchronized(this) {
                if (closed) return
                closed = true
                aac?.let { runCatching { it.stop() }; runCatching { it.release() } }
                runCatching { if (track >= 0) muxer.stop() }.onFailure { Log.w(TAG, "mirror capture: couldn't finish the recording", it) }
                runCatching { muxer.release() }
                runCatching { pfd.close() }
            }
            if (frames == 0) {
                entry.delete(context)
                return
            }
            runCatching { entry.publish(context) }
            val sound = if (audioTrack >= 0) "$audioFrames sound frames" else "no sound"
            Log.i(TAG, "mirror capture: recording of $frames frames saved ($sound)")
            send(context, entry, name, device)
        }
    }

    private const val AUDIO_RATE = 48_000
}
