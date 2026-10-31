package app.tawam.mobile

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.view.Surface

/**
 * A hardware H.264 encoder fed by a surface (the screen's virtual display, or
 * a camera), for screen mirroring and the camera. Each output buffer goes to
 * [send] (TawamCore.mirrorFrame or cameraFrame) on a thread of its own, with
 * its MediaCodec.BufferInfo values and the picture's size; its answer is 0 go
 * on, 1 make a keyframe, 2 stop.
 */
class VideoEncoder(
    val width: Int,
    val height: Int,
    fps: Int,
    /** Bits per second per pixel per frame. */
    bitsPerPixel: Double,
    private val threadName: String,
    private val send: (java.nio.ByteBuffer, Int, Int, Long, Int, Int, Int) -> Int,
) {
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    val surface: Surface

    @Volatile private var running = false
    private var thread: Thread? = null

    init {
        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
            setInteger(
                MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
            )
            setInteger(MediaFormat.KEY_BIT_RATE, (width * height * fps * bitsPerPixel).toInt())
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            // Keyframes when asked for (lost frames, a new session), else every 10 s.
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10)
            // A still screen sends no frames; repeat the last so a keyframe
            // asked for comes anyway.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000)
            // Real-time.
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, fps.toFloat())
            }
        }
        try {
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            surface = codec.createInputSurface()
        } catch (e: Exception) {
            codec.release()
            throw e
        }
    }

    /** Starts encoding; [ended] runs on [main] if the core ends the session. */
    fun start(main: Handler, ended: () -> Unit) {
        codec.start()
        running = true
        thread = Thread({ drain(main, ended) }, threadName).apply { start() }
    }

    private fun drain(main: Handler, ended: () -> Unit) {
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
            when (answer) {
                1 -> keyframe()
                2 -> {
                    running = false
                    main.post(ended)
                    return
                }
            }
        }
    }

    /** Makes the next frame a keyframe. */
    fun keyframe() {
        try {
            codec.setParameters(Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            })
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
}
