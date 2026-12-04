package org.k1.kdesk

import android.view.KeyEvent

/** Android keys and characters -> X11 keysyms, which is what the host injects. */
object Keys {
    const val RETURN = 0xFF0D
    const val TAB = 0xFF09
    const val BACKSPACE = 0xFF08
    const val DELETE = 0xFFFF
    const val ESCAPE = 0xFF1B

    /** Keysym for a Unicode code point. Latin-1 keysyms equal the code point; the rest are 0x01000000 + U. */
    fun forChar(cp: Int): Int = when {
        cp == '\n'.code -> RETURN
        cp == '\t'.code -> TAB
        cp in 0x20..0x7e || cp in 0xa0..0xff -> cp
        else -> 0x01000000 or cp
    }

    /** Non-character keys. Null means "not one we send as a special key". */
    fun forKeyCode(code: Int): Int? = when (code) {
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> RETURN
        KeyEvent.KEYCODE_DEL -> BACKSPACE
        KeyEvent.KEYCODE_FORWARD_DEL -> DELETE
        KeyEvent.KEYCODE_TAB -> TAB
        KeyEvent.KEYCODE_ESCAPE -> ESCAPE
        KeyEvent.KEYCODE_DPAD_LEFT -> 0xFF51
        KeyEvent.KEYCODE_DPAD_UP -> 0xFF52
        KeyEvent.KEYCODE_DPAD_RIGHT -> 0xFF53
        KeyEvent.KEYCODE_DPAD_DOWN -> 0xFF54
        KeyEvent.KEYCODE_MOVE_HOME -> 0xFF50
        KeyEvent.KEYCODE_MOVE_END -> 0xFF57
        else -> null
    }
}
