package io.github.wcala.personal

import android.os.Bundle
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
}
