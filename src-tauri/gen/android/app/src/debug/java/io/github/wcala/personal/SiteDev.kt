package io.github.wcala.personal

import android.app.Activity
import android.net.http.SslError
import android.webkit.WebView
import androidx.core.net.toUri
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import java.io.File

/**
 * The fake site of the tests, only in a development build: the file `e2e-sito` in the app's data
 * folder, `<proxy> <host,host…> …` as `PERSONAL_E2E_SITO` on Linux (src-tauri/src/dev.rs). The
 * view then goes only through that proxy, on this device, and accepts the certificate of
 * those hosts.
 */
object SiteDev {
  private var hosts = emptyList<String>()

  fun prepare(activity: Activity, ready: () -> Unit) {
    WebView.setWebContentsDebuggingEnabled(true)
    val (proxy, names) = runCatching { File(activity.dataDir, "e2e-sito").readText().trim().split(" ") }.getOrNull() ?: return ready()
    if (proxy.toUri().host != "127.0.0.1") return ready()
    hosts = names.split(",")
    val config = ProxyConfig.Builder().addProxyRule(proxy).build()
    ProxyController.getInstance().setProxyOverride(config, activity.mainExecutor) { ready() }
  }

  fun trusts(error: SslError) = error.url.toUri().host in hosts
}
