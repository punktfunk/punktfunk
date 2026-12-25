package io.unom.punktfunk.kit.security

import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import io.unom.punktfunk.kit.NativeBridge
import io.unom.punktfunk.kit.R
import java.io.File
import java.security.KeyStore
import java.security.MessageDigest
import java.util.Base64
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException
import java.util.concurrent.Future
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.concurrent.thread

private const val TAG = "PunktfunkIdentity"

/** The delimiter the JNI uses to join the two PEMs; collision-free (PEM bodies never contain it). */
private const val PEM_DELIM = "\n-----PUNKTFUNK-KEY-----\n"

/**
 * This device's persistent punktfunk identity (presented to hosts via TLS client auth). The P-256
 * pair is the device's name: pairing and every record are keyed by it. [pqCertPem] and
 * [pqKeyPem] are its ML-DSA-87 pair, which a host takes as this device's pin once a connect
 * offered it; empty when none could be made, and then every connect stays on P-256.
 */
data class ClientIdentity(
    val certPem: String,
    val privateKeyPem: String,
    val pqCertPem: String = "",
    val pqKeyPem: String = "",
)

private const val CERT_BEGIN = "-----BEGIN CERTIFICATE-----"
private const val CERT_END = "-----END CERTIFICATE-----"

/**
 * The code this device shows while it waits for approval, and the host's web console shows beside
 * the request. `null` for a certificate that does not parse. A join ([invited]) presents the
 * ML-DSA-87 certificate alone, so its code is that one's: the other names a device the host's
 * operator never sees.
 */
fun ClientIdentity.deviceCode(invited: Boolean = false): String? = runCatching {
    val certPem = if (invited) pqCertPem else certPem
    require(CERT_BEGIN in certPem && CERT_END in certPem)
    val der = Base64.getMimeDecoder().decode(certPem.substringAfter(CERT_BEGIN).substringBefore(CERT_END))
    deviceCodeOf(MessageDigest.getInstance("SHA-256").digest(der))
}.getOrNull()

/** A fingerprint's first 16 hex digits, upper case, in fours. */
internal fun deviceCodeOf(fingerprint: ByteArray): String =
    fingerprint.take(8).joinToString("") { "%02X".format(it) }.chunked(4).joinToString(" ")

/**
 * Result of [IdentityStore.load]: four states, so the caller never mints over an identity that
 * may still be read.
 */
sealed interface IdentityLoad {
    data class Ok(val identity: ClientIdentity) : IdentityLoad

    /** Genuine first run (no blob on disk): mint a new identity. */
    object Absent : IdentityLoad

    /**
     * A blob exists and the Keystore answers that no key is stored under the alias that wraps
     * it. A Keystore key never comes back, so the blob can't be read again: remove it and mint
     * a new identity. A device transfer that copied the blob without the key leaves this state.
     * From Android 12, `KeyStore.getKey` returns null for that answer only and throws on every
     * other error. Before it, a transfer never carries the blob, and this state is never read.
     */
    object Orphaned : IdentityLoad

    /** A blob exists but can't be decrypted (corruption, a Keystore error). NEVER shadow-mint. */
    data class Unrecoverable(val reason: String, val cause: Throwable?) : IdentityLoad
}

class IdentityUnrecoverableException(message: String, cause: Throwable?) : Exception(message, cause)

/** Split the JNI's joined "<cert>\n-----PUNKTFUNK-KEY-----\n<key>" blob; `null` if malformed. */
fun splitGenerated(joined: String): ClientIdentity? {
    val i = joined.indexOf(PEM_DELIM)
    if (i < 0) return null
    return ClientIdentity(
        certPem = joined.substring(0, i),
        privateKeyPem = joined.substring(i + PEM_DELIM.length),
    )
}

/** Serialises the mint below. Process-wide: the two shells share one file, not one store object. */
private val MINT_LOCK = Any()

/** How long [IdentityHolder] waits on [obtainIdentity]: the keystore answers in ms, a wedge never. */
private const val IDENTITY_OBTAIN_TIMEOUT_MS = 10_000L

// Three in-band attempts absorb a transient KeyMint failure without making the player tap again.
private const val IDENTITY_MINT_ATTEMPTS = 3
private const val IDENTITY_MINT_RETRY_DELAY_MS = 100L

/**
 * Load the device identity, establishing it on genuine first run or over an
 * [IdentityLoad.Orphaned] blob. NEVER mints over an error state: an [IdentityLoad.Unrecoverable]
 * surfaces as a throw so the UI can tell the user (re-pair) rather than silently swapping in a
 * new identity (which would change our fingerprint everywhere).
 *
 * [IdentityHolder] runs this on a background thread, and a retry can overlap a wedged call. The
 * lock and re-read make concurrent first-run calls share one persisted identity. A first mint can
 * fail transiently in KeyMint, so the same call retries in-band and re-reads before each attempt;
 * it never mints over a recovered identity.
 */
fun obtainIdentity(store: IdentityStore): ClientIdentity =
    withMldsa87(
        store,
        when (val r = store.load()) {
            is IdentityLoad.Ok -> r.identity
            IdentityLoad.Absent, IdentityLoad.Orphaned -> synchronized(MINT_LOCK) {
                obtainAbsentIdentity(store::load, { mint(store) }, store::discard) { failure, attempt ->
                    Log.w(TAG, "identity mint attempt $attempt did not complete — retrying", failure)
                    Thread.sleep(IDENTITY_MINT_RETRY_DELAY_MS)
                }
            }
            is IdentityLoad.Unrecoverable ->
                throw IdentityUnrecoverableException(r.reason, r.cause)
        },
    )

/**
 * The device identity, loaded once per process and shared by both shells. Three states: a load in
 * flight, ready ([current]), or failed — the obtain threw or outlived [timeoutMs], which a wedged
 * keystore does. A guarded action that finds no identity shows [blockedMessage], which re-kicks a
 * failed load, so the tap that reports the failure is also its retry.
 */
class IdentityHolder internal constructor(
    private val obtain: () -> ClientIdentity,
    private val timeoutMs: Long = IDENTITY_OBTAIN_TIMEOUT_MS,
    private val onFailure: (Throwable) -> Unit = { Log.w(TAG, "identity unavailable", it) },
    /** Words message [id]. The process's holder reads the app's resources. */
    private val words: (id: Int) -> String = { it.toString() },
) {
    @Volatile
    var current: ClientIdentity? = null
        private set

    /** The last load ended without an identity. Stays set while a retry is in flight. */
    @Volatile
    var failed = false
        private set

    /** The first load has ended, with or without an identity. */
    val settled: Boolean get() = current != null || failed

    private var pending: Future<ClientIdentity?>? = null

    /** Start a load unless one is ready or in flight. The future settles within [timeoutMs]. */
    @Synchronized
    fun ensure(): Future<ClientIdentity?> {
        current?.let { return CompletableFuture.completedFuture(it) }
        pending?.let { return it }
        val obtained = FutureTask(obtain)
        val waited = FutureTask {
            val id = try {
                obtained.get(timeoutMs, TimeUnit.MILLISECONDS)
            } catch (e: Exception) {
                onFailure((e as? ExecutionException)?.cause ?: e)
                null
            }
            settle(id)
            id
        }
        pending = waited
        thread(isDaemon = true, name = "pf-identity") { obtained.run() }
        thread(isDaemon = true, name = "pf-identity-wait") { waited.run() }
        return waited
    }

    /** [ensure], then wait for it: the identity, or null once the load failed. Blocks. */
    fun await(): ClientIdentity? = ensure().get()

    /** The line a guarded action shows while [current] is null. Re-kicks a failed load. */
    fun blockedMessage(): String {
        if (!failed) return words(R.string.android_identity_not_ready)
        ensure()
        return words(R.string.android_identity_broken)
    }

    @Synchronized
    private fun settle(id: ClientIdentity?) {
        current = id
        failed = id == null
        pending = null
    }

    companion object {
        @Volatile
        private var instance: IdentityHolder? = null

        /** The process's one holder. */
        fun shared(context: Context): IdentityHolder =
            instance ?: synchronized(this) {
                instance ?: context.applicationContext.let { app ->
                    IdentityHolder({ obtainIdentity(IdentityStore(app)) }, words = { app.getString(it) })
                }.also { instance = it }
            }
    }
}

/**
 * Retry a mint, re-reading before every attempt so a persisted identity wins. An orphaned blob
 * is removed with [discard] first; one that stays is the store's failure, and nothing is minted.
 */
internal fun obtainAbsentIdentity(
    load: () -> IdentityLoad,
    mint: () -> ClientIdentity,
    discard: () -> Unit = {},
    beforeRetry: (failure: Exception, failedAttempt: Int) -> Unit = { _, _ -> },
): ClientIdentity {
    var lastFailure: Exception? = null
    repeat(IDENTITY_MINT_ATTEMPTS) { index ->
        var current = load()
        if (current == IdentityLoad.Orphaned) {
            discard()
            current = load()
        }
        when (current) {
            is IdentityLoad.Ok -> return current.identity
            is IdentityLoad.Unrecoverable ->
                throw IdentityUnrecoverableException(current.reason, current.cause)
            IdentityLoad.Orphaned ->
                throw IdentityUnrecoverableException("orphaned identity blob not removed", null)
            IdentityLoad.Absent -> try {
                return mint()
            } catch (failure: Exception) {
                lastFailure = failure
                if (index + 1 < IDENTITY_MINT_ATTEMPTS) beforeRetry(failure, index + 1)
            }
        }
    }
    throw checkNotNull(lastFailure)
}

/** Generate and persist a fresh identity. Call under [MINT_LOCK]. */
private fun mint(store: IdentityStore): ClientIdentity {
    val id = splitGenerated(NativeBridge.nativeGenerateIdentity())
        ?: throw IdentityUnrecoverableException("nativeGenerateIdentity returned empty", null)
    store.persist(id)
    return id
}

/**
 * [id] with its ML-DSA-87 pair, made by the first call that finds none. A mint or a save that
 * fails is no error: connects stay on P-256 and the next process tries again. A pair that is not
 * saved is not used: a host that moved to it would lock this device out at the next start. A
 * pair file that exists but cannot be read is left as it is and never replaced.
 */
private fun withMldsa87(store: IdentityStore, id: ClientIdentity): ClientIdentity {
    if (id.pqCertPem.isNotEmpty()) return id
    return synchronized(MINT_LOCK) { if (store.hasMldsa87File()) id else mintMldsa87(store, id) }
}

private fun mintMldsa87(store: IdentityStore, id: ClientIdentity): ClientIdentity {
    val made = splitGenerated(NativeBridge.nativeGenerateIdentityMldsa87())
    if (made == null) {
        Log.w(TAG, "ML-DSA-87 identity not minted, connects stay on P-256")
        return id
    }
    return try {
        store.persistMldsa87(made)
        id.copy(pqCertPem = made.certPem, pqKeyPem = made.privateKeyPem)
    } catch (e: Exception) {
        Log.w(TAG, "ML-DSA-87 identity not saved, connects stay on P-256", e)
        id
    }
}

/**
 * Persists the identity PEM blob to app-private storage, wrapped with an AndroidKeyStore AES-256-GCM
 * key (never exportable; StrongBox-backed where available, TEE otherwise). On-disk layout:
 * `[12-byte IV][GCM ciphertext+tag]`. The wrapping key never leaves the secure element, and Keystore
 * keys don't survive backup/restore — so a restored device reads [IdentityLoad.Absent] (both files
 * are excluded from backup and device transfer; see `data_extraction_rules.xml`) and re-mints,
 * rather than carrying a dead identity. A blob a transfer did copy reads [IdentityLoad.Orphaned].
 * The ML-DSA-87 pair has a file of its own beside it, wrapped by the same key, and so do the
 * secrets of the invites this device joined through ([InviteSecrets]).
 */
class IdentityStore(context: Context) {
    private val appCtx = context.applicationContext
    private val file = File(appCtx.filesDir, "pf_identity.bin")
    private val pqFile = File(appCtx.filesDir, "pf_identity_mldsa87.bin")
    private val inviteFile = File(appCtx.filesDir, "pf_invites.bin")
    private val alias = "punktfunk_identity_v1"

    /**
     * The P-256 identity, with its ML-DSA-87 pair when one is stored and readable. A pair that
     * is not readable is left out, and the P-256 identity stands.
     */
    fun load(): IdentityLoad {
        val p256 = read(file)
        if (p256 !is IdentityLoad.Ok) return p256
        val pq = (read(pqFile) as? IdentityLoad.Ok)?.identity ?: return p256
        return IdentityLoad.Ok(p256.identity.copy(pqCertPem = pq.certPem, pqKeyPem = pq.privateKeyPem))
    }

    /** The ML-DSA-87 pair has a file, readable or not. */
    fun hasMldsa87File(): Boolean = pqFile.exists()

    /**
     * The text of the invites' secrets ([InviteSecrets]), wrapped like the identity. Empty when
     * there is none, or when no key can read it any more.
     */
    val invites: SecretText = object : SecretText {
        override fun read(): String = when (val o = open(inviteFile)) {
            is Opened.Text -> o.text
            is Opened.Not -> (o.why as? IdentityLoad.Unrecoverable)
                ?.let { throw IdentityUnrecoverableException(it.reason, it.cause) }
                .orEmpty()
        }

        override fun write(text: String) = seal(inviteFile, text)
    }

    private fun read(file: File): IdentityLoad = when (val o = open(file)) {
        is Opened.Text -> splitGenerated(o.text)?.let { IdentityLoad.Ok(it) }
            ?: IdentityLoad.Unrecoverable("decrypted identity blob malformed", null)
        is Opened.Not -> o.why
    }

    /** A file's text, or why there is none: any [IdentityLoad] but Ok. */
    private sealed interface Opened {
        class Text(val text: String) : Opened
        class Not(val why: IdentityLoad) : Opened
    }

    private fun open(file: File): Opened {
        if (!file.exists()) return Opened.Not(IdentityLoad.Absent)
        return try {
            val blob = file.readBytes()
            if (blob.size <= IV_LEN) {
                return Opened.Not(IdentityLoad.Unrecoverable("identity blob truncated (${blob.size} B)", null))
            }
            // `containsAlias` and `getEntry` read a Keystore error as a missing key. Only
            // Keystore 2's `getKey` returns null for KEY_NOT_FOUND alone.
            val key = when (val k = keyStore().getKey(alias, null)) {
                null -> return Opened.Not(
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                        IdentityLoad.Orphaned
                    } else {
                        IdentityLoad.Unrecoverable("blob present but Keystore key missing", null)
                    },
                )
                is SecretKey -> k
                else -> return Opened.Not(IdentityLoad.Unrecoverable("alias holds no AES key", null))
            }
            val iv = blob.copyOfRange(0, IV_LEN)
            val ct = blob.copyOfRange(IV_LEN, blob.size)
            val cipher = Cipher.getInstance(TRANSFORM)
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(GCM_TAG_BITS, iv))
            Opened.Text(String(cipher.doFinal(ct), Charsets.UTF_8))
        } catch (e: Exception) {
            // Decrypt/Keystore failure: the identity is unrecoverable. Do NOT mint a shadow identity.
            Log.e(TAG, "${file.name} not loaded", e)
            Opened.Not(IdentityLoad.Unrecoverable("identity decrypt failed: ${e.javaClass.simpleName}", e))
        }
    }

    fun persist(identity: ClientIdentity) = write(file, identity)

    /**
     * Remove both blobs. Only for [IdentityLoad.Orphaned]: no key can read them. The ML-DSA-87
     * blob goes first, so a P-256 blob that stays keeps the state Orphaned and nothing is minted
     * beside a pair that can't be read.
     */
    fun discard() {
        for (f in listOf(pqFile, file)) check(!f.exists() || f.delete()) { "${f.name} not removed" }
    }

    /** Keep [identity]'s certificate and key as the ML-DSA-87 pair, wrapped like the P-256 one. */
    fun persistMldsa87(identity: ClientIdentity) = write(pqFile, identity)

    private fun write(file: File, identity: ClientIdentity) =
        seal(file, identity.certPem + PEM_DELIM + identity.privateKeyPem)

    private fun seal(file: File, text: String) {
        val key = getOrCreateKey()
        val cipher = Cipher.getInstance(TRANSFORM)
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val iv = cipher.iv // GCM: a fresh random 12-byte IV per encryption
        val ct = cipher.doFinal(text.toByteArray(Charsets.UTF_8))
        // Write to a temp file then rename, so a crash mid-write can't leave a torn (unrecoverable) blob.
        val tmp = File(file.parentFile, "${file.name}.tmp")
        tmp.writeBytes(iv + ct)
        if (!tmp.renameTo(file)) {
            file.writeBytes(iv + ct)
            tmp.delete()
        }
    }

    private fun keyStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun getOrCreateKey(): SecretKey {
        // `getKey`, not `getEntry`: a Keystore error throws here instead of replacing the key.
        (keyStore().getKey(alias, null) as? SecretKey)?.let { return it }
        // Prefer a StrongBox-backed key; fall back to TEE on ANY keygen failure — a HAL that
        // reports StrongBox but answers with ProviderException/KeyStoreException instead of
        // StrongBoxUnavailableException must not wedge first-run mint.
        return try {
            generateKey(strongBox = true)
        } catch (e: Exception) {
            Log.i(TAG, "StrongBox keygen failed — using TEE-backed key", e)
            generateKey(strongBox = false)
        }
    }

    private fun generateKey(strongBox: Boolean): SecretKey {
        val spec = KeyGenParameterSpec.Builder(
            alias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .setIsStrongBoxBacked(strongBox)
            .build()
        val kg = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        kg.init(spec)
        return kg.generateKey()
    }

    private companion object {
        const val TRANSFORM = "AES/GCM/NoPadding"
        const val IV_LEN = 12
        const val GCM_TAG_BITS = 128
    }
}
