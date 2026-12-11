package io.unom.punktfunk.kit

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * `clients/shared/session-end-vectors.json` against [SessionEndClass]: each class's JNI byte is
 * its ordinal here. The core owns the classing and the redial budget and replays every case; the
 * JNI only carries the byte, so the numbering is the contract this side can break.
 */
class SessionEndVectorTest {
    private val classes by lazy {
        // Gradle runs unit tests with the module dir as cwd (clients/android/kit).
        val file = File("../../shared/session-end-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        JSONObject(file.readText()).getJSONObject("classes")
    }

    @Test
    fun eachClassIsItsJniByte() {
        assertEquals(SessionEndClass.entries.size, classes.length())
        for (name in classes.keys()) {
            val byte = classes.getInt(name)
            assertEquals(name, name.uppercase().replace('-', '_'), SessionEndClass.fromNative(byte).name)
        }
    }

    @Test
    fun aByteFromANewerCoreIsUnknown() {
        assertEquals(SessionEndClass.UNKNOWN, SessionEndClass.fromNative(SessionEndClass.entries.size))
    }
}
