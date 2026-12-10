package org.k1.kdesk

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.view.View

/**
 * One button of the side bar: a rounded square with a white outline and a
 * line icon, drawn in code (no image files).
 */
class ToolIconView(context: Context, private val kind: Kind) : View(context) {
    enum class Kind { KEYBOARD, GAMEPAD, SPEAKER, MIC, EXIT }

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
            Kind.SPEAKER -> {
                val cone = Path().apply {
                    moveTo(11f * u, 20f * u)
                    lineTo(17f * u, 20f * u)
                    lineTo(24f * u, 14f * u)
                    lineTo(24f * u, 34f * u)
                    lineTo(17f * u, 28f * u)
                    lineTo(11f * u, 28f * u)
                    close()
                }
                c.drawPath(cone, line)
                c.drawArc(RectF(16f * u, 16f * u, 32f * u, 32f * u), -50f, 100f, false, line)
                c.drawArc(RectF(10f * u, 10f * u, 38f * u, 38f * u), -50f, 100f, false, line)
                // Crossed out while it is off.
                if (!active) c.drawLine(12f * u, 36f * u, 38f * u, 12f * u, line)
            }
            Kind.MIC -> {
                c.drawRoundRect(19f * u, 10f * u, 29f * u, 28f * u, 5f * u, 5f * u, line)
                c.drawArc(RectF(14f * u, 17f * u, 34f * u, 35f * u), 0f, 180f, false, line)
                c.drawLine(24f * u, 35f * u, 24f * u, 39f * u, line)
                c.drawLine(19f * u, 39f * u, 29f * u, 39f * u, line)
            }
            Kind.EXIT -> {
                line.strokeWidth = 2.8f * u
                c.drawLine(15f * u, 15f * u, 33f * u, 33f * u, line)
                c.drawLine(33f * u, 15f * u, 15f * u, 33f * u, line)
            }
        }
    }
}
