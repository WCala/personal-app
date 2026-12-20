package io.github.wcala.personal

import android.os.Bundle
import android.os.SystemClock
import android.view.KeyEvent
import android.view.MotionEvent
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  private var webView: WebView? = null

  // Il tasto «Indietro». Lo decide la pagina dell'app (src/lib/back.ts): chiude ciò che è
  // aperto più in alto (una finestra, la skill, il catalogo, una pagina) e risponde se c'era
  // qualcosa da chiudere; se no, l'app si chiude. La domanda va alla sola pagina principale
  // (evaluateJavascript), mai al riquadro di una skill, e la cronologia del webview non
  // c'entra: una skill non può né provocare «Indietro» né consumarlo con le sue navigazioni.
  private val back = object : OnBackPressedCallback(true) {
    override fun handleOnBackPressed() {
      val page = webView
      if (page == null) {
        finish()
        return
      }
      page.evaluateJavascript("typeof window.__personalBack === 'function' && window.__personalBack() === true") { handled ->
        if (handled != "true") finish()
      }
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
  }

  override fun onWebViewCreate(webView: WebView) {
    this.webView = webView
  }

  // L'ultimo callback aggiunto è il primo a ricevere il tasto. Tauri ne aggiunge uno suo, che
  // ripercorre la cronologia del webview (dove una skill può aggiungere voci), quando crea i
  // suoi plugin: dopo il webview, quindi dopo onResume. Questo va rimesso sopra quando la
  // finestra riceve il fuoco, a pagina già disegnata.
  private fun onTop() {
    back.remove()
    onBackPressedDispatcher.addCallback(this, back)
  }

  override fun onResume() {
    super.onResume()
    onTop()
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    super.onWindowFocusChanged(hasFocus)
    if (hasFocus) onTop()
  }

  // When and where the user last pressed the window, for the touch that opening a site needs
  // (src/lib/gesture.ts): here no page and no script can make one up.
  override fun dispatchTouchEvent(event: MotionEvent): Boolean {
    if (event.actionMasked == MotionEvent.ACTION_DOWN) {
      val corner = IntArray(2)
      webView?.getLocationInWindow(corner)
      val density = resources.displayMetrics.density
      lastPress = Press(SystemClock.uptimeMillis(), (event.x - corner[0]) / density, (event.y - corner[1]) / density)
    }
    return super.dispatchTouchEvent(event)
  }

  override fun dispatchKeyEvent(event: KeyEvent): Boolean {
    if (event.action == KeyEvent.ACTION_DOWN && event.keyCode in PRESS_KEYS) lastPress = Press(SystemClock.uptimeMillis(), null, null)
    return super.dispatchKeyEvent(event)
  }

  /** `x` and `y` in the page's pixels; a key has none. */
  class Press(val at: Long, val x: Float?, val y: Float?)

  companion object {
    private val PRESS_KEYS =
      setOf(KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER, KeyEvent.KEYCODE_SPACE, KeyEvent.KEYCODE_DPAD_CENTER)

    @Volatile
    var lastPress: Press? = null
      private set
  }
}
