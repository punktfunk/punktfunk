package io.unom.punktfunk.kit

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * `clients/shared/pad-name-vectors.json` against [Gamepad.prefForName]: every name gives the kind
 * punktfunk-core's `pad_kind_for_name` gives, or null.
 */
class PadNameVectorTest {
    @Test
    fun everyNameGivesItsPinnedKind() {
        // Gradle runs unit tests with the module dir as cwd (clients/android/kit).
        val file = File("../../shared/pad-name-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        val names = JSONObject(file.readText()).getJSONArray("names")
        for (i in 0 until names.length()) {
            val row = names.getJSONObject(i)
            val want = if (row.isNull("kind")) null else Gamepad.PREFS.first { it.name == row.getString("kind") }.wire
            assertEquals(row.toString(), want, Gamepad.prefForName(row.getString("name")))
        }
    }
}
