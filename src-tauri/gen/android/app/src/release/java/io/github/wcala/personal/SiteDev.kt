package io.github.wcala.personal

import android.app.Activity
import android.net.http.SslError

/** What a development build adds for the tests (src/debug): here, nothing. */
object SiteDev {
  fun prepare(activity: Activity, ready: () -> Unit) = ready()

  fun trusts(error: SslError) = false
}
