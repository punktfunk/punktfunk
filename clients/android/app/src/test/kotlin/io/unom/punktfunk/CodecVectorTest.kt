package io.unom.punktfunk

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * `clients/shared/codec-vectors.json` against the codec setting: each codec's name gives its
 * wire byte, its largest picture side, and in the picker the core's label. Core's
 * `quic::caps::tests::codec_vectors` reads the same file.
 */
class CodecVectorTest {
    @Test
    fun everyCodecHasItsRow() {
        // Gradle runs unit tests with the module dir as cwd (clients/android/app).
        val file = File("../../shared/codec-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        val rows = JSONObject(file.readText()).getJSONArray("codecs")
        val picker = CODEC_OPTIONS.toMap()
        for (i in 0 until rows.length()) {
            val row = rows.getJSONObject(i)
            val name = row.getString("name")
            assertEquals(name, row.getInt("bit"), Settings(codec = name).preferredCodec())
            assertEquals(name, row.getInt("max_dimension"), RenderScale.maxDimension(name))
            // A row the picker shows as a message is a translated sentence, not the label.
            val label = picker[name]
            if (label is OptionLabel.Name) assertEquals(name, row.getString("label"), label.text)
        }
    }
}
