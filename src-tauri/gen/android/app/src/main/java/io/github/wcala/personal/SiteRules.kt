package io.github.wcala.personal

import java.net.MalformedURLException
import java.net.URL
import java.util.Locale

/**
 * The rule of a site view, the same as `site::decide` in crates/core/src/site.rs: the table
 * site_cases.txt there tests both. It is here too because the WebView asks before a request
 * leaves and wants the answer at once. What it picks is checked again in Rust.
 */
class SiteRules(private val domain: String, private val exact: Boolean, private val picks: List<String>) {
  enum class Verdict { STAY, PICK, LEFT, UPGRADE, IGNORE }

  /** `address`: the one to give back for PICK, the one to open instead for UPGRADE. */
  data class Decision(val verdict: Verdict, val address: String = "")

  /** `touched`: the user has touched the view. Before, where the site goes by itself just shows. */
  fun decide(address: String, touched: Boolean): Decision {
    val url = try {
      URL(address)
    } catch (e: MalformedURLException) {
      return Decision(Verdict.IGNORE)
    }
    val plain = url.protocol == "http"
    if (!plain && url.protocol != "https") return Decision(Verdict.IGNORE)
    val host = url.host.lowercase(Locale.ROOT)
    if (host != domain && (exact || !host.endsWith(".$domain"))) return Decision(Verdict.LEFT)
    val path = url.path.ifEmpty { "/" }
    if (touched && (url.port == -1 || url.port == url.defaultPort) && picks.any { matches(it, "https://$host", path) }) {
      return Decision(Verdict.PICK, "https://$host$path")
    }
    if (plain) return Decision(Verdict.UPGRADE, "https" + address.substring(address.indexOf(':')))
    return Decision(Verdict.STAY)
  }

  /** The whole path, segment by segment; one `/` at the end, on either side, does not count. */
  private fun matches(pick: String, origin: String, path: String): Boolean {
    if (!pick.startsWith("$origin/")) return false
    val pattern = pick.substring(origin.length).removeSuffix("/").split("/")
    val segments = path.removeSuffix("/").split("/")
    return pattern.size == segments.size && pattern.zip(segments).all { (p, s) -> segmentMatches(p, s) }
  }

  /** `*` is one or more characters; each piece between two stars is taken at its first place. */
  private fun segmentMatches(pattern: String, segment: String): Boolean {
    val pieces = pattern.split("*")
    if (pieces.size == 1) return pattern == segment
    if (!segment.startsWith(pieces.first())) return false
    var at = pieces.first().length
    for (piece in pieces.subList(1, pieces.size - 1)) {
      val found = segment.indexOf(piece, at + 1)
      if (found < 0) return false
      at = found + piece.length
    }
    return segment.length - at > pieces.last().length && segment.endsWith(pieces.last())
  }
}
