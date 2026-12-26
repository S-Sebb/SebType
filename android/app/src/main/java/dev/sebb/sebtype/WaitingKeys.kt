package dev.sebb.sebtype

import dev.sebb.sebtype.Layout.Code
import dev.sebb.sebtype.core.NativeIme
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * The keyboard's one serial dispatcher for input (#351). Pure queue state, reading reconstruction,
 * and language/shift/end-typing rules live in Rust (`sebtype-ime-core::waiting_keys`, #923 Phase 4A).
 */
class WaitingKeys(
    /** Whether a waiting key can be fed now: not while 中文 is starting */
    private val ready: () -> Boolean,
    /** Types a key as it was tapped */
    private val feed: (Key) -> Unit,
    /** Keys fed that waited for Rime's start, not only behind an edit: a count for the log, which tests read */
    private val fedForRime: (Int) -> Unit,
) {
    /** A key, with what the keyboard knew when it was tapped: [userShift], [timeMs] (uptime ms at tap) and [alternate] (from a long-press popup). */
    class Key(
        val code: Code,
        val text: String,
        val x: Int,
        val y: Int,
        val userShift: Boolean?,
        val timeMs: Long = 0L,
        val alternate: Boolean = false,
    )

    private val handle = NativeIme.waitingCreate()
    private var nextId = 0L
    private val actions = HashMap<Long, () -> Unit>()
    private val switches = HashMap<Long, ((() -> Unit) -> Unit) -> Unit>()

    /** Whether an action running now is in input order (either nothing is waiting, or it is running as part of draining). */
    val idle get() = NativeIme.waitingIdle(handle)

    fun hasKeys() = NativeIme.waitingHasKeys(handle)

    /** Whether queued keys leave a non-empty composing reading (false after 重输 / Delete / page switch clears it). */
    fun hasComposing() = NativeIme.waitingHasComposing(handle)

    /** Whether the key waits; [chineseStarting]: the language is 中文 and Rime isn't ready yet. */
    fun hold(key: Key, chineseStarting: Boolean): Boolean = NativeIme.waitingHold(
        handle,
        key.code.ordinal,
        key.text,
        key.x,
        key.y,
        encodeShift(key.userShift),
        key.timeMs,
        key.alternate,
        chineseStarting,
    )

    /** Runs [action] now, or after what is waiting. */
    fun run(action: () -> Unit) {
        val id = ++nextId
        if (NativeIme.waitingEnqueueAction(handle, id)) action()
        else actions[id] = action
    }

    /**
     * An edit that waits for the engine: [run] now or after what is waiting. It calls finish with the edit
     * itself once the engine has answered; the edit is dropped if the field changed meanwhile.
     */
    fun switch(run: (finish: (edit: () -> Unit) -> Unit) -> Unit) {
        val id = ++nextId
        val started = NativeIme.waitingEnqueueSwitch(handle, id)
        if (started >= 0L) start(run, started)
        else switches[id] = run
    }

    /** A new field or search, or the keyboard closing: everything queued goes, and an edit under way lands nowhere. */
    fun cancel() {
        actions.clear()
        switches.clear()
        NativeIme.waitingCancel(handle)
    }

    /** Feeds what waits, in order, up to an edit (which then starts) or a key that isn't [ready]. */
    fun drain() {
        while (true) {
            val buf = ByteBuffer.wrap(NativeIme.waitingDrainStep(handle, ready())).order(ByteOrder.LITTLE_ENDIAN)
            when (buf.get().toInt()) {
                0 -> {
                    val fed = buf.int
                    if (fed > 0) fedForRime(fed)
                    return
                }
                1 -> {
                    val code = Code.entries[buf.get().toInt() and 0xFF]
                    val userShift = when (buf.get().toInt()) {
                        0 -> false
                        1 -> true
                        else -> null
                    }
                    val alternate = buf.get().toInt() != 0
                    val x = buf.int
                    val y = buf.int
                    val timeMs = buf.long
                    val len = buf.int
                    val bytes = ByteArray(len)
                    buf.get(bytes)
                    val key = Key(code, String(bytes, Charsets.UTF_8), x, y, userShift, timeMs, alternate)
                    try {
                        feed(key)
                    } finally {
                        NativeIme.waitingEndFeedStep(handle)
                    }
                }
                2 -> {
                    val action = actions.remove(buf.long)
                    try {
                        action?.invoke()
                    } finally {
                        NativeIme.waitingEndFeedStep(handle)
                    }
                }
                3 -> {
                    val sw = switches.remove(buf.long)
                    val started = buf.long
                    if (sw != null) start(sw, started)
                }
                else -> return
            }
        }
    }

    private fun start(run: (finish: (edit: () -> Unit) -> Unit) -> Unit, started: Long) {
        run { edit ->
            if (NativeIme.waitingBeginSwitchFinish(handle, started)) {
                try {
                    edit()
                } finally {
                    NativeIme.waitingEndSwitchEdit(handle)
                }
                drain()
            }
        }
    }

    /** What the keys would leave as 中文's reading: letters/9-key digits add to it, Delete takes one off, anything else ends it. */
    fun reading() = NativeIme.waitingReading(handle)
}

private fun encodeShift(userShift: Boolean?): Int = when (userShift) {
    null -> -1
    false -> 0
    true -> 1
}

/**
 * A key's text outside English: only English turns Shift on by itself, so a capital A–Z there without the
 * user's Shift is English's, from a key tapped before the globe that waited its turn (#351).
 */
fun withoutEnglishShift(text: String, userShift: Boolean?) =
    NativeIme.withoutEnglishShift(text, encodeShift(userShift))

/**
 * An English letter as typed: in the case the user's Shift set ([userShift] true or false), else (null) a
 * capital where the field asks for one ([fieldCapital]). Shift turned off cancels the field's capital (#479).
 */
fun englishLetter(text: String, userShift: Boolean?, fieldCapital: () -> Boolean) =
    NativeIme.englishLetter(text, encodeShift(userShift), if (userShift == null) fieldCapital() else false)

/** What an edit that ends typing (the keyboard's finishTyping) asks of the engine first */
enum class EndTyping { NOTHING, FLUSH, CLEAR, UNDO }

/** [EndTyping] for [lang], with the engine [composing] or not (#379). */
fun endTyping(lang: Int, composing: Boolean, undo: Boolean) =
    EndTyping.entries[NativeIme.endTyping(lang, composing, undo)]

/** The language 🌐's tap goes to from [lang], of those on in globe [order] (#526). */
fun globeTarget(order: List<Int>, lang: Int, quick: Boolean, last: Int): Int =
    NativeIme.globeTarget(order.toIntArray(), lang, quick, last)

/** The other language 🌐's tap returns to after a switch [from] one language [to] another (#526). */
fun lastOther(from: Int, to: Int, last: Int): Int =
    NativeIme.lastOther(from, to, last)

/** [lang] if it is on in [order], else English, or with English off the first one on (#526). */
fun onLanguage(lang: Int, order: List<Int>): Int =
    NativeIme.onLanguage(lang, order.toIntArray())
