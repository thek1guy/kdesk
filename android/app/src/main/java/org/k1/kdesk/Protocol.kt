package org.k1.kdesk

import java.io.DataInputStream
import java.io.IOException
import java.nio.ByteBuffer

/**
 * kDesk wire protocol, mirror of `crates/kdesk-proto/src/lib.rs`.
 * Keep the two in sync; the layout is documented at the top of that file.
 *
 * Frame: kind u8 | payload length u32 big-endian | payload. Integers in
 * payloads are big-endian too (which is also ByteBuffer's default).
 */
object Protocol {
    const val VERSION = 1
    const val DEFAULT_PORT = 7420

    const val HEADER_LEN = 5
    const val MAX_PAYLOAD = 16 * 1024 * 1024

    const val KIND_HELLO = 0x01
    const val KIND_CONFIG = 0x02
    const val KIND_VIDEO = 0x03
    const val KIND_TOUCH = 0x10
    const val KIND_PING = 0x20
    const val KIND_PONG = 0x21
    const val KIND_REQUEST_KEYFRAME = 0x30
    const val KIND_KEY = 0x40
    const val KIND_CAPS = 0x04
    const val KIND_AUDIO_CAPS = 0x05
    const val KIND_AUDIO = 0x60
    const val KIND_MIC = 0x61
    const val KIND_AUDIO_CONTROL = 0x62
    const val KIND_GAMEPAD = 0x50
    const val KIND_GAMEPAD_ATTACH = 0x51

    /** Gamepad button bits, same as `kdesk_proto::pad` on the host. */
    object Pad {
        const val A = 1 shl 0
        const val B = 1 shl 1
        const val X = 1 shl 2
        const val Y = 1 shl 3
        const val LB = 1 shl 4
        const val RB = 1 shl 5
        const val BACK = 1 shl 6
        const val START = 1 shl 7
        const val GUIDE = 1 shl 8
        const val L3 = 1 shl 9
        const val R3 = 1 shl 10
        const val DPAD_UP = 1 shl 11
        const val DPAD_DOWN = 1 shl 12
        const val DPAD_LEFT = 1 shl 13
        const val DPAD_RIGHT = 1 shl 14
    }
    const val KIND_SCREEN_SIZE = 0x31

    const val CODEC_H264 = 1

    const val FLAG_KEYFRAME = 0b01
    const val FLAG_CONFIG = 0b10

    const val TOUCH_DOWN = 0
    const val TOUCH_MOVE = 1
    const val TOUCH_UP = 2
    const val TOUCH_CANCEL = 3

    // ---- client -> host -------------------------------------------------

    fun hello(width: Int, height: Int, name: String): ByteArray {
        val nameBytes = name.toByteArray(Charsets.UTF_8)
        val b = ByteBuffer.allocate(10 + nameBytes.size)
        b.putShort(VERSION.toShort())
        b.putInt(width)
        b.putInt(height)
        b.put(nameBytes)
        return frame(KIND_HELLO, b.array())
    }

    /** [x] and [y] are normalised 0..65535 over the video. */
    fun touch(action: Int, pointerId: Int, x: Int, y: Int): ByteArray {
        val b = ByteBuffer.allocate(6)
        b.put(action.toByte())
        b.put(pointerId.toByte())
        b.putShort(x.coerceIn(0, 65535).toShort())
        b.putShort(y.coerceIn(0, 65535).toShort())
        return frame(KIND_TOUCH, b.array())
    }

    fun pong(token: Long): ByteArray =
        frame(KIND_PONG, ByteBuffer.allocate(8).putLong(token).array())

    /**
     * The whole pad. Sticks are -32768..32767 with positive Y *down*;
     * triggers are 0..255.
     */
    fun gamepad(buttons: Int, lx: Int, ly: Int, rx: Int, ry: Int, lt: Int, rt: Int): ByteArray {
        val b = ByteBuffer.allocate(14)
        b.putInt(buttons)
        b.putShort(lx.coerceIn(-32768, 32767).toShort())
        b.putShort(ly.coerceIn(-32768, 32767).toShort())
        b.putShort(rx.coerceIn(-32768, 32767).toShort())
        b.putShort(ry.coerceIn(-32768, 32767).toShort())
        b.put(lt.coerceIn(0, 255).toByte())
        b.put(rt.coerceIn(0, 255).toByte())
        return frame(KIND_GAMEPAD, b.array())
    }

    /** The overlay opened (true) or closed (false); the host's pad exists while attached. */
    fun gamepadAttach(attached: Boolean): ByteArray =
        frame(KIND_GAMEPAD_ATTACH, byteArrayOf(if (attached) 1 else 0))

    /** A key press or release as an X11 keysym. */
    fun key(keysym: Int, pressed: Boolean): ByteArray {
        val b = ByteBuffer.allocate(5)
        b.putInt(keysym)
        b.put(if (pressed) 1 else 0)
        return frame(KIND_KEY, b.array())
    }

    /** The phone's screen as it is right now; sent again when it rotates. */
    fun screenSize(width: Int, height: Int): ByteArray {
        val b = ByteBuffer.allocate(8)
        b.putInt(width)
        b.putInt(height)
        return frame(KIND_SCREEN_SIZE, b.array())
    }

    /** What the phone wants right now: the PC's sound, and/or its own microphone. */
    fun audioControl(speaker: Boolean, mic: Boolean): ByteArray =
        frame(KIND_AUDIO_CONTROL, byteArrayOf(if (speaker) 1 else 0, if (mic) 1 else 0))

    /** The first [length] bytes of [pcm]: 48 kHz mono 16-bit little-endian samples. */
    fun mic(pcm: ByteArray, length: Int): ByteArray {
        val b = ByteBuffer.allocate(HEADER_LEN + length)
        b.put(KIND_MIC.toByte())
        b.putInt(length)
        b.put(pcm, 0, length)
        return b.array()
    }

    fun requestKeyframe(): ByteArray = frame(KIND_REQUEST_KEYFRAME, ByteArray(0))

    private fun frame(kind: Int, payload: ByteArray): ByteArray {
        val b = ByteBuffer.allocate(HEADER_LEN + payload.size)
        b.put(kind.toByte())
        b.putInt(payload.size)
        b.put(payload)
        return b.array()
    }

    // ---- host -> client -------------------------------------------------

    /**
     * Read one message. Blocks. Throws [IOException] on EOF or a corrupt
     * stream. Unknown kinds are skipped by returning [HostMessage.Ignored].
     */
    fun read(input: DataInputStream): HostMessage {
        val kind = input.readUnsignedByte()
        val len = input.readInt()
        if (len < 0 || len > MAX_PAYLOAD) throw IOException("bad payload length $len")
        val payload = ByteArray(len)
        input.readFully(payload)
        return decode(kind, payload)
    }

    fun decode(kind: Int, payload: ByteArray): HostMessage {
        val b = ByteBuffer.wrap(payload)
        return when (kind) {
            KIND_CONFIG -> {
                need(kind, payload, 11)
                val version = b.getShort().toInt() and 0xffff
                if (version != VERSION) {
                    throw IOException("host speaks protocol v$version, this app speaks v$VERSION")
                }
                HostMessage.Config(width = b.getInt(), height = b.getInt(), codec = b.get().toInt() and 0xff)
            }
            KIND_VIDEO -> {
                need(kind, payload, 9)
                val pts = b.getLong()
                val flags = b.get().toInt() and 0xff
                // The access unit is payload[9..]; keep the array, skip the copy.
                HostMessage.Video(ptsUs = pts, flags = flags, data = payload, offset = 9)
            }
            KIND_CAPS -> {
                need(kind, payload, 2)
                HostMessage.Caps(keyboard = payload[0].toInt() != 0, gamepad = payload[1].toInt() != 0)
            }
            KIND_AUDIO_CAPS -> {
                need(kind, payload, 2)
                HostMessage.AudioCaps(speaker = payload[0].toInt() != 0, mic = payload[1].toInt() != 0)
            }
            KIND_AUDIO -> HostMessage.Audio(payload)
            KIND_PING -> {
                need(kind, payload, 8)
                HostMessage.Ping(b.getLong())
            }
            KIND_PONG -> {
                need(kind, payload, 8)
                HostMessage.Pong(b.getLong())
            }
            else -> HostMessage.Ignored(kind)
        }
    }

    private fun need(kind: Int, payload: ByteArray, n: Int) {
        if (payload.size < n) {
            throw IOException("message 0x${kind.toString(16)} too short: ${payload.size} < $n")
        }
    }
}

sealed interface HostMessage {
    data class Config(val width: Int, val height: Int, val codec: Int) : HostMessage

    /** Annex-B H.264 access unit at `data[offset until data.size]`. */
    class Video(val ptsUs: Long, val flags: Int, val data: ByteArray, val offset: Int) : HostMessage {
        val isKeyframe: Boolean get() = flags and Protocol.FLAG_KEYFRAME != 0
        val size: Int get() = data.size - offset
    }

    /** What the host can do: keyboard typing, a virtual gamepad. */
    data class Caps(val keyboard: Boolean, val gamepad: Boolean) : HostMessage

    /** Whether the PC can play the phone's audio and take its microphone. */
    data class AudioCaps(val speaker: Boolean, val mic: Boolean) : HostMessage

    /** The PC's sound: 48 kHz stereo 16-bit little-endian PCM. */
    class Audio(val pcm: ByteArray) : HostMessage

    data class Ping(val token: Long) : HostMessage
    data class Pong(val token: Long) : HostMessage
    data class Ignored(val kind: Int) : HostMessage
}
