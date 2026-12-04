package org.k1.kdesk

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.util.SparseArray
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.min

/** The pad at one moment; sticks are -32768..32767 with positive Y down, triggers 0..255. */
data class PadState(
    val buttons: Int = 0,
    val lx: Int = 0,
    val ly: Int = 0,
    val rx: Int = 0,
    val ry: Int = 0,
    val lt: Int = 0,
    val rt: Int = 0,
)

/**
 * An Xbox-style on-screen controller drawn over the video: two sticks, a
 * d-pad, A/B/X/Y, bumpers, triggers, and Back / Guide / Start.
 *
 * It only claims touches that land on a control. Anywhere else the touch falls
 * through to the video underneath, so the desktop stays usable with the pad open.
 *
 * [onState] gets the full state after every change, and whether any button or
 * trigger changed (as opposed to only a stick moving, which may be dropped
 * under load).
 */
class GamepadView(
    context: Context,
    private val onState: (state: PadState, buttonsChanged: Boolean) -> Unit,
) : View(context) {

    // ---- controls ------------------------------------------------------------

    private class Stick(val left: Boolean) {
        var cx = 0f; var cy = 0f; var baseR = 1f; var thumbR = 1f
        var dx = 0f; var dy = 0f
        var pointer = -1
        var downAt = 0L; var maxMove = 0f
        var clicking = false
    }

    private class DPad {
        var cx = 0f; var cy = 0f; var arm = 1f; var half = 1f
        var dirs = 0
        var pointer = -1
    }

    private class Button(
        val label: String,
        val bit: Int,            // Protocol.Pad bit, or 0 for a trigger
        val trigger: Int,        // 1 = left, 2 = right, 0 = not a trigger
        val face: Boolean,       // face buttons let a finger roll from one to the next
        val round: Boolean,
    ) {
        val rect = RectF()
        var pointer = -1
        val pressed get() = pointer >= 0
    }

    private val leftStick = Stick(true)
    private val rightStick = Stick(false)
    private val dpad = DPad()
    private val btnA = Button("A", Protocol.Pad.A, 0, true, true)
    private val btnB = Button("B", Protocol.Pad.B, 0, true, true)
    private val btnX = Button("X", Protocol.Pad.X, 0, true, true)
    private val btnY = Button("Y", Protocol.Pad.Y, 0, true, true)
    private val btnLB = Button("LB", Protocol.Pad.LB, 0, false, false)
    private val btnRB = Button("RB", Protocol.Pad.RB, 0, false, false)
    private val btnLT = Button("LT", 0, 1, false, false)
    private val btnRT = Button("RT", 0, 2, false, false)
    private val btnBack = Button("BACK", Protocol.Pad.BACK, 0, false, false)
    private val btnStart = Button("START", Protocol.Pad.START, 0, false, false)
    private val btnGuide = Button("●", Protocol.Pad.GUIDE, 0, false, true)
    private val buttons = listOf(btnA, btnB, btnX, btnY, btnLB, btnRB, btnLT, btnRT, btnBack, btnStart, btnGuide)
    private val faceButtons = listOf(btnA, btnB, btnX, btnY)

    /** Which control each finger (by pointer id) is on. */
    private val owners = SparseArray<Any>()

    private var last = PadState()

    // Room to leave for the side bar.
    private var insetL = 0; private var insetT = 0; private var insetR = 0; private var insetB = 0

    // ---- drawing tools -------------------------------------------------------

    private val outline = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = 0xDDFFFFFF.toInt()
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.FILL; color = 0x66FFFFFF }
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0xEEFFFFFF.toInt()
        textAlign = Paint.Align.CENTER
        isFakeBoldText = true
    }
    private val crossPath = Path()

    /** Keep clear of the side bar (px). */
    fun setInsets(left: Int, top: Int, right: Int, bottom: Int) {
        if (left == insetL && top == insetT && right == insetR && bottom == insetB) return
        insetL = left; insetT = top; insetR = right; insetB = bottom
        layoutControls()
        invalidate()
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        layoutControls()
    }

    override fun onVisibilityChanged(changedView: View, visibility: Int) {
        super.onVisibilityChanged(changedView, visibility)
        if (visibility != VISIBLE) releaseAll()
    }

    // ---- layout --------------------------------------------------------------

    private fun layoutControls() {
        val l = insetL.toFloat()
        val t = insetT.toFloat()
        val r = (width - insetR).toFloat()
        val b = (height - insetB).toFloat()
        val w = r - l
        val h = b - t
        if (w <= 0f || h <= 0f) return
        val s = min(w, h)
        val landscape = w >= h

        for (st in listOf(leftStick, rightStick)) {
            st.baseR = 0.14f * s
            st.thumbR = 0.07f * s
        }
        dpad.arm = 0.15f * s
        dpad.half = 0.055f * s
        val faceD = 0.12f * s
        val faceR = 0.065f * s

        val abxyX: Float; val abxyY: Float
        if (landscape) {
            leftStick.cx = l + 0.17f * w; leftStick.cy = t + 0.56f * h
            dpad.cx = l + 0.31f * w; dpad.cy = t + 0.80f * h
            abxyX = r - 0.15f * w; abxyY = t + 0.42f * h
            rightStick.cx = r - 0.19f * w; rightStick.cy = t + 0.80f * h
        } else {
            leftStick.cx = l + 0.25f * w; leftStick.cy = b - 0.55f * w
            dpad.cx = l + 0.27f * w; dpad.cy = b - 0.20f * w
            abxyX = r - 0.27f * w; abxyY = b - 0.55f * w
            rightStick.cx = r - 0.25f * w; rightStick.cy = b - 0.20f * w
        }
        for ((btn, pos) in listOf(
            btnA to (abxyX to abxyY + faceD),
            btnB to (abxyX + faceD to abxyY),
            btnX to (abxyX - faceD to abxyY),
            btnY to (abxyX to abxyY - faceD),
        )) {
            btn.rect.set(pos.first - faceR, pos.second - faceR, pos.first + faceR, pos.second + faceR)
        }

        // Bumpers and triggers in the top corners, trigger above bumper.
        val pw = 0.28f * s
        val ph = 0.095f * s
        val m = 0.03f * s
        btnLT.rect.set(l + m, t + m, l + m + pw, t + m + ph)
        btnLB.rect.set(l + m, t + m + ph + 0.01f * s, l + m + pw, t + m + 2 * ph + 0.01f * s)
        btnRT.rect.set(r - m - pw, t + m, r - m, t + m + ph)
        btnRB.rect.set(r - m - pw, t + m + ph + 0.01f * s, r - m, t + m + 2 * ph + 0.01f * s)

        // Back / Guide / Start along the top middle.
        val cx = (l + r) / 2f
        val gr = 0.05f * s
        btnGuide.rect.set(cx - gr, t + m, cx + gr, t + m + 2 * gr)
        val sw = 0.19f * s
        val sh = 0.075f * s
        val sy = t + m + gr - sh / 2f
        btnBack.rect.set(cx - gr - 0.03f * s - sw, sy, cx - gr - 0.03f * s, sy + sh)
        btnStart.rect.set(cx + gr + 0.03f * s, sy, cx + gr + 0.03f * s + sw, sy + sh)

        outline.strokeWidth = max(2f, 0.006f * s)
        text.textSize = 0.04f * s
    }

    // ---- touch ---------------------------------------------------------------

    private fun dist(x: Float, y: Float, cx: Float, cy: Float) = hypot(x - cx, y - cy)

    /** The control under a point, or null. */
    private fun hit(x: Float, y: Float): Any? {
        for (st in listOf(leftStick, rightStick)) {
            if (dist(x, y, st.cx, st.cy) <= st.baseR * 1.3f && st.pointer < 0) return st
        }
        if (abs(x - dpad.cx) <= dpad.arm * 1.1f && abs(y - dpad.cy) <= dpad.arm * 1.1f && dpad.pointer < 0) return dpad
        for (b in buttons) {
            if (b.pointer >= 0) continue
            val inflate = if (b.round) b.rect.width() * 0.15f else b.rect.height() * 0.2f
            if (x >= b.rect.left - inflate && x <= b.rect.right + inflate &&
                y >= b.rect.top - inflate && y <= b.rect.bottom + inflate
            ) return b
        }
        return null
    }

    private fun faceAt(x: Float, y: Float): Button? =
        faceButtons.firstOrNull { dist(x, y, it.rect.centerX(), it.rect.centerY()) <= it.rect.width() * 0.65f }

    private fun claim(c: Any, id: Int, x: Float, y: Float) {
        owners.put(id, c)
        when (c) {
            is Stick -> {
                c.pointer = id
                c.downAt = System.currentTimeMillis()
                c.maxMove = 0f
                moveStick(c, x, y)
            }
            is DPad -> {
                c.pointer = id
                setDpad(c, x, y)
            }
            is Button -> c.pointer = id
        }
    }

    private fun moveStick(st: Stick, x: Float, y: Float) {
        var dx = x - st.cx
        var dy = y - st.cy
        val len = hypot(dx, dy)
        if (len > st.baseR) {
            dx *= st.baseR / len
            dy *= st.baseR / len
        }
        st.dx = dx
        st.dy = dy
        st.maxMove = max(st.maxMove, min(len, st.baseR))
    }

    private fun setDpad(d: DPad, x: Float, y: Float) {
        val t = d.arm * 0.28f
        val dx = x - d.cx
        val dy = y - d.cy
        var m = 0
        if (dx > t) m = m or Protocol.Pad.DPAD_RIGHT
        if (dx < -t) m = m or Protocol.Pad.DPAD_LEFT
        if (dy > t) m = m or Protocol.Pad.DPAD_DOWN
        if (dy < -t) m = m or Protocol.Pad.DPAD_UP
        d.dirs = m
    }

    private fun release(id: Int) {
        val c = owners.get(id) ?: return
        owners.remove(id)
        when (c) {
            is Stick -> {
                val quickTap = System.currentTimeMillis() - c.downAt < 220 && c.maxMove < c.baseR * 0.2f
                c.pointer = -1
                c.dx = 0f
                c.dy = 0f
                if (quickTap) {
                    // A quick tap on the stick is a click (L3 / R3).
                    c.clicking = true
                    postDelayed({ c.clicking = false; emit() }, 90)
                }
            }
            is DPad -> { c.pointer = -1; c.dirs = 0 }
            is Button -> c.pointer = -1
        }
    }

    private fun releaseAll() {
        for (i in owners.size() - 1 downTo 0) release(owners.keyAt(i))
        emit()
        invalidate()
    }

    override fun onTouchEvent(ev: MotionEvent): Boolean {
        if (visibility != VISIBLE) return false
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                val i = ev.actionIndex
                // Not on a control: let the touch fall through to the video.
                val c = hit(ev.getX(i), ev.getY(i)) ?: return false
                claim(c, ev.getPointerId(i), ev.getX(i), ev.getY(i))
            }
            MotionEvent.ACTION_MOVE -> {
                for (i in 0 until ev.pointerCount) {
                    val id = ev.getPointerId(i)
                    val x = ev.getX(i)
                    val y = ev.getY(i)
                    when (val c = owners.get(id) ?: continue) {
                        is Stick -> moveStick(c, x, y)
                        is DPad -> setDpad(c, x, y)
                        is Button -> if (c.face) {
                            // Roll from one face button to the next without lifting.
                            val now = faceAt(x, y)
                            if (now != c && (now == null || !now.pressed)) {
                                c.pointer = -1
                                if (now != null) {
                                    now.pointer = id
                                    owners.put(id, now)
                                } else {
                                    owners.remove(id)
                                }
                            }
                        }
                    }
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> release(ev.getPointerId(ev.actionIndex))
            MotionEvent.ACTION_CANCEL -> for (i in owners.size() - 1 downTo 0) release(owners.keyAt(i))
        }
        emit()
        invalidate()
        return owners.size() > 0 || ev.actionMasked == MotionEvent.ACTION_UP ||
            ev.actionMasked == MotionEvent.ACTION_POINTER_UP
    }

    // ---- state ---------------------------------------------------------------

    private fun axis(st: Stick): Pair<Int, Int> {
        var nx = st.dx / st.baseR
        var ny = st.dy / st.baseR
        val len = hypot(nx, ny)
        if (len < DEADZONE) return 0 to 0
        // Rescale so the output starts at 0 right outside the dead zone.
        val k = min(1f, (len - DEADZONE) / (1f - DEADZONE)) / len
        nx *= k
        ny *= k
        return (nx * 32767f).toInt() to (ny * 32767f).toInt()
    }

    private fun current(): PadState {
        var mask = dpad.dirs
        var lt = 0
        var rt = 0
        for (b in buttons) {
            if (!b.pressed) continue
            mask = mask or b.bit
            if (b.trigger == 1) lt = 255
            if (b.trigger == 2) rt = 255
        }
        if (leftStick.clicking) mask = mask or Protocol.Pad.L3
        if (rightStick.clicking) mask = mask or Protocol.Pad.R3
        val (lx, ly) = axis(leftStick)
        val (rx, ry) = axis(rightStick)
        return PadState(mask, lx, ly, rx, ry, lt, rt)
    }

    private fun emit() {
        val now = current()
        if (now == last) return
        val buttonsChanged = now.buttons != last.buttons || now.lt != last.lt || now.rt != last.rt
        if ((now.buttons and last.buttons.inv()) != 0 || (now.lt > last.lt) || (now.rt > last.rt)) {
            performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
        }
        last = now
        onState(now, buttonsChanged)
    }

    // ---- drawing -------------------------------------------------------------

    override fun onDraw(c: Canvas) {
        for (st in listOf(leftStick, rightStick)) {
            c.drawCircle(st.cx, st.cy, st.baseR, outline)
            val tx = st.cx + st.dx
            val ty = st.cy + st.dy
            if (st.pointer >= 0 || st.clicking) c.drawCircle(tx, ty, st.thumbR, fill)
            c.drawCircle(tx, ty, st.thumbR, outline)
        }

        drawDpad(c)

        for (b in buttons) {
            if (b.pressed) {
                if (b.round) c.drawOval(b.rect, fill) else c.drawRoundRect(b.rect, b.rect.height() / 2, b.rect.height() / 2, fill)
            }
            if (b.round) c.drawOval(b.rect, outline) else c.drawRoundRect(b.rect, b.rect.height() / 2, b.rect.height() / 2, outline)
            val ty = b.rect.centerY() - (text.ascent() + text.descent()) / 2f
            c.drawText(b.label, b.rect.centerX(), ty, text)
        }
    }

    private fun drawDpad(c: Canvas) {
        val e = dpad.arm
        val a = dpad.half
        val cx = dpad.cx
        val cy = dpad.cy
        // highlight the pressed directions first, so the outline sits on top
        if (dpad.dirs and Protocol.Pad.DPAD_UP != 0) c.drawRect(cx - a, cy - e, cx + a, cy - a, fill)
        if (dpad.dirs and Protocol.Pad.DPAD_DOWN != 0) c.drawRect(cx - a, cy + a, cx + a, cy + e, fill)
        if (dpad.dirs and Protocol.Pad.DPAD_LEFT != 0) c.drawRect(cx - e, cy - a, cx - a, cy + a, fill)
        if (dpad.dirs and Protocol.Pad.DPAD_RIGHT != 0) c.drawRect(cx + a, cy - a, cx + e, cy + a, fill)
        crossPath.reset()
        crossPath.moveTo(cx - a, cy - e)
        crossPath.lineTo(cx + a, cy - e)
        crossPath.lineTo(cx + a, cy - a)
        crossPath.lineTo(cx + e, cy - a)
        crossPath.lineTo(cx + e, cy + a)
        crossPath.lineTo(cx + a, cy + a)
        crossPath.lineTo(cx + a, cy + e)
        crossPath.lineTo(cx - a, cy + e)
        crossPath.lineTo(cx - a, cy + a)
        crossPath.lineTo(cx - e, cy + a)
        crossPath.lineTo(cx - e, cy - a)
        crossPath.lineTo(cx - a, cy - a)
        crossPath.close()
        c.drawPath(crossPath, outline)
    }

    private companion object {
        const val DEADZONE = 0.10f
    }
}
