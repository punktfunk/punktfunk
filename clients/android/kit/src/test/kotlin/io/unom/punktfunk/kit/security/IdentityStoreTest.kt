package io.unom.punktfunk.kit.security

import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Test

class IdentityStoreTest {
    private val identity = ClientIdentity("cert", "key")

    /**
     * An identity saved without its ML-DSA-87 pair gets one, a pair another call made meanwhile
     * is taken, and one that can't be made or read is no identity: no host would let it in.
     */
    @Test
    fun anIdentityIsNeverAnsweredWithoutItsMldsa87Pair() {
        val whole = identity.copy(pqCertPem = "pq", pqKeyPem = "pqkey")
        var mints = 0
        val mint = { id: ClientIdentity -> mints++; id.copy(pqCertPem = "pq", pqKeyPem = "pqkey") }
        assertEquals(whole, withMldsa87({ IdentityLoad.Ok(identity) }, mint))
        assertEquals(1, mints)
        assertSame(whole, withMldsa87({ IdentityLoad.Ok(whole) }, mint))
        assertThrows(IdentityUnrecoverableException::class.java) {
            withMldsa87({ IdentityLoad.Unrecoverable("pair is unreadable", null) }, mint)
        }
        assertEquals(1, mints)
        assertThrows(IllegalStateException::class.java) {
            withMldsa87({ IdentityLoad.Ok(identity) }) { throw IllegalStateException("not saved") }
        }
    }

    /** `nativeGenerateIdentityMldsa87` answers a joined pair, or an empty string when it could not make one. */
    @Test
    fun aGeneratedPairSplitsAndAnEmptyAnswerIsNoPair() {
        val pair = splitGenerated("cert\n-----PUNKTFUNK-KEY-----\nkey")!!
        assertEquals("cert", pair.certPem)
        assertEquals("key", pair.privateKeyPem)
        assertEquals("", pair.pqCertPem)
        assertEquals(null, splitGenerated(""))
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
