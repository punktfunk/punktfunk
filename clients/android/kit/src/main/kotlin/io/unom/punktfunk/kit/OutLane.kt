package io.unom.punktfunk.kit

/**
 * One interface's way out to the device: at most one transfer in flight, the rest pending in an
 * [OutReportQueue]. Any thread writes; the link's reader reports completions. The lane's lock
 * orders those two with [seal] and [close], so a report is never submitted twice, never after the
 * request behind it closed, and never after the seal.
 */
internal class OutLane(
    /** Finishes a report as it is submitted, for a field that only that moment knows. */
    private val leaving: (ByteArray) -> ByteArray = { it },
) {
    private val pending = OutReportQueue<ByteArray>()

    /** Submits one transfer. Null until the reader has set its request up, and once [close]d. */
    private var submit: ((ByteArray) -> Boolean)? = null
    private var inFlight = false
    private var sealed = false

    @Synchronized
    fun open(submit: (ByteArray) -> Boolean) {
        this.submit = submit
    }

    /**
     * Submit [data] at once, or queue it behind the transfer in flight ([coalesce] as
     * [OutReportQueue] reads it). Without a request to submit to, [direct] writes it instead.
     * False when the report is on neither way.
     */
    @Synchronized
    fun write(data: ByteArray, coalesce: Int, direct: (ByteArray) -> Boolean): Boolean = when {
        sealed -> false
        submit == null -> direct(leaving(data))
        else -> pending.offer(data, coalesce).also { submitNext() }
    }

    /** The transfer in flight is done: the next report goes without waiting for a new write. */
    @Synchronized
    fun completed() {
        inFlight = false
        submitNext()
    }

    /**
     * Refuse every later [write] and drop what is pending. A [write] already inside [direct]
     * finishes first, so what the caller sends next is the last the device gets.
     */
    @Synchronized
    fun seal() {
        sealed = true
        pending.clear()
    }

    /** Nothing is submitted after this returns: the request may close. */
    @Synchronized
    fun close() {
        submit = null
    }

    private fun submitNext() {
        val send = submit ?: return
        while (!inFlight) inFlight = send(leaving(pending.poll() ?: return))
    }
}
