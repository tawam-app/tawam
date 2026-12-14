package app.tawam.mobile

import android.annotation.SuppressLint
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.Build
import android.os.Process
import android.util.Log
import androidx.annotation.RequiresApi

/**
 * What's playing on the phone, while it shows its screen (docs/mirroring.md):
 * Android's playback capture (Android 10+) into an AAC encoder, each encoded
 * buffer to the core (TawamCore.mirrorSoundFrame) on a thread of its own. It
 * never touches the microphone, though Android asks for the same permission.
 */
@RequiresApi(Build.VERSION_CODES.Q)
class SoundCapture(projection: MediaProjection) {
    private val record: AudioRecord
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)

    @Volatile private var running = false
    private var thread: Thread? = null

    init {
        try {
            // What apps let be captured: not calls, alarms or notifications.
            val capture = AudioPlaybackCaptureConfiguration.Builder(projection)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                .addMatchingUsage(AudioAttributes.USAGE_GAME)
                .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                .build()
            val format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(RATE)
                .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                .build()
            val least = AudioRecord.getMinBufferSize(
                RATE, AudioFormat.CHANNEL_IN_STEREO, AudioFormat.ENCODING_PCM_16BIT,
            )
            record = newRecord(capture, format, maxOf(least, READ * 4))
            if (record.state != AudioRecord.STATE_INITIALIZED) {
                record.release()
                throw IllegalStateException("no capture")
            }
            val aac = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, RATE, CHANNELS).apply {
                setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
                setInteger(MediaFormat.KEY_BIT_RATE, BIT_RATE)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, READ)
            }
            codec.configure(aac, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        } catch (e: Exception) {
            codec.release()
            throw e
        }
    }

    // ScreenMirror checks the permission before making one of these.
    @SuppressLint("MissingPermission")
    private fun newRecord(
        capture: AudioPlaybackCaptureConfiguration,
        format: AudioFormat,
        bufferSize: Int,
    ): AudioRecord = AudioRecord.Builder()
        .setAudioFormat(format)
        .setBufferSizeInBytes(bufferSize)
        .setAudioPlaybackCaptureConfig(capture)
        .build()

    fun start() {
        codec.start()
        record.startRecording()
        running = true
        thread = Thread(::run, "tawam-sound").apply { start() }
    }

    private fun run() {
        // Ahead of the game that's playing it.
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val info = MediaCodec.BufferInfo()
        // The first sample's time; each later one is counted from it, so the
        // frames are evenly spaced, unless capture stalled.
        var startUs = 0L
        var frames = 0L
        try {
            while (running) {
                var fed = false
                val input = codec.dequeueInputBuffer(WAIT_US)
                if (input >= 0) {
                    val buffer = codec.getInputBuffer(input) ?: continue
                    val read = record.read(buffer, minOf(READ, buffer.capacity()), AudioRecord.READ_BLOCKING)
                    if (read < 0) {
                        Log.w(TAG, "capture failed: $read")
                        return
                    }
                    val readFrames = read / BYTES_PER_FRAME
                    val nowUs = System.nanoTime() / 1000
                    val startOfRead = nowUs - readFrames * 1_000_000L / RATE
                    if (frames == 0L || startOfRead - (startUs + frames * 1_000_000L / RATE) > STALL_US) {
                        startUs = startOfRead
                        frames = 0
                    }
                    val ptsUs = startUs + frames * 1_000_000L / RATE
                    frames += readFrames
                    codec.queueInputBuffer(input, 0, read, ptsUs, 0)
                    fed = true
                }
                while (running) {
                    // Waits a moment for what just went in: else it would stay
                    // until the next sound was read, 21 ms later.
                    val output = codec.dequeueOutputBuffer(info, if (fed) ENCODE_US else 0)
                    fed = false
                    if (output == MediaCodec.INFO_TRY_AGAIN_LATER) break
                    if (output < 0) continue
                    val buffer = codec.getOutputBuffer(output)
                    val answer = if (buffer != null && info.size > 0) {
                        TawamCore.mirrorSoundFrame(
                            buffer, info.offset, info.size, info.presentationTimeUs, info.flags,
                        )
                    } else {
                        0
                    }
                    codec.releaseOutputBuffer(output, false)
                    if (answer == 2) return
                }
            }
        } catch (e: IllegalStateException) {
            // Released meanwhile; or the codec failed, and the picture goes on.
            Log.w(TAG, "sound stopped", e)
        }
    }

    fun release() {
        running = false
        // Ends a read waiting for sound.
        try {
            record.stop()
        } catch (_: IllegalStateException) {
        }
        thread?.join(500)
        record.release()
        try {
            codec.stop()
        } catch (_: IllegalStateException) {
        }
        codec.release()
    }

    private companion object {
        const val TAG = "SoundCapture"
        const val RATE = 48_000
        const val CHANNELS = 2
        const val BYTES_PER_FRAME = 2 * CHANNELS
        const val BIT_RATE = 128_000

        /** Bytes taken from capture at a time: an AAC frame's worth, about 21 ms. */
        const val READ = 1024 * BYTES_PER_FRAME
        const val WAIT_US = 10_000L
        const val ENCODE_US = 8_000L

        /** Further behind the clock than this and capture missed some. */
        const val STALL_US = 100_000L
    }
}
