package io.unom.punktfunk.kit

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * `clients/shared/pad-usb-id-vectors.json` against [Gamepad.prefFor]: for every id, the `kotlin`
 * column is the kind Android declares for that pad.
 */
class PadUsbIdVectorTest {
    @Test
    fun everyIdDeclaresItsPinnedKind() {
        // Gradle runs unit tests with the module dir as cwd (clients/android/kit).
        val file = File("../../shared/pad-usb-id-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        val ids = JSONObject(file.readText()).getJSONArray("ids")
        for (i in 0 until ids.length()) {
            val row = ids.getJSONObject(i)
            val kind = Gamepad.PREFS.first { it.name == row.getString("kotlin") }
            val got = Gamepad.prefFor(row.getString("vid").toInt(16), row.getString("pid").toInt(16))
            assertEquals(row.toString(), kind.wire, got)
        }
    }
}
