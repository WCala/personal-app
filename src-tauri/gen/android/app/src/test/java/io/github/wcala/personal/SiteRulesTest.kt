package io.github.wcala.personal

import io.github.wcala.personal.SiteRules.Decision
import io.github.wcala.personal.SiteRules.Verdict
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SiteRulesTest {
  // Every line of the table shared with `site::decide`.
  @Test
  fun sharedCases() {
    val lines = File("../../../../crates/core/src/site_cases.txt").readLines().filter { !it.startsWith("#") }
    for (line in lines) {
      val (domain, exact, picks, address, verdict) = line.split("|")
      val result = line.substringAfterLast("|")
      val expected = Decision(Verdict.valueOf(verdict.uppercase()), result)
      assertEquals(line, expected, SiteRules(domain, exact == "yes", picks.split(",")).decide(address))
    }
    assertTrue(lines.size > 40)
  }
}
