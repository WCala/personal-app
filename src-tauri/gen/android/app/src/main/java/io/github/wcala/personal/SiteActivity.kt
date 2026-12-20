package io.github.wcala.personal

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.res.ColorStateList
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.StateListDrawable
import android.net.Uri
import android.net.http.SslError
import android.os.Bundle
import android.os.IBinder
import android.os.Message
import android.os.Parcel
import android.os.RemoteException
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.webkit.ConsoleMessage
import android.webkit.CookieManager
import android.webkit.GeolocationPermissions
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.ServiceWorkerController
import android.webkit.SslErrorHandler
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.FrameLayout
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import io.github.wcala.personal.SiteRules.Verdict

/**
 * The page of a site a skill opened (src-tauri/src/site.rs, ADR 0020): the app's bar, and the
 * system's WebView with nothing of the app in it. It runs in the process `:site`, with folders
 * of its own. The main page follows `SiteRules`; what it ends with goes back as the result.
 */
class SiteActivity : ComponentActivity() {
  private lateinit var rules: SiteRules
  private lateinit var web: WebView
  private lateinit var problem: View
  private lateinit var progress: ProgressBar

  /** The window a site is opening: a WebView that only reads where it goes. */
  private var newWindow: WebView? = null

  /** The app's process, kept: Android tells of its end only while somebody holds it. */
  private lateinit var app: IBinder

  /** The app is gone: nobody waits for this page. */
  private val appGone = IBinder.DeathRecipient { runOnUiThread { end("failed") } }

  /** The user has touched or typed in the page: only from then on a pick counts. */
  @Volatile private var touched = false
  private var ended = false
  private var upgrades = 0

  /** Where the main page is going: what «Riprova» opens. */
  private var target = ""

  private val closing = object : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = end("failed")
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Android opened it again after its process died: the page and its touches are gone.
    if (savedInstanceState != null) return finish()
    if (!separated) {
      WebView.setDataDirectorySuffix(SitePlugin.FOLDER)
      separated = true
    }
    val domain = intent.getStringExtra(DOMAIN)!!
    rules = SiteRules(domain, intent.getBooleanExtra(EXACT, true), intent.getStringArrayExtra(PICKS)!!.toList())
    ContextCompat.registerReceiver(this, closing, IntentFilter(CLOSE), ContextCompat.RECEIVER_NOT_EXPORTED)
    try {
      app = intent.getBundleExtra(APP)!!.getBinder(APP)!!
      app.linkToDeath(appGone, 0)
      // The skill was closed while this process was starting.
      if (!wanted()) return finish()
    } catch (e: RemoteException) {
      return finish()
    }
    build(domain, intent.getStringExtra(SKILL_NAME)!!, Color.parseColor(intent.getStringExtra(ACCENT)))
    onBackPressedDispatcher.addCallback(
      this,
      object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
          if (web.canGoBack()) web.goBack() else end("back")
        }
      },
    )
    SiteDev.prepare(this) { load(intent.getStringExtra(URL)!!) }
  }

  private fun wanted(): Boolean {
    val data = Parcel.obtain()
    val reply = Parcel.obtain()
    try {
      return app.transact(SitePlugin.WANTED, data, reply, 0) && reply.readInt() == 1
    } finally {
      data.recycle()
      reply.recycle()
    }
  }

  // Behind another app the page stops: no sound, no work. And its cookies are written now, before
  // the skill knows how it ended: this process may go at any moment, the WebView writes when it likes.
  override fun onPause() {
    super.onPause()
    if (!::web.isInitialized) return
    web.onPause()
    CookieManager.getInstance().flush()
  }

  override fun onResume() {
    super.onResume()
    if (::web.isInitialized) web.onResume()
  }

  override fun onDestroy() {
    super.onDestroy()
    runCatching { unregisterReceiver(closing) }
    // The app's binder outlives this page, and would keep it.
    runCatching { app.unlinkToDeath(appGone, 0) }
    newWindow?.destroy()
    if (::web.isInitialized) web.destroy()
  }

  /** The view is over: the first end is the one that counts. */
  private fun end(how: String, url: String? = null) {
    if (ended) return
    ended = true
    setResult(RESULT_OK, Intent().putExtra(END, how).putExtra(URL, url))
    finish()
  }

  private fun load(address: String) {
    target = address
    web.loadUrl(address)
  }

  /** An address of the main page, before it loads, as it starts or as it changes: whether it may stay. */
  private fun admit(address: String): Boolean {
    if (ended) return false
    val decision = rules.decide(address, touched)
    when (decision.verdict) {
      Verdict.STAY -> return true
      Verdict.LEFT -> end("left")
      Verdict.PICK -> end("picked", decision.address)
      Verdict.UPGRADE -> upgrade(decision.address)
      Verdict.IGNORE -> {}
    }
    return false
  }

  private fun upgrade(address: String) {
    upgrades++
    if (upgrades > MAX_UPGRADES) return showProblem(address)
    web.post { if (!ended) load(address) }
  }

  private fun showProblem(address: String) {
    target = address
    web.visibility = View.INVISIBLE
    problem.visibility = View.VISIBLE
  }

  private inner class Page : WebViewClient() {
    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
      val address = request.url.toString()
      if (!request.isForMainFrame) {
        // Frames need these (captchas, cookie notices); other apps' schemes go nowhere.
        return rules.decide(address, touched).verdict == Verdict.IGNORE && request.url.scheme !in FRAME_SCHEMES
      }
      // A screen reader clicks a link without touching the view. Where the site sends the page
      // by itself is never a touch.
      if (request.hasGesture() && !request.isRedirect) touched = true
      if (!admit(address)) return true
      target = address
      return false
    }

    // Also what the page asks for without navigating yet (prefetching), and the forms that
    // `shouldOverrideUrlLoading` does not see: those end the view when their page starts.
    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
      if (!request.isForMainFrame) return null
      return when (rules.decide(request.url.toString(), touched).verdict) {
        Verdict.STAY, Verdict.IGNORE -> null
        Verdict.PICK, Verdict.LEFT, Verdict.UPGRADE -> nothing()
      }
    }

    override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
      if (rules.decide(url, touched).verdict == Verdict.IGNORE) return
      if (admit(url)) {
        target = url
        problem.visibility = View.GONE
        web.visibility = View.VISIBLE
      } else {
        web.visibility = View.INVISIBLE
        web.stopLoading()
      }
    }

    // `history.pushState` and the like change the address without a request.
    override fun doUpdateVisitedHistory(view: WebView, url: String, isReload: Boolean) {
      if (admit(url)) upgrades = 0
    }

    override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
      if (request.isForMainFrame && !ended) showProblem(request.url.toString())
    }

    @SuppressLint("WebViewClientOnReceivedSslError") // Only the fake site of the tests, in a debug build.
    override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
      if (SiteDev.trusts(error)) return handler.proceed()
      handler.cancel()
      if (error.url == target) showProblem(target)
    }

    override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
      end("failed")
      return true
    }
  }

  private inner class Chrome : WebChromeClient() {
    override fun onProgressChanged(view: WebView, value: Int) {
      progress.setProgress(if (value < 100) value else 0, value < 100 && ValueAnimator.areAnimatorsEnabled())
    }

    // In this view when the user asked for it and it is of the same site, otherwise not at all.
    override fun onCreateWindow(view: WebView, isDialog: Boolean, isUserGesture: Boolean, result: Message): Boolean {
      if (!isUserGesture) return false
      touched = true
      newWindow?.destroy()
      val reader = WebView(this@SiteActivity)
      newWindow = reader
      deny(reader)
      reader.webViewClient = object : WebViewClient() {
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
          val address = request.url.toString()
          web.post {
            if (newWindow === reader) newWindow = null
            reader.destroy()
            if (!ended && rules.decide(address, touched).verdict != Verdict.LEFT && admit(address)) load(address)
          }
          return true
        }

        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest) = nothing()
      }
      (result.obj as WebView.WebViewTransport).webView = reader
      result.sendToTarget()
      return true
    }

    override fun onShowFileChooser(view: WebView, callback: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
      callback.onReceiveValue(null)
      return true
    }

    override fun onPermissionRequest(request: PermissionRequest) = request.deny()

    override fun onGeolocationPermissionsShowPrompt(origin: String, callback: GeolocationPermissions.Callback) =
      callback.invoke(origin, false, false)

    override fun onShowCustomView(view: View, callback: CustomViewCallback) = callback.onCustomViewHidden()

    override fun onJsAlert(view: WebView, url: String, message: String, result: JsResult) = refuse(result)

    override fun onJsConfirm(view: WebView, url: String, message: String, result: JsResult) = refuse(result)

    override fun onJsPrompt(view: WebView, url: String, message: String, default: String?, result: JsPromptResult) = refuse(result)

    // «Leave this page?» gets a yes: a site does not keep the user in.
    override fun onJsBeforeUnload(view: WebView, url: String, message: String, result: JsResult): Boolean {
      result.confirm()
      return true
    }

    // Nothing of the site in the device's log.
    override fun onConsoleMessage(message: ConsoleMessage) = true

    private fun refuse(result: JsResult): Boolean {
      result.cancel()
      return true
    }
  }

  /** What no WebView of a site has. Downloads start only where a listener starts them. */
  private fun deny(view: WebView) {
    view.settings.apply {
      allowFileAccess = false
      allowContentAccess = false
      setGeolocationEnabled(false)
    }
    view.setDownloadListener { _, _, _, _, _ -> }
  }

  @SuppressLint("SetJavaScriptEnabled", "ClickableViewAccessibility")
  private fun build(domain: String, skillName: String, accent: Int) {
    // Read by a screen reader when the page opens.
    title = "$domain, aperto da $skillName"
    web = WebView(this)
    deny(web)
    ServiceWorkerController.getInstance().serviceWorkerWebSettings.apply {
      allowFileAccess = false
      allowContentAccess = false
    }
    web.settings.apply {
      javaScriptEnabled = true
      domStorageEnabled = true
      setSupportMultipleWindows(true)
      useWideViewPort = true
      loadWithOverviewMode = true
      builtInZoomControls = true
      displayZoomControls = false
    }
    web.webViewClient = Page()
    web.webChromeClient = Chrome()
    web.setOnTouchListener { _, event ->
      if (event.action == MotionEvent.ACTION_DOWN) touched = true
      false
    }
    web.setOnKeyListener { _, _, _ ->
      touched = true
      false
    }

    progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
      progressTintList = ColorStateList.valueOf(accent)
      progressBackgroundTintList = ColorStateList.valueOf(LINE)
      // The system's drawable is taller than the line and centred in it.
      progressDrawable = progressDrawable.mutate()
      scaleY = 2f
      importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    }
    problem = problem(accent)
    val page = FrameLayout(this).apply {
      addView(web, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
      addView(problem, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
    }
    val root = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      setBackgroundColor(Color.WHITE)
      addView(bar(domain, skillName, accent), LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
      addView(progress, LinearLayout.LayoutParams(MATCH_PARENT, dp(3)))
      addView(page, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
    }
    ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
      val kinds = WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime()
      val safe = insets.getInsets(kinds)
      view.setPadding(safe.left, safe.top, safe.right, safe.bottom)
      WindowInsetsCompat.CONSUMED
    }
    setContentView(root)
    // The bar is white whatever the theme of the device.
    WindowCompat.getInsetsController(window, root).apply {
      isAppearanceLightStatusBars = true
      isAppearanceLightNavigationBars = true
    }
  }

  /** The app's bar: which site this is and who opened it, always in sight, out of the page. */
  private fun bar(domain: String, skillName: String, accent: Int): View {
    val names = LinearLayout(this).apply {
      orientation = LinearLayout.VERTICAL
      setPadding(dp(16), dp(6), dp(8), dp(6))
      addView(
        text(domain, 16f, INK).apply {
          typeface = Typeface.DEFAULT_BOLD
          isSingleLine = true
          // Cut at the start: the end of the name says whose the site is.
          ellipsize = TextUtils.TruncateAt.START
        },
      )
      addView(
        text("aperto da $skillName", 13f, SOFT_INK).apply {
          isSingleLine = true
          ellipsize = TextUtils.TruncateAt.END
        },
      )
    }
    val close = ImageButton(this).apply {
      setImageResource(R.drawable.site_close)
      contentDescription = "Chiudi il sito"
      background = focusRing(accent, null)
      setOnClickListener { end("button") }
    }
    return LinearLayout(this).apply {
      gravity = Gravity.CENTER_VERTICAL
      minimumHeight = dp(56)
      addView(names, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
      addView(close, LinearLayout.LayoutParams(dp(48), dp(48)).apply { marginEnd = dp(4) })
    }
  }

  private fun problem(accent: Int): View = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    gravity = Gravity.CENTER
    setBackgroundColor(Color.WHITE)
    setPadding(dp(24), dp(24), dp(24), dp(24))
    visibility = View.GONE
    accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
    addView(text("Il sito non si apre. Controlla la connessione, poi riprova.", 16f, INK).apply { gravity = Gravity.CENTER })
    addView(
      Button(this@SiteActivity).apply {
        text = "Riprova"
        isAllCaps = false
        setTextColor(INK)
        stateListAnimator = null
        setPadding(dp(20), 0, dp(20), 0)
        background = focusRing(accent, INK)
        setOnClickListener {
          upgrades = 0
          load(target)
        }
      },
      LinearLayout.LayoutParams(WRAP_CONTENT, dp(48)).apply { topMargin = dp(16) },
    )
  }

  private fun text(content: String, size: Float, color: Int) = TextView(this).apply {
    text = content
    setTextSize(TypedValue.COMPLEX_UNIT_SP, size)
    setTextColor(color)
  }

  /** 3 px of the user's colour with the keyboard's focus, `border` otherwise. */
  private fun focusRing(accent: Int, border: Int?): Drawable {
    fun shape(width: Int, color: Int) = GradientDrawable().apply {
      cornerRadius = dp(12).toFloat()
      setColor(Color.WHITE)
      setStroke(width, color)
    }
    return StateListDrawable().apply {
      addState(intArrayOf(android.R.attr.state_focused), shape(dp(3), accent))
      addState(intArrayOf(android.R.attr.state_pressed), shape(dp(1), LINE).apply { setColor(PRESSED) })
      addState(intArrayOf(), shape(if (border == null) 0 else dp(1), border ?: Color.WHITE))
    }
  }

  private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()

  companion object {
    const val URL = "url"
    const val DOMAIN = "domain"
    const val EXACT = "exact"
    const val PICKS = "picks"
    const val SKILL_NAME = "skillName"
    const val ACCENT = "accent"
    const val APP = "app"
    const val END = "end"
    const val CLOSE = "io.github.wcala.personal.CLOSE_SITE"

    /** How many times in a row `http:` may be taken back to `https:` before the site does not load. */
    private const val MAX_UPGRADES = 5
    private val FRAME_SCHEMES = setOf("about", "blob", "data")

    // The colours of src/styles/app.css.
    private val INK = Color.parseColor("#14232b")
    private val SOFT_INK = Color.parseColor("#4d5f69")
    private val LINE = Color.parseColor("#e2e8eb")
    private val PRESSED = Color.parseColor("#eef2f4")

    /** The folder of the process is chosen once, before its first WebView. */
    private var separated = false

    /** An empty answer: the request does not leave. */
    private fun nothing() = WebResourceResponse("text/plain", "utf-8", 403, "Blocked", emptyMap(), ByteArray(0).inputStream())
  }
}
