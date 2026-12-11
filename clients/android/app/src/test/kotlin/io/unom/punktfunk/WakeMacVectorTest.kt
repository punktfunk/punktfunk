package io.unom.punktfunk

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** `wake_mac` in `clients/shared/advert-vectors.json` through [KnownHostStore.learnMac]. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class WakeMacVectorTest {
    private val context: Context get() = ApplicationProvider.getApplicationContext()

    private fun JSONArray.strings() = List(length()) { getString(it) }

    @Test
    fun everyWakeMacRowAgrees() {
        val file = JSONObject(File("../../shared/advert-vectors.json").readText())
        val rows = file.getJSONArray("wake_mac")
        val store = KnownHostStore(context)
        for (i in 0 until rows.length()) {
            val row = rows.getJSONObject(i)
            val saved = row.getJSONArray("saved").strings()
            val host = KnownHost("10.0.0.2", 9777, "Desk", "ab".repeat(32), paired = true, mac = saved)
            store.save(host)
            val expect = row.getJSONArray("expect").strings()
            val learned = store.learnMac(host, row.getJSONArray("advert").strings())
            assertEquals(row.getString("name"), expect != saved, learned)
            assertEquals(row.getString("name"), expect, store.byId(host.id)?.mac)
        }
    }
}
