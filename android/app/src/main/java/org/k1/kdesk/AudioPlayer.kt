package org.k1.kdesk

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.os.Build
import java.util.concurrent.LinkedBlockingQueue

/**
 * Plays the PC's sound: 48 kHz stereo 16-bit PCM from the host.
 *
 * [submit] is called on the network thread; a worker thread feeds the
 * speaker. If the phone falls behind, the oldest sound is thrown away so the
 * delay never builds up.
 */
class AudioPlayer {
    private val queue = LinkedBlockingQueue<ByteArray>()
    private var thread: Thread? = null
    @Volatile private var running = false

    @Synchronized
    fun start() {
        if (thread != null) return
        running = true
        queue.clear()
        thread = Thread({ play() }, "kdesk-audio").also {
            it.isDaemon = true
            it.start()
        }
    }

    @Synchronized
    fun stop() {
        running = false
        thread?.interrupt()
        thread = null
        queue.clear()
    }

    fun submit(msg: HostMessage.Audio) {
        if (!running) return
        queue.offer(msg.pcm)
        while (queue.size > MAX_QUEUED) queue.poll()
    }

    private fun play() {
        val min = AudioTrack.getMinBufferSize(RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT)
        if (min <= 0) return
        val builder = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build(),
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(RATE)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                    .build(),
            )
            .setBufferSizeInBytes(min * 2)
            .setTransferMode(AudioTrack.MODE_STREAM)
        if (Build.VERSION.SDK_INT >= 26) builder.setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
        val track = try {
            builder.build()
        } catch (e: Exception) {
            return
        }
        try {
            track.play()
            while (running) {
                val chunk = queue.take()
                if (track.write(chunk, 0, chunk.size) < 0) break
            }
        } catch (_: InterruptedException) {
            // stop() was called
        } finally {
            track.release()
        }
    }

    private companion object {
        const val RATE = 48000
        /** About 100-200 ms of sound, depending on the host's chunk size. */
        const val MAX_QUEUED = 12
    }
}
