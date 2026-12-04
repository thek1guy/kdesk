package org.k1.kdesk

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.view.View

/**
 * One button of the side bar: a rounded square with a white outline and a
 * line icon, drawn in code (no image files).
 */
class ToolIconView(context: Context, private val kind: Kind) : View(context) {
    enum class Kind { KEYBOARD, GAMEPAD, EXIT }

    /** Lit up, e.g. while the gamepad overlay is open. */
    var active = false
        set(v) {
            field = v
            invalidate()
        }

    /** False when the PC can't do this; the button dims but still explains itself when tapped. */
    var available = true
        set(v) {
            field = v
            alpha = if (v) 1f else 0.4f
        }

    private val line = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.WHITE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    private val solid = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL }

    override fun onDraw(c: Canvas) {
        val u = width / 48f // the icons are laid out on a 48 x 48 grid

        solid.color = if (active) 0x66FFFFFF else 0x88000000.toInt()
        c.drawRoundRect(1.5f * u, 1.5f * u, 46.5f * u, 46.5f * u, 6f * u, 6f * u, solid)
        line.strokeWidth = 2.6f * u
        c.drawRoundRect(1.5f * u, 1.5f * u, 46.5f * u, 46.5f * u, 6f * u, 6f * u, line)

        line.strokeWidth = 2f * u
        solid.color = Color.WHITE
        when (kind) {
            Kind.KEYBOARD -> {
                c.drawRoundRect(8f * u, 15f * u, 40f * u, 33f * u, 3f * u, 3f * u, line)
                for (i in 0 until 5) c.drawCircle((13f + i * 5.5f) * u, 20f * u, 1.2f * u, solid)
                for (i in 0 until 4) c.drawCircle((15.8f + i * 5.5f) * u, 25f * u, 1.2f * u, solid)
                c.drawLine(17f * u, 29.5f * u, 31f * u, 29.5f * u, line)
            }
            Kind.GAMEPAD -> {
                c.drawRoundRect(7f * u, 16f * u, 41f * u, 33f * u, 8f * u, 8f * u, line)
                // d-pad
                c.drawLine(14f * u, 24.5f * u, 20f * u, 24.5f * u, line)
                c.drawLine(17f * u, 21.5f * u, 17f * u, 27.5f * u, line)
                // buttons
                c.drawCircle(30f * u, 24.5f * u, 1.5f * u, solid)
                c.drawCircle(34.5f * u, 24.5f * u, 1.5f * u, solid)
            }
            Kind.EXIT -> {
                line.strokeWidth = 2.8f * u
                c.drawLine(15f * u, 15f * u, 33f * u, 33f * u, line)
                c.drawLine(33f * u, 15f * u, 15f * u, 33f * u, line)
            }
        }
    }
}
