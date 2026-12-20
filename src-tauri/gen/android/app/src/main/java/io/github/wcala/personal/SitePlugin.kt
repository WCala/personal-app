package io.github.wcala.personal

import android.app.Activity
import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.os.Binder
import android.os.Build
import android.os.Bundle
import android.os.Process
import android.os.SystemClock
import androidx.activity.result.ActivityResult
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import kotlin.concurrent.thread

@InvokeArg
class SiteOpenArgs {
  lateinit var url: String
  lateinit var domain: String
  var exact: Boolean = true
  lateinit var picks: Array<String>
  lateinit var skillName: String
  lateinit var accent: String
}

/** Called only by src-tauri/src/site_android.rs: no page has a permission for it. */
@TauriPlugin
class SitePlugin(private val activity: Activity) : Plugin(activity) {
  // Dies with this process: the view, in its own, closes when it does.
  private val alive = Binder()

  @Command
  fun available(invoke: Invoke) {
    invoke.resolve(JSObject().put("available", Build.VERSION.SDK_INT >= Build.VERSION_CODES.P))
  }

  @Command
  fun open(invoke: Invoke) {
    val args = invoke.parseArgs(SiteOpenArgs::class.java)
    val intent = Intent(activity, SiteActivity::class.java)
      .putExtra(SiteActivity.URL, args.url)
      .putExtra(SiteActivity.DOMAIN, args.domain)
      .putExtra(SiteActivity.EXACT, args.exact)
      .putExtra(SiteActivity.PICKS, args.picks)
      .putExtra(SiteActivity.SKILL_NAME, args.skillName)
      .putExtra(SiteActivity.ACCENT, args.accent)
      .putExtra(SiteActivity.APP, Bundle().apply { putBinder(SiteActivity.APP, alive) })
    startActivityForResult(invoke, intent, "ended")
  }

  // Without data Android closed the view by itself: its process is gone, or the user came back
  // from the app's icon.
  @ActivityCallback
  fun ended(invoke: Invoke, result: ActivityResult) {
    invoke.resolve(
      JSObject()
        .put("end", result.data?.getStringExtra(SiteActivity.END) ?: "failed")
        .put("url", result.data?.getStringExtra(SiteActivity.URL)),
    )
  }

  @Command
  fun close(invoke: Invoke) {
    activity.sendBroadcast(Intent(SiteActivity.CLOSE).setPackage(activity.packageName))
    invoke.resolve(JSObject())
  }

  /** With no view open (site.rs). The process of the last one would write the data back. */
  @Command
  fun clear(invoke: Invoke) {
    thread {
      val stopped = stopSiteProcess()
      val folders = listOf(File(activity.dataDir, "app_webview_$FOLDER"), File(activity.cacheDir, "webview_$FOLDER"))
      val cleared = stopped && folders.all { !it.exists() || it.deleteRecursively() }
      if (cleared) invoke.resolve(JSObject()) else invoke.reject("data not cleared")
    }
  }

  private fun stopSiteProcess(): Boolean {
    val manager = activity.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
    repeat(40) {
      val running = manager.runningAppProcesses.orEmpty().filter { it.processName == "${activity.packageName}:site" }
      if (running.isEmpty()) return true
      running.forEach { Process.killProcess(it.pid) }
      SystemClock.sleep(50)
    }
    return false
  }

  companion object {
    /** The suffix of the WebView's folders in the process of the sites. */
    const val FOLDER = "sites"
  }
}
