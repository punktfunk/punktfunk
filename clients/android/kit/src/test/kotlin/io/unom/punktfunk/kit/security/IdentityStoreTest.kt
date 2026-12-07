package io.unom.punktfunk.kit.security

import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Test

class IdentityStoreTest {
    private val identity = ClientIdentity("cert", "key")

    /** The vector `punktfunk_core::fp::device_code` is tested against. */
    @Test
    fun deviceCodeSpellsTheCoresVector() {
        val fingerprint = ByteArray(32)
        intArrayOf(0x4f, 0x2a, 0x91, 0xc3, 0x07, 0xbe, 0xd5, 0x12)
            .forEachIndexed { i, b -> fingerprint[i] = b.toByte() }

        assertEquals("4F2A 91C3 07BE D512", deviceCodeOf(fingerprint))
        assertEquals(null, identity.deviceCode())
    }

    /** `nativeGenerateIdentityMldsa87` answers a joined pair, or an empty string when it could not make one. */
    @Test
    fun aGeneratedPairSplitsAndAnEmptyAnswerIsNoPair() {
        val pair = splitGenerated("cert\n-----PUNKTFUNK-KEY-----\nkey")!!
        assertEquals("cert", pair.certPem)
        assertEquals("key", pair.privateKeyPem)
        assertEquals("", pair.pqCertPem)
        assertEquals(null, splitGenerated(""))
        // An identity made before the rollover has no ML-DSA-87 pair, and every connect says so.
        assertEquals("", identity.pqCertPem)
        assertEquals("", identity.pqKeyPem)
    }

    @Test
    fun firstMintFailureRetriesInsideTheSameCall() {
        var mints = 0

        val result = obtainAbsentIdentity(load = { IdentityLoad.Absent }, mint = {
            mints++
            if (mints == 1) throw IllegalStateException("transient KeyMint failure")
            identity
        })

        assertSame(identity, result)
        assertEquals(2, mints)
    }

    @Test
    fun mintFailureReReadsARecoveredIdentity() {
        var loads = 0
        var mints = 0

        val result = obtainAbsentIdentity(load = {
            loads++
            if (loads == 1) IdentityLoad.Absent else IdentityLoad.Ok(identity)
        }, mint = {
            mints++
            throw IllegalStateException("late persist result")
        })

        assertSame(identity, result)
        assertEquals(2, loads)
        assertEquals(1, mints)
    }

    @Test
    fun repeatedMintFailureStopsAfterThreeAttempts() {
        var mints = 0
        val failure = IllegalStateException("KeyMint unavailable")

        val thrown = assertThrows(IllegalStateException::class.java) {
            obtainAbsentIdentity(load = { IdentityLoad.Absent }, mint = {
                mints++
                throw failure
            })
        }

        assertSame(failure, thrown)
        assertEquals(3, mints)
    }

    @Test
    fun unrecoverableStoreNeverMints() {
        var mints = 0

        val thrown = assertThrows(IdentityUnrecoverableException::class.java) {
            obtainAbsentIdentity(
                load = { IdentityLoad.Unrecoverable("identity blob is unreadable", null) },
                mint = { mints++; identity },
            )
        }

        assertEquals("identity blob is unreadable", thrown.message)
        assertEquals(0, mints)
    }

    @Test
    fun anOrphanedBlobIsRemovedAndANewIdentityMinted() {
        var orphaned = true
        var mints = 0

        val result = obtainAbsentIdentity(
            load = { if (orphaned) IdentityLoad.Orphaned else IdentityLoad.Absent },
            mint = { mints++; identity },
            discard = { orphaned = false },
        )

        assertSame(identity, result)
        assertEquals(1, mints)
    }

    @Test
    fun anOrphanedBlobThatStaysNeverMints() {
        var mints = 0

        assertThrows(IdentityUnrecoverableException::class.java) {
            obtainAbsentIdentity(load = { IdentityLoad.Orphaned }, mint = { mints++; identity })
        }

        assertEquals(0, mints)
    }
}
