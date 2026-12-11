package io.unom.punktfunk

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import io.unom.punktfunk.kit.security.KnownHost
import io.unom.punktfunk.kit.security.KnownHostStore
import io.unom.punktfunk.models.PendingTrust
import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * `clients/shared/trust-route-vectors.json` through [trustKind], with each row's inputs as
 * [ConnectController.connect] builds them. A typed address and a saved card dial with no advert, so
 * no pair policy reaches them.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class TrustRouteVectorTest {
    private val context: Context get() = ApplicationProvider.getApplicationContext()

    @Test
    fun everyRouteAgrees() {
        val file = File("../../shared/trust-route-vectors.json")
        assertTrue("the shared vector file must be reachable at ${file.absolutePath}", file.isFile)
        val vectors = JSONObject(file.readText())
        val store = KnownHostStore(context)
        val saved = vectors.getJSONArray("saved")
        for (i in 0 until saved.length()) {
            val h = saved.getJSONObject(i)
            val fp = h.getString("fp")
            store.save(KnownHost(h.getString("addr"), PORT, h.getString("name"), fp, paired = fp.isNotEmpty()))
        }
        val cases = vectors.getJSONArray("cases")
        for (i in 0 until cases.length()) {
            val case = cases.getJSONObject(i)
            val addr = case.getString("addr")
            val asked = if (case.isNull("advert")) null else case.getString("advert")
            val (known, adv, optional) = when (asked) {
                null -> Triple(store.resolve(null, addr, PORT), null, false)
                "" -> Triple(KnownHost(addr, PORT, "Card", "", paired = false), null, false)
                else -> Triple(store.resolve(asked, addr, PORT), asked, case.getBoolean("pair_optional"))
            }
            val route = when (trustKind(store, known, adv, addr, PORT, optional)) {
                null -> "pinned"
                PendingTrust.Kind.FP_CHANGED -> "changed"
                PendingTrust.Kind.TRUST_NEW -> "offer_tofu"
                PendingTrust.Kind.REQUEST_ACCESS, PendingTrust.Kind.PAIR -> "needs_pairing"
            }
            val name = case.getString("name")
            assertEquals(name, case.getString("route"), route)
            if (route == "pinned") assertEquals(name, case.getString("fp"), known?.fpHex)
        }
    }

    private companion object {
        const val PORT = 9777
    }
}
