package io.unom.punktfunk

import android.content.ContentResolver
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import io.unom.punktfunk.kit.R
import io.unom.punktfunk.kit.Say
import io.unom.punktfunk.kit.say

/**
 * What the app says about a file send: why one can't start, how far it is, how it ended.
 * `pf-client-core`'s `file_send` is the same table for the Windows and Linux apps.
 */
internal object FileSends {
    /** The gate of a session that may send (`FILE_OK`). */
    const val OK = 0

    /** One line of `NativeBridge.nativeNextFile`: the send it names, the words, and whether that send is over. */
    data class Event(val send: Int, val say: Say, val over: Boolean)

    /** The sentence for the `FILE_*` status a host refused a file with, or for a closed gate. */
    fun refused(status: Int, host: String): Say = when (status) {
        1 -> say(R.string.files_not_permitted, host)
        2 -> say(R.string.files_host_off, host)
        0xFF -> say(R.string.files_host_old, host)
        3 -> say(R.string.files_nobody_signed_in, host)
        4 -> say(R.string.files_no_room, host)
        5 -> say(R.string.files_bad_name, host)
        6 -> say(R.string.files_too_many)
        else -> say(R.string.files_host_failed, host)
    }

    /** The line while a send runs: [sent] of [total] bytes, as a whole percent. */
    fun progress(sent: Long, total: Long, host: String): Say {
        val percent = if (total <= 0) 100 else (sent * 100 / total).coerceIn(0, 100)
        return say(R.string.files_sending, host, percent.toString())
    }

    /** [line] worded, or null for a line this build does not know. The format: `session/files.rs`. */
    fun event(line: String, host: String): Event? {
        val parts = line.split(":", limit = 6)
        val send = parts.getOrNull(1)?.toIntOrNull() ?: return null
        if (parts[0] == "progress") {
            val sent = parts.getOrNull(2)?.toLongOrNull() ?: return null
            val total = parts.getOrNull(3)?.toLongOrNull() ?: return null
            return Event(send, progress(sent, total, host), over = false)
        }
        if (parts[0] != "ended" || parts.size < 6) return null
        val items = parts[3].toIntOrNull() ?: return null
        val names = parts[5]
        val first = names.take(parts[4].toIntOrNull() ?: return null)
        val folder = names.drop(first.length)
        val say = when (val end = parts[2]) {
            "done" -> when (items) {
                0 -> say(R.string.files_none)
                1 -> say(R.string.files_landed_one, first, folder, host)
                else -> Say.Plural(R.plurals.files_landed_many, items, listOf(items, folder, host))
            }
            "stopped" -> say(R.string.files_stopped)
            "unreadable" -> say(R.string.files_unreadable)
            "lost" -> say(R.string.files_lost, host)
            else -> refused(end.toIntOrNull() ?: -1, host)
        }
        return Event(send, say, over = true)
    }

    /**
     * Opens what a person picked, for `NativeBridge.nativeSendFiles`: a line `<fd>:<name>` per
     * file. The descriptors are detached, so the native side owns them. Null when one of the
     * files can't be opened: none is sent then. Blocking.
     */
    fun open(resolver: ContentResolver, picked: List<Uri>): String? {
        val opened = mutableListOf<Pair<ParcelFileDescriptor, String>>()
        val whole = runCatching {
            for (uri in picked) {
                val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                    ?.use { if (it.moveToFirst()) it.getString(0) else null }
                opened += resolver.openFileDescriptor(uri, "r")!! to wireName(name ?: uri.lastPathSegment)
            }
        }.isSuccess
        if (!whole) {
            opened.forEach { runCatching { it.first.close() } }
            return null
        }
        return opened.joinToString("\n") { (fd, name) -> "${fd.detachFd()}:$name" }
    }

    /** A picker's name for a file as one path part on one line. The host checks it again. */
    fun wireName(shown: String?): String =
        shown.orEmpty().map { if (it == '/' || it.isISOControl()) '_' else it }.joinToString("").ifBlank { "file" }
}
