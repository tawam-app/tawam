package app.tawam.mobile

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Process
import android.util.Log
import android.view.Surface

/**
 * A hardware H.264 encoder fed by a surface (the screen's virtual display, or
 * a camera), for screen mirroring and the camera. Each output buffer goes to
 * [send] (TawamCore.mirrorFrame or cameraFrame) on a thread of its own, with
 * its MediaCodec.BufferInfo values and the picture's size; its answer is 0 go
 * on, 1 make a keyframe, 2 stop, 3 fewer frames a second, plus 256 times the
 * percentage of the full bitrate to go on at (0: as now).
 */
class VideoEncoder(
    val width: Int,
    val height: Int,
    val fps: Int,
    /** Bits per second per pixel per frame. */
    bitsPerPixel: Double,
    private val threadName: String,
    /** The percentage of the full bitrate to start at. */
    percent: Int = 100,
    private val send: (java.nio.ByteBuffer, Int, Int, Long, Int, Int, Int) -> Int,
) {
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    val surface: Surface
    private val fullBitRate = (width * height * fps * bitsPerPixel).toInt()

    /** The percentage of the full bitrate it's at. */
    @Volatile var percent = percent
        private set

    @Volatile private var running = false
    private var thread: Thread? = null

    init {
        // Each frame out before the next goes in, and none sent out of order.
        fun format(lowLatency: Boolean) = MediaFormat.createVideoFormat(
            MediaFormat.MIMETYPE_VIDEO_AVC, width, height,
        ).apply {
            setInteger(
                MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
            )
            setInteger(MediaFormat.KEY_BIT_RATE, bitRate())
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            // Keyframes when asked for (lost frames, a new session), else every 10 s.
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10)
            // A still screen sends no frames; repeat the last so a keyframe
            // asked for comes anyway.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000)
            // Real-time.
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            if (lowLatency) {
                setInteger(MediaFormat.KEY_LATENCY, 1)
                // So the hardware runs fast enough for it.
                if (fps > 60) setInteger(MediaFormat.KEY_OPERATING_RATE, fps)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                }
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, fps.toFloat())
            }
        }
        try {
            try {
                codec.configure(format(true), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            } catch (e: Exception) {
                // An encoder that won't be asked for it.
                Log.w("VideoEncoder", "no low latency", e)
                codec.reset()
                codec.configure(format(false), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            }
            surface = codec.createInputSurface()
        } catch (e: Exception) {
            codec.release()
            throw e
        }
    }

    private fun bitRate(): Int = (fullBitRate.toLong() * percent / 100).toInt()

    /**
     * Starts encoding; [ended] runs on [main] if the core ends the session, and
     * [slower] if the desktop can't keep up with this many frames.
     */
    fun start(main: Handler, slower: () -> Unit = {}, ended: () -> Unit) {
        codec.start()
        running = true
        thread = Thread({ drain(main, slower, ended) }, threadName).apply { start() }
    }

    private fun drain(main: Handler, slower: () -> Unit, ended: () -> Unit) {
        // Ahead of the work of whatever is on the screen: a game keeps every
        // core busy, and frames would wait here for their turn.
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
        val info = MediaCodec.BufferInfo()
        while (running) {
            val index = try {
                codec.dequeueOutputBuffer(info, 100_000)
            } catch (e: IllegalStateException) {
                return
            }
            if (index < 0) continue
            val buffer = codec.getOutputBuffer(index)
            val answer = if (buffer != null && info.size > 0) {
                send(buffer, info.offset, info.size, info.presentationTimeUs, info.flags, width, height)
            } else {
                0
            }
            codec.releaseOutputBuffer(index, false)
            val rate = answer shr 8
            if (rate != 0 && rate != percent) {
                percent = rate
                parameter(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitRate())
            }
            when (answer and 0xff) {
                1 -> keyframe()
                2 -> {
                    running = false
                    main.post(ended)
                    return
                }
                3 -> main.post(slower)
            }
        }
    }

    /** Makes the next frame a keyframe. */
    fun keyframe() = parameter(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)

    private fun parameter(key: String, value: Int) {
        try {
            codec.setParameters(Bundle().apply { putInt(key, value) })
        } catch (_: IllegalStateException) {
        }
    }

    fun release() {
        running = false
        thread?.join(500)
        try {
            codec.stop()
        } catch (_: IllegalStateException) {
        }
        codec.release()
        surface.release()
    }

    companion object {
        /** Whether a hardware H.264 encoder here takes this size this fast. */
        fun canEncode(width: Int, height: Int, fps: Int): Boolean =
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
                info.isEncoder && !info.name.startsWith("OMX.google.") &&
                    !info.name.startsWith("c2.android.") &&
                    MediaFormat.MIMETYPE_VIDEO_AVC in info.supportedTypes &&
                    info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)
                        .videoCapabilities.areSizeAndRateSupported(width, height, fps.toDouble())
            }
    }
}
