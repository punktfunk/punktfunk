package io.unom.punktfunk

import io.unom.punktfunk.console.dialEnd
import io.unom.punktfunk.console.seatWake
import io.unom.punktfunk.kit.library.MgmtReply
import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** How a console dial's refusal and a seat wake's reach the console, as `clients/shared` names the pushes. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class ConsoleUnlockTest {
    private val res get() = RuntimeEnvironment.getApplication().resources

    private val sample = JSONObject(File("../../shared/console-bridge-vectors.json").readText())
        .getJSONObject("pushes").getJSONObject("dial_end")

    private fun end(token: String, said: String) = JSONObject(dialEnd(token, said, false, res))

    @Test
    fun a_locked_profile_reopens_the_prompt_with_the_hosts_own_sentence() {
        val locked = end(PROFILE_LOCKED, "Wrong password.")
        for (key in listOf("msg", "refused", "trust_rejected")) {
            assertEquals(key, sample.get(key), locked.get(key))
        }
        // Nothing said: the prompt opens bare, never under a stand-in line.
        assertEquals("", end(PROFILE_LOCKED, "").getString("msg"))
    }

    @Test
    fun a_seat_wake_that_did_not_start_says_why() {
        val vectors = JSONObject(File("../../shared/console-bridge-vectors.json").readText())
        val refused = vectors.getJSONObject("pushes").getJSONObject("seat_wake")
        val got = JSONObject(seatWake("ab12", "a1b2c3d4e5f6", MgmtReply.Answer(403, "", null), res)!!)
        for (key in listOf("fp_hex", "id", "answer")) assertEquals(key, refused.get(key), got.get(key))
        assertNull(seatWake("ab12", "p", MgmtReply.Answer(202, "", null), res))
        val failed = JSONObject(seatWake("ab12", "p", MgmtReply.Unreachable, res)!!).getJSONObject("answer")
        assertEquals(MgmtReply.Unreachable.why.words(res), failed.getString("Failed"))
    }

    @Test
    fun other_refusals_carry_their_token() {
        assertEquals("profile-unknown", end("profile-unknown", "").getString("refused"))
        val timeout = end("timeout", "")
        assertEquals(res.getString(ConnectErrors.connectMessage("timeout", false)), timeout.getString("msg"))
        assertFalse(timeout.getBoolean("trust_rejected"))
        assertEquals("Not now.", end("denied", "Not now.").getString("msg"))
        assertTrue(end("crypto", "").getBoolean("trust_rejected"))
    }
}
