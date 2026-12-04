package org.k1.kdesk

import android.content.Context
import android.text.InputType
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection

/**
 * An invisible view that the on-screen keyboard types into. Nothing is shown
 * or stored here: every key goes straight to [onKey] as an X11 keysym.
 */
class KeyCaptureView(
    context: Context,
    private val onKey: (keysym: Int, pressed: Boolean) -> Unit,
) : View(context) {

    init {
        isFocusable = true
        isFocusableInTouchMode = true
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        // "Visible password" keeps the keyboard from composing/predicting words,
        // so we get plain key presses.
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or
            InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or
            InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN or
            EditorInfo.IME_ACTION_NONE

        return object : BaseInputConnection(this, false) {
            override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
                typeText(text)
                return true
            }

            override fun setComposingText(text: CharSequence, newCursorPosition: Int): Boolean {
                // Some keyboards compose anyway; send it as typed and forget it.
                typeText(text)
                return true
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                repeat(beforeLength) { tap(Keys.BACKSPACE) }
                repeat(afterLength) { tap(Keys.DELETE) }
                return true
            }

            override fun sendKeyEvent(event: KeyEvent): Boolean {
                val down = event.action == KeyEvent.ACTION_DOWN
                if (event.action != KeyEvent.ACTION_DOWN && event.action != KeyEvent.ACTION_UP) return true
                val special = Keys.forKeyCode(event.keyCode)
                if (special != null) {
                    onKey(special, down)
                } else if (down && event.unicodeChar > 0) {
                    tap(Keys.forChar(event.unicodeChar))
                }
                return true
            }
        }
    }

    private fun typeText(text: CharSequence) {
        var i = 0
        while (i < text.length) {
            val cp = Character.codePointAt(text, i)
            tap(Keys.forChar(cp))
            i += Character.charCount(cp)
        }
    }

    private fun tap(keysym: Int) {
        onKey(keysym, true)
        onKey(keysym, false)
    }
}
