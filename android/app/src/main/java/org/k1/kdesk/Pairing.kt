package org.k1.kdesk

import android.content.Context
import java.net.Socket
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager

/**
 * A PC paired by QR code: `kdesk://pair?h=host&p=port&f=certSha256&t=token`
 * (see `wifi.rs` on the host).
 */
class Pairing(
    val host: String,
    val port: Int,
    private val fingerprint: ByteArray,
    private val token: ByteArray,
) {
    /**
     * Encrypt [raw] with TLS, accepting only the certificate named in the QR
     * code, then prove we are paired by sending the token.
     */
    fun secure(raw: Socket, timeoutMs: Int): Socket {
        val context = SSLContext.getInstance("TLS")
        context.init(null, arrayOf(Pinned(fingerprint)), null)
        raw.soTimeout = timeoutMs
        val tls = context.socketFactory.createSocket(raw, host, port, true) as SSLSocket
        tls.startHandshake()
        tls.outputStream.write(token)
        tls.outputStream.flush()
        // Back to blocking: the host may sit at a permission dialog.
        raw.soTimeout = 0
        return tls
    }

    private class Pinned(private val fingerprint: ByteArray) : X509TrustManager {
        override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
            val leaf = chain?.firstOrNull() ?: throw CertificateException("no certificate")
            val actual = MessageDigest.getInstance("SHA-256").digest(leaf.encoded)
            if (!MessageDigest.isEqual(actual, fingerprint)) {
                throw CertificateException("this isn't the paired PC")
            }
        }

        override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) {
            throw CertificateException("not a server")
        }

        override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
    }

    companion object {
        private const val PREFS = "pairing"
        private const val KEY = "link"
        private const val PREFIX = "kdesk://pair?"

        /** Null if [link] isn't a complete, well-formed pairing link. */
        fun parse(link: String): Pairing? {
            if (!link.startsWith(PREFIX)) return null
            val values = link.removePrefix(PREFIX).split('&').associate {
                it.substringBefore('=') to it.substringAfter('=', "")
            }
            val host = values["h"]?.takeIf { it.isNotEmpty() } ?: return null
            val port = values["p"]?.toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
            val fingerprint = hex(values["f"]) ?: return null
            val token = hex(values["t"]) ?: return null
            return Pairing(host, port, fingerprint, token)
        }

        /** 32 bytes written as 64 hex digits. */
        private fun hex(text: String?): ByteArray? {
            if (text == null || text.length != 64) return null
            val bytes = ByteArray(32)
            for (i in bytes.indices) {
                val value = text.substring(i * 2, i * 2 + 2).toIntOrNull(16) ?: return null
                bytes[i] = value.toByte()
            }
            return bytes
        }

        fun load(context: Context): Pairing? =
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY, null)?.let(::parse)

        fun save(context: Context, link: String) {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY, link).apply()
        }
    }
}
