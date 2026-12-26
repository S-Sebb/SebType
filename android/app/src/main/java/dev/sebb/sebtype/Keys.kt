package dev.sebb.sebtype

import dev.sebb.sebtype.core.NativeIme
import dev.sebb.sebtype.core.NativeState

/**
 * English's results and the keys they are for (#280). Generation and replay tracking live in Rust
 * (`sebtype-ime-core::keys::KeySequenceTracker`, #923 Phase 4A).
 */
class Keys {
    private val handle = NativeIme.keysCreate()
    private val callbacks = HashMap<Long, (Key) -> Unit>()
    private var destroyed = false

    /** An engine result asked for now: it may write to the field until the engine reads it again */
    inner class Asked(internal val reads: Int)

    fun ask() = Asked(NativeIme.keysAsk(handle))
    fun fresh(asked: Asked) = NativeIme.keysFresh(handle, asked.reads)

    /** A key typed: [send] posts it to the engine and calls [Key.done] once its result came, shown or dropped. */
    inner class Key(internal val id: Long) {
        fun done() {
            callbacks.remove(id)
            NativeIme.keysDone(handle, id)
        }
    }

    fun type(send: (Key) -> Unit) {
        val id = NativeIme.keysPush(handle)
        val key = Key(id)
        callbacks[id] = send
        send(key)
    }

    /** The engine reads the field again ([read]); the keys still to come follow it, sent again. */
    fun reread(read: () -> Unit) {
        val replayIds = NativeIme.keysReread(handle)
        val again = buildList(replayIds.size) { for (id in replayIds) callbacks.remove(id)?.let(::add) }
        read()
        again.forEach { type(it) }
    }

    /** Another field: results and keys for the last one are dropped. */
    fun forget() {
        callbacks.clear()
        NativeIme.keysForget(handle)
    }

    /** Releases the native sequence-tracker handle (idempotent). */
    fun destroy() {
        if (destroyed) return
        destroyed = true
        callbacks.clear()
        NativeIme.keysDestroy(handle)
    }
}

/**
 * The text before the cursor as the engine's results so far leave it, kept on the engine thread (#241, #453).
 * Shadow buffer state lives in Rust (`sebtype-ime-core::keys::EngineTextModel`, #923 Phase 4A).
 */
class EngineText {
    private val handle = NativeIme.engineTextCreate()
    private var destroyed = false

    /** What the engine has typed after the last result, in the field's composing text */
    var preedit = ""
        private set
    val composing get() = preedit.isNotEmpty()

    /** The field's text before what the engine has typed, as read */
    fun read(text: String) = NativeIme.engineTextRead(handle, text)

    /** Another field: [text] before the cursor, nothing typed */
    fun enter(text: String) {
        NativeIme.engineTextEnter(handle, text)
        preedit = ""
    }

    /** A result, as the field takes it: a word it reopened becomes what is typed, then its deletion and commit */
    fun record(st: NativeState) {
        val p = st.preedit
        NativeIme.engineTextRecord(handle, st.recompose, st.composeBefore, st.deleteBefore, st.commit, p)
        preedit = p
    }

    /** A key the engine didn't take, done in the field: [text] typed, or Delete's character (null) gone */
    fun typed(text: String?) = NativeIme.engineTextTyped(handle, text)

    /** Whether the next letter should be auto-capitalised based on the shadow text, in one JNI call. */
    fun shouldCapitalise(capsFlags: Int): Boolean =
        capsFlags != 0 && NativeIme.engineTextShouldCapitalise(handle, capsFlags)

    /** The text a letter typed now follows */
    override fun toString() = NativeIme.engineTextGet(handle)

    /** Releases the native shadow-text buffer (idempotent; call on the engine thread). */
    fun destroy() {
        if (destroyed) return
        destroyed = true
        preedit = ""
        NativeIme.engineTextDestroy(handle)
    }
}
