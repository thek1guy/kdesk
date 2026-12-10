package org.k1.kdesk

import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder

/**
 * Records the phone's microphone (48 kHz mono 16-bit) and hands 20 ms chunks
 * to [send] on a worker thread. The caller must hold the RECORD_AUDIO
 * permission.
 */
class MicCapture(private val send: (pcm: ByteArray, length: Int) -> Unit) {
    private var thread: Thread? = null
    @Volatile private var running = false

    /** False if the microphone couldn't be opened. */
    @Synchronized
    fun start(): Boolean {
        if (thread != null) return true
        val min = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        if (min <= 0) return false
        val record = open(maxOf(min, CHUNK * 8)) ?: return false
        running = true
        thread = Thread({ pump(record) }, "kdesk-mic").also {
            it.isDaemon = true
            it.start()
        }
        return true
    }

    @Synchronized
    fun stop() {
        running = false
        thread?.interrupt()
        thread = null
    }

    /** Voice-call processing (echo cancellation) first, since the phone may be playing the PC's sound. */
    private fun open(bufferBytes: Int): AudioRecord? {
        for (source in intArrayOf(MediaRecorder.AudioSource.VOICE_COMMUNICATION, MediaRecorder.AudioSource.MIC)) {
            try {
                val r = AudioRecord(source, RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, bufferBytes)
                if (r.state == AudioRecord.STATE_INITIALIZED) return r
                r.release()
            } catch (_: Exception) {
            }
        }
        return null
    }

    private fun pump(record: AudioRecord) {
        val buffer = ByteArray(CHUNK)
        try {
            record.startRecording()
            while (running) {
                val n = record.read(buffer, 0, buffer.size)
                if (n <= 0) break
                send(buffer, n)
            }
        } catch (_: Exception) {
        } finally {
            try {
                record.stop()
            } catch (_: Exception) {
            }
            record.release()
        }
    }

    private companion object {
        const val RATE = 48000
        /** 20 ms: 960 samples of 2 bytes. */
        const val CHUNK = 1920
    }
}
