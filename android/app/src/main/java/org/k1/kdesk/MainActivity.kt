package org.k1.kdesk

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Full-screen video of the PC's virtual monitor, with touch sent back.
 *
 * Touch coordinates are normalised over the *video rectangle* (the surface is
 * letterboxed to the stream's aspect ratio), so a touch lands where the finger
 * is on the picture no matter the phone's own screen shape.
 */
class MainActivity : Activity(), SurfaceHolder.Callback, HostConnection.Listener {

    private companion object {
        const val REQUEST_MIC = 41
    }

    private val main = Handler(Looper.getMainLooper())

    /** Guards [surface], [videoW], [videoH] and decoder start/stop. */
    private val lock = Any()
    private var surface: Surface? = null
    private var videoW = 0
    private var videoH = 0

    private lateinit var root: FrameLayout
    private lateinit var surfaceView: SurfaceView
    private lateinit var statusView: TextView
    private lateinit var connection: HostConnection
    private lateinit var decoder: VideoDecoder
    private lateinit var toolbar: LinearLayout
    private lateinit var keyView: KeyCaptureView
    private lateinit var gamepadView: GamepadView
    private lateinit var keyboardBtn: ToolIconView
    private lateinit var gamepadBtn: ToolIconView
    private lateinit var speakerBtn: ToolIconView
    private lateinit var micBtn: ToolIconView

    private val player = AudioPlayer()
    private val micCapture = MicCapture { pcm, n -> connection.send(Protocol.mic(pcm, n), droppable = true) }

    /** What the PC said it can do with audio (main thread). */
    private var speakerCap = false
    private var micCap = false

    /** What the buttons show. The PC's sound plays here until you turn it off. */
    private var speakerOn = true
    private var micOn = false
    private var keyboardShown = false

    /** What the PC said it can do (main thread). Unknown until the host's Caps arrives. */
    private var keyboardCap = false
    private var gamepadCap = false
    private var gamepadOn = false

    /** Main thread only. True while video is on screen. */
    private var streaming = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
        surfaceView = SurfaceView(this)
        root.addView(
            surfaceView,
            FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT),
        )
        statusView = TextView(this).apply {
            setTextColor(Color.WHITE)
            textSize = 18f
            gravity = Gravity.CENTER
            setPadding(48, 48, 48, 48)
            text = "kDesk"
        }
        root.addView(
            statusView,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER,
            ),
        )
        // The on-screen gamepad sits over the video; touches that miss its controls fall through to the video.
        gamepadView = GamepadView(this) { state, buttonsChanged ->
            connection.send(
                Protocol.gamepad(state.buttons, state.lx, state.ly, state.rx, state.ry, state.lt, state.rt),
                droppable = !buttonsChanged,
            )
        }
        gamepadView.visibility = View.GONE
        gamepadView.setInsets(0, 0, dp(64), 0)
        root.addView(gamepadView, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))

        // Keys typed on the on-screen keyboard land here, then go to the PC.
        keyView = KeyCaptureView(this) { keysym, pressed ->
            connection.send(Protocol.key(keysym, pressed))
        }
        root.addView(keyView, FrameLayout.LayoutParams(1, 1))

        // Side bar: keyboard, gamepad, exit.
        toolbar = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        keyboardBtn = toolButton(ToolIconView.Kind.KEYBOARD) { toggleKeyboard() }
        gamepadBtn = toolButton(ToolIconView.Kind.GAMEPAD) { toggleGamepad() }
        // Dimmed until the host says what it can do (its Caps message).
        keyboardBtn.available = false
        gamepadBtn.available = false
        speakerBtn = toolButton(ToolIconView.Kind.SPEAKER) { toggleSpeaker() }
        micBtn = toolButton(ToolIconView.Kind.MIC) { toggleMic() }
        speakerBtn.available = false
        micBtn.available = false
        speakerBtn.active = speakerOn
        toolbar.addView(keyboardBtn)
        toolbar.addView(gamepadBtn)
        toolbar.addView(speakerBtn)
        toolbar.addView(micBtn)
        toolbar.addView(toolButton(ToolIconView.Kind.EXIT) { exitApp() })
        root.addView(
            toolbar,
            FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.END or Gravity.TOP),
        )
        setContentView(root)

        surfaceView.holder.addCallback(this)
        surfaceView.setOnTouchListener { v, ev ->
            onVideoTouch(v, ev)
            true
        }
        root.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> fitSurface() }

        // The host turns its virtual screen to match whatever way up we are.
        connection = HostConnection(
            port = Protocol.DEFAULT_PORT,
            deviceName = Build.MODEL ?: "Android",
            screenSize = { currentScreenSize() },
            listener = this,
            pairing = { Pairing.load(this) },
        )
        decoder = VideoDecoder(
            onNeedKeyframe = { connection.send(Protocol.requestKeyframe()) },
            onError = { msg ->
                main.post {
                    showStatus("Decoder error:\n$msg")
                    main.postDelayed({ restartDecoderAfterError() }, 1000)
                }
            },
        )

        hideSystemBars()
        // Not when the system is merely restoring us with the old intent.
        if (savedInstanceState == null) offerPairing(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        offerPairing(intent)
    }

    /**
     * A scanned kDesk QR code arrives as a kdesk:// link. Any app or web page
     * can send one, and whoever we pair with receives what is typed here, so
     * ask first.
     */
    private fun offerPairing(intent: Intent?) {
        val link = intent?.takeIf { it.action == Intent.ACTION_VIEW }?.dataString ?: return
        val pairing = Pairing.parse(link)
        if (pairing == null) {
            Toast.makeText(this, "That isn't a kDesk pairing code", Toast.LENGTH_LONG).show()
            return
        }
        AlertDialog.Builder(this)
            .setTitle("Pair with this PC?")
            .setMessage("${pairing.host}\n\nOnly accept if you just scanned the code on your own computer.")
            .setPositiveButton("Pair") { _, _ ->
                Pairing.save(this, link)
                // Reconnect, now over Wi-Fi.
                connection.stop()
                connection.start()
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    override fun onStart() {
        super.onStart()
        showStatus("Connecting to the PC...")
        connection.start()
    }

    override fun onStop() {
        connection.stop()
        player.stop()
        micCapture.stop()
        synchronized(lock) {
            decoder.stop()
            videoW = 0
            videoH = 0
        }
        super.onStop()
    }

    /** configChanges is set, so rotating lands here instead of recreating us. */
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val (w, h) = currentScreenSize()
        connection.send(Protocol.screenSize(w, h))
        fitSurface()
    }

    private fun currentScreenSize(): Pair<Int, Int> {
        val dm = resources.displayMetrics
        return Pair(dm.widthPixels, dm.heightPixels)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) hideSystemBars()
    }

    // ---- SurfaceHolder.Callback (main thread) --------------------------------

    override fun surfaceCreated(holder: SurfaceHolder) {
        synchronized(lock) {
            surface = holder.surface
            startDecoderLocked()
        }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        synchronized(lock) {
            decoder.stop()
            surface = null
        }
    }

    // ---- HostConnection.Listener (network thread) ----------------------------

    override fun onStatus(text: String) {
        main.post { showStatus(text) }
    }

    override fun onConfig(width: Int, height: Int) {
        synchronized(lock) {
            decoder.stop()
            videoW = width
            videoH = height
            startDecoderLocked()
        }
        main.post {
            streaming = true
            statusView.visibility = View.GONE
            fitSurface()
        }
    }

    override fun onCaps(keyboard: Boolean, gamepad: Boolean) {
        main.post {
            keyboardCap = keyboard
            gamepadCap = gamepad
            keyboardBtn.available = keyboard
            gamepadBtn.available = gamepad
            if (!gamepad && gamepadOn) setGamepad(false)
        }
    }

    override fun onAudioCaps(speaker: Boolean, mic: Boolean) {
        main.post {
            speakerCap = speaker
            micCap = mic
            speakerBtn.available = speaker
            micBtn.available = mic
            applyAudio()
        }
    }

    override fun onAudio(msg: HostMessage.Audio) {
        player.submit(msg)
    }

    override fun onVideo(msg: HostMessage.Video) {
        decoder.submit(msg)
    }

    override fun onDisconnected() {
        synchronized(lock) {
            decoder.stop()
            videoW = 0
            videoH = 0
        }
        // The host's audio devices go with the connection too.
        player.stop()
        micCapture.stop()
        // The host's pad is gone with the connection; close the overlay to match.
        main.post {
            keyboardCap = false
            gamepadCap = false
            if (gamepadOn) setGamepad(false, tellHost = false)
        }
    }

    // ---- helpers -------------------------------------------------------------

    /** Caller holds [lock]. */
    private fun startDecoderLocked() {
        val s = surface
        if (s != null && s.isValid && videoW > 0 && videoH > 0) {
            decoder.start(s, videoW, videoH)
        }
    }

    private fun restartDecoderAfterError() {
        synchronized(lock) {
            if (!decoder.isRunning) startDecoderLocked()
        }
        if (decoder.isRunning) {
            streaming = true
            statusView.visibility = View.GONE
        }
    }

    private fun showStatus(text: String) {
        streaming = false
        statusView.text = text
        statusView.visibility = View.VISIBLE
    }

    private fun dp(v: Int) = (v * resources.displayMetrics.density).roundToInt()

    private fun toolButton(kind: ToolIconView.Kind, onClick: () -> Unit): ToolIconView =
        ToolIconView(this, kind).apply {
            layoutParams = LinearLayout.LayoutParams(dp(48), dp(48)).apply { setMargins(dp(4), dp(4), dp(4), dp(4)) }
            setOnClickListener { onClick() }
        }

    private fun toggleGamepad() {
        if (!gamepadCap) {
            Toast.makeText(
                this,
                "No gamepad on this PC. kDesk needs write access to /dev/uinput (see the README).",
                Toast.LENGTH_LONG,
            ).show()
            return
        }
        setGamepad(!gamepadOn)
    }

    private fun setGamepad(on: Boolean, tellHost: Boolean = true) {
        gamepadOn = on
        gamepadView.visibility = if (on) View.VISIBLE else View.GONE
        gamepadBtn.active = on
        if (tellHost) connection.send(Protocol.gamepadAttach(on))
    }

    /** Make playback, the microphone and the PC agree with the buttons. Main thread. */
    private fun applyAudio() {
        val playing = speakerCap && speakerOn
        if (playing) player.start() else player.stop()
        if (micCap && micOn) {
            if (!micCapture.start()) {
                micOn = false
                Toast.makeText(this, "Couldn't open the microphone", Toast.LENGTH_LONG).show()
            }
        } else {
            micCapture.stop()
        }
        speakerBtn.active = speakerOn
        micBtn.active = micOn
        connection.send(Protocol.audioControl(playing, micCap && micOn))
    }

    private fun toggleSpeaker() {
        if (!speakerCap) {
            Toast.makeText(
                this,
                "This PC can't send sound. It needs pactl (PulseAudio or PipeWire) and the GStreamer pulse plugin.",
                Toast.LENGTH_LONG,
            ).show()
            return
        }
        speakerOn = !speakerOn
        if (speakerOn) {
            Toast.makeText(this, "On the PC, pick \"kDesk-Phone\" as the sound output", Toast.LENGTH_LONG).show()
        }
        applyAudio()
    }

    private fun toggleMic() {
        if (!micCap) {
            Toast.makeText(
                this,
                "This PC can't take a microphone. It needs pactl (PulseAudio or PipeWire) and the GStreamer pulse plugin.",
                Toast.LENGTH_LONG,
            ).show()
            return
        }
        if (micOn) {
            micOn = false
            applyAudio()
        } else if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            micOn = true
            Toast.makeText(this, "On the PC, pick \"kDesk-Phone-Mic\" as the microphone", Toast.LENGTH_LONG).show()
            applyAudio()
        } else {
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQUEST_MIC)
        }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != REQUEST_MIC) return
        if (grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED) {
            micOn = true
            Toast.makeText(this, "On the PC, pick \"kDesk-Phone-Mic\" as the microphone", Toast.LENGTH_LONG).show()
            applyAudio()
        } else {
            Toast.makeText(this, "The microphone needs permission", Toast.LENGTH_LONG).show()
        }
    }

    private fun toggleKeyboard() {
        if (!keyboardCap) {
            Toast.makeText(
                this,
                "The desktop didn't allow keyboard access. Approve it in the screen-share dialog, then reconnect.",
                Toast.LENGTH_LONG,
            ).show()
            return
        }
        val imm = getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager
        if (keyboardShown) {
            imm.hideSoftInputFromWindow(keyView.windowToken, 0)
        } else {
            keyView.requestFocus()
            imm.showSoftInput(keyView, InputMethodManager.SHOW_FORCED)
        }
        keyboardShown = !keyboardShown
    }

    /** Disconnect and close the app. The PC drops the virtual screen when the connection ends. */
    private fun exitApp() {
        connection.stop()
        finishAndRemoveTask()
    }

    /**
     * Put the buttons in the black bars the letterbox leaves, if they're wide
     * enough, so they never cover the desktop. Otherwise float them small and
     * translucent in a corner.
     */
    private fun placeToolbar(cw: Int, ch: Int, vw: Int, vh: Int) {
        val need = dp(56)
        val sideSpare = (cw - vw) / 2
        val topSpare = (ch - vh) / 2
        val vertical: Boolean
        val gravity: Int
        val alpha: Float
        when {
            sideSpare >= need -> {
                vertical = true
                gravity = Gravity.END or Gravity.CENTER_VERTICAL
                alpha = 1f
            }
            topSpare >= need -> {
                vertical = false
                gravity = Gravity.END or Gravity.TOP
                alpha = 1f
            }
            else -> {
                vertical = true
                gravity = Gravity.END or Gravity.TOP
                alpha = 0.6f
            }
        }
        val orientation = if (vertical) LinearLayout.VERTICAL else LinearLayout.HORIZONTAL
        // keep the gamepad controls off the bar
        if (vertical) gamepadView.setInsets(0, 0, dp(64), 0) else gamepadView.setInsets(0, dp(64), 0, 0)
        val lp = toolbar.layoutParams as FrameLayout.LayoutParams
        // Only touch the layout when something changed, or this loops through
        // the layout listener forever.
        if (toolbar.orientation != orientation || lp.gravity != gravity || toolbar.alpha != alpha) {
            toolbar.orientation = orientation
            toolbar.alpha = alpha
            lp.gravity = gravity
            toolbar.layoutParams = lp
        }
    }

    /** Letterbox the surface to the stream's aspect ratio, centred. */
    private fun fitSurface() {
        val vw: Int
        val vh: Int
        synchronized(lock) {
            vw = videoW
            vh = videoH
        }
        val cw = root.width
        val ch = root.height
        if (vw <= 0 || vh <= 0 || cw <= 0 || ch <= 0) return

        val scale = min(cw.toFloat() / vw, ch.toFloat() / vh)
        val w = (vw * scale).roundToInt()
        val h = (vh * scale).roundToInt()
        placeToolbar(cw, ch, w, h)
        val lp = surfaceView.layoutParams as FrameLayout.LayoutParams
        if (lp.width != w || lp.height != h || lp.gravity != Gravity.CENTER) {
            lp.width = w
            lp.height = h
            lp.gravity = Gravity.CENTER
            surfaceView.layoutParams = lp
        }
    }

    private fun onVideoTouch(v: View, ev: MotionEvent) {
        if (!streaming) return
        val w = max(v.width, 1).toFloat()
        val h = max(v.height, 1).toFloat()

        fun norm(p: Float, size: Float) = ((p / size).coerceIn(0f, 1f) * 65535f).roundToInt()
        fun emit(action: Int, i: Int) {
            connection.send(
                Protocol.touch(action, ev.getPointerId(i), norm(ev.getX(i), w), norm(ev.getY(i), h)),
                droppable = action == Protocol.TOUCH_MOVE,
            )
        }

        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> emit(Protocol.TOUCH_DOWN, ev.actionIndex)
            MotionEvent.ACTION_MOVE -> for (i in 0 until ev.pointerCount) emit(Protocol.TOUCH_MOVE, i)
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> emit(Protocol.TOUCH_UP, ev.actionIndex)
            MotionEvent.ACTION_CANCEL -> for (i in 0 until ev.pointerCount) emit(Protocol.TOUCH_CANCEL, i)
        }
    }

    @Suppress("DEPRECATION")
    private fun hideSystemBars() {
        if (Build.VERSION.SDK_INT >= 28) {
            val lp = window.attributes
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            window.attributes = lp
        }
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let {
                it.hide(WindowInsets.Type.systemBars())
                it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            window.decorView.systemUiVisibility = (
                View.SYSTEM_UI_FLAG_FULLSCREEN or
                    View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or
                    View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
                    View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                    View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                )
        }
    }
}
