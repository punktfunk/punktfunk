package io.unom.punktfunk.kit.library

import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** [AgeRating] against `clients/shared/age-rating-vectors.json`, which core and Swift run too. */
class AgeRatingTest {
    private val vectors: JSONObject by lazy {
        // Gradle runs unit tests with the module dir as cwd (clients/android/kit).
        val file = File("../../shared/age-rating-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        JSONObject(file.readText())
    }

    private fun rows(key: String) = vectors.getJSONArray(key).let { a -> List(a.length()) { a.getJSONObject(it) } }

    @Test
    fun theTableMatches() {
        assertEquals(
            rows("ratings").map { it.getString("name") to it.getInt("age") },
            AgeRating.entries.map { it.label to it.age },
        )
    }

    @Test
    fun everySharedCaseAgrees() {
        for (case in rows("admits")) {
            val want = if (case.isNull("admits")) null else case.getBoolean("admits")
            val got = AgeRating.parse(case.getString("limit"))!!.admits(AgeRating.from(case.getJSONArray("ratings")))
            assertEquals("$case", want, got)
        }
        for (case in rows("limits")) {
            val want = case.getJSONArray("limits").let { a -> List(a.length()) { a.getString(it) } }
            val got = AgeRating.limits(AgeRating.from(case.getJSONArray("present"))).map { it.label }
            assertEquals("$case", want, got)
        }
    }

    @Test
    fun aListKeepsOnlyTheNamesThisBuildKnows() {
        val names = JSONArray("""["ESRB T", "CERO B", null, 7, "pegi 12", "PEGI 12"]""")
        assertEquals(listOf(AgeRating.PEGI_12, AgeRating.ESRB_T), AgeRating.from(names))
        assertEquals(emptyList<AgeRating>(), AgeRating.from(null))
        assertNull(AgeRating.parse("CERO B"))
    }
}
