package io.unom.punktfunk

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.discovery.parseHostRecord
import io.unom.punktfunk.models.PendingTrust
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class TrustPromptTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    /** A forged advert repeats a real host's `fp` beside its own `pq`, and the connection is held to `pq`. */
    @Test
    fun the_prompt_shows_the_fingerprint_the_connection_is_held_to() {
        val known = "ab".repeat(32)
        val foreign = "cd".repeat(32)
        val advert = listOf("k", "Desk", "10.0.0.5", "9777", known, "optional", "", "", "", foreign)
        val dh = parseHostRecord(advert.joinToString("\u001f"))!!
        val pt = PendingTrust(
            dh.host, dh.port, dh.name, dh.fingerprint, PendingTrust.Kind.TRUST_NEW, advertisedPq = dh.pq,
        )
        compose.setContent { TrustNewHostPrompt(pt, onTrust = {}, onPairInstead = {}, onDismiss = {}) }
        fun shown(fp: String) =
            compose.onNodeWithText(compose.activity.getString(R.string.android_trust_fingerprint, fp.take(16)))
        shown(foreign).assertExists()
        shown(known).assertDoesNotExist()
    }
}
