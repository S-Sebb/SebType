package dev.sebb.sebtype.core

import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.Message
import android.os.Process
import java.util.concurrent.CountDownLatch

internal object NativeLib {
    init { System.loadLibrary("sebtype") }
    fun ensureLoaded() {}
}

/**
 * The phone's way into SebType's core (core/ in the repository, the PCs' engine code): one process-wide
 * Core with 中文 (SebType's PinyinEngine + Chinese model), 日本語 (SebType's KanaKanjiEngine + Japanese model)
 * and English (SebType's decoder and model), in libsebtype.so (crates/sebtype-jni). Calls are synchronous
 * and take one lock, so the keyboard and the background setup can both call it.
 *
 * The keyboard calls it only through [post] (#241): a 中 or 日 key takes 10–60 ms in the engines, more
 * than a frame, so the main thread hands each call to one engine thread and shows its result when it
 * comes. Calls run in the order they are posted and their results show in that order, so keys typed faster
 * than the engines answer are neither lost nor reordered.
 */
object NativeCore {
    init {
        NativeLib.ensureLoaded()
        check(initNativeCore()) { "Failed to register NativeCore JNI methods" }
    }

    /** Ensures `libsebtype.so` and `NativeCore` JNI registrations are initialized eagerly. */
    fun ensureLoaded() {}

    @JvmStatic private external fun initNativeCore(): Boolean

    private val engine by lazy { Handler(HandlerThread("SebTypeEngine", Process.THREAD_PRIORITY_DISPLAY).apply { start() }.looper) }
    // Results come as asynchronous messages (#310): a key's press redraws the keyboard, and the frame it
    // asks for holds back ordinary messages until the next vsync, up to 16 ms after the key.
    private val main by lazy { Handler(Looper.getMainLooper()) }

    private class Step(val show: (Any?) -> Unit) {
        var result: Any? = null
        @Volatile var done = false
    }
    // Posted from the main thread and not yet shown, oldest first; only the main thread touches it.
    private val steps = ArrayDeque<Step>()

    /** From the main thread: runs [work] on the engine thread, after everything posted before it. */
    fun post(work: NativeCore.() -> Unit) {
        engine.post { work() }
    }

    /** Whether this is the thread [post] runs work on */
    fun onEngineThread() = Looper.myLooper() == engine.looper

    /** [post], then [show] with [work]'s result on the main thread, after the results posted before it. */
    fun <T> post(work: NativeCore.() -> T, show: (T) -> Unit) {
        @Suppress("UNCHECKED_CAST")
        val step = Step { show(it as T) }
        steps.addLast(step)
        engine.post {
            step.result = work()
            step.done = true
            main.sendMessage(Message.obtain(main, ::deliver).apply { isAsynchronous = true })
        }
    }

    /** From the main thread: whether every result posted has shown */
    val idle get() = steps.isEmpty()

    /** From the main thread: runs [action] there once the results posted before it have shown. */
    fun after(action: () -> Unit) {
        if(steps.isEmpty()) action() else steps.addLast(Step { action() }.apply { done = true })
    }

    /**
     * From the main thread: waits for the results still to come and shows them now, while their text field
     * and language are still current (before a field closes or another language takes over). Only results
     * are waited for, so a field that typed nothing never waits on an engine starting.
     */
    fun drain() {
        if(steps.isEmpty()) return
        val idle = CountDownLatch(1)
        engine.post { idle.countDown() }
        idle.await()
        deliver()
    }

    private fun deliver() {
        while(steps.firstOrNull()?.done == true) steps.removeFirst().let { it.show(it.result) }
    }

    const val ENGLISH = 0
    const val CHINESE = 1
    const val JAPANESE = 2
    const val WUBI = 3

    // core/'s Field and Keys
    const val FIELD_TEXT = 0
    const val FIELD_PLAIN = 1
    const val FIELD_NUMBER = 2
    const val FIELD_PHONE = 3
    const val FIELD_PASSWORD = 4
    const val KEYS_KANA = 0
    const val KEYS_LETTERS = 1
    const val KEYS_SYMBOLS = 2
    const val KEYS_NINE_KEY = 3

    /** Once per process; [conf] is sebtype.conf's text. Later calls only change the paths. */
    @JvmStatic external fun configure(chineseUser: String, japaneseUser: String, legacyMozcDir: String, conf: String)
    /** 中文 (拼音)'s binary dictionary (zh.dict, a region of [file]; length 0: all of it); a change restarts 中文 and 五笔. */
    @JvmStatic external fun setChineseDict(file: String, offset: Long, length: Long)
    /** 中文 (五笔)'s binary dictionary (wb86.dict, a region of [file]; length 0: all of it); a change restarts 五笔. */
    @JvmStatic external fun setWubiDict(file: String, offset: Long, length: Long)
    /** 日本語's binary dictionary (ja.dict, a region of [file]; length 0: all of it); a change restarts 日本語. */
    @JvmStatic external fun setJapaneseDict(file: String, offset: Long, length: Long)
    /** 日本語's model (japanese.sblm, a region of [file]; length 0: all of it); a change restarts 日本語. */
    @JvmStatic external fun setJapaneseModel(file: String, offset: Long, length: Long)
    /**
     * English's dictionary and model (each a region of its file; length 0: all of it) and where it keeps
     * learned words; a change restarts English. Until this is called there is no English engine.
     */
    @JvmStatic external fun setEnglishPaths(
        dictionary: String,
        offset: Long,
        length: Long,
        model: String,
        modelOffset: Long,
        modelLength: Long,
        userDir: String,
    )
    /** 中文's model (chinese.sblm, a region of [file]; length 0: all of it); a change restarts 中文. */
    @JvmStatic external fun setChineseModel(file: String, offset: Long, length: Long)
    @JvmStatic external fun setSettings(conf: String)
    /** English's phone options: autocorrect, the double-space period, the personal dictionary's English words */
    @JvmStatic external fun setEnglishOptions(autocorrect: Boolean, doubleSpacePeriod: Boolean, words: Array<String>, frequencies: IntArray, shortcuts: Array<String?>)
    @JvmStatic external fun settings(): String

    @JvmStatic external fun selectLanguage(lang: Int)
    @JvmStatic external fun setField(field: Int, learning: Boolean)
    @JvmStatic external fun setScope(scope: String, named: Boolean)
    @JvmStatic external fun setKeys(keys: Int, landscape: Boolean)

    /** A key as an X11 keysym (a character's: [charSym]); [NativeState.taken] says whether the engine took it. */
    @JvmStatic external fun key(sym: Int, mods: Int): NativeState
    /** [key] tapped at ([x], [y]) in the pixels of the keys given to [setLayout]. */
    @JvmStatic external fun keyAt(sym: Int, mods: Int, x: Int, y: Int): NativeState
    /** The work the last key left for after its text shows (English's suggestions): the state after it, or null. */
    @JvmStatic external fun settle(): NativeState?
    /** The letter keys, for English's correction: five ints a key, its character, x, y, width and height. */
    @JvmStatic external fun setLayout(width: Int, height: Int, keys: IntArray)
    /** The field's text around the cursor (before it, the start of what follows, whether text is selected), when
     *  it changed other than by what the engine committed. */
    @JvmStatic external fun setContext(before: String, after: String, selection: Boolean)
    /** Clears the composition and types [text]'s letters. */
    @JvmStatic external fun type(text: String): NativeState
    /** A language's candidates for [text], typed without making it the current language (the setup's self-test). */
    @JvmStatic external fun tryTyping(lang: Int, text: String): Array<String>
    /** Selects candidate [index] if it still matches [expected] (when non-null), else null. */
    @JvmStatic external fun selectCandidate(index: Int, expected: String? = null): NativeState?
    /** Locks 9-key Chinese syllable prefix [index] if it still matches [expected] (when non-null), else null (#739). */
    @JvmStatic external fun selectSyllablePrefix(index: Int, expected: String? = null): NativeState?
    /** Moves the cursor inside the preedit to [position] characters from its start. */
    @JvmStatic external fun moveCursor(position: Int): NativeState
    @JvmStatic external fun undo(): NativeState
    /** Commits what is typed. */
    @JvmStatic external fun flush(): NativeState
    /** Commits the keys typed as they are: the letters, not their pinyin or kana. */
    @JvmStatic external fun flushInput(): NativeState
    /** Drops what is typed. */
    @JvmStatic external fun clear(): NativeState
    @JvmStatic external fun state(): NativeState
    /** [state] while 中文 is the language and its engine runs, else null: it never starts a stopped engine. */
    @JvmStatic external fun chineseState(): NativeState?
    /** [state] while 日本語 is the language and its engine runs, else null: it never starts a stopped engine. */
    @JvmStatic external fun japaneseState(): NativeState?
    /** Full candidate list (up to 128) for [lang] when still active and running, else null. */
    @JvmStatic external fun moreCandidatesWithMeta(lang: Int): NativeCandidatePage?
    @JvmStatic fun moreCandidates(lang: Int): Array<String>? = moreCandidatesWithMeta(lang)?.candidates
    /** 简 ⇄ 繁, あ ⇄ ア */
    @JvmStatic external fun setAlternate(on: Boolean)

    /** Starts a language's engine if it isn't running; false if it can't. */
    @JvmStatic external fun start(lang: Int): Boolean
    @JvmStatic external fun running(lang: Int): Boolean
    /** Deploying or saving in the engine's own thread. */
    @JvmStatic external fun busy(lang: Int): Boolean
    @JvmStatic external fun stop(lang: Int)
    /** Releases unused native scratch buffers, idle LM arena pages, and cached allocator pages. */
    @JvmStatic external fun trimMemory()
    @JvmStatic external fun deploy(lang: Int)
    @JvmStatic external fun save(lang: Int)
    /** Forgets what the engine learned itself (English, 中文, or 日本語). */
    @JvmStatic external fun forget(lang: Int)
    /** Error message from the last [forget] call on a running engine, or empty if it succeeded. */
    @JvmStatic external fun forgetError(lang: Int): String

    private fun postAsync(action: Runnable) {
        main.sendMessage(Message.obtain(main, action).apply { isAsynchronous = true })
    }

    private val dispatchEnglishReady = Runnable { onEnglishReady?.run() }
    private val dispatchChineseReady = Runnable { onChineseReady?.run() }
    private val dispatchJapaneseReady = Runnable { onJapaneseReady?.run() }

    /** Called on the main thread when English's model has ranked the word typed or found the next words. */
    @Volatile @JvmStatic var onEnglishReady: Runnable? = null

    /** From English's worker thread (crates/sebtype-jni) */
    @JvmStatic fun englishReady() = postAsync(dispatchEnglishReady)

    /** Called on the main thread when 中文's model has ranked what is typed or found the next words. */
    @Volatile @JvmStatic var onChineseReady: Runnable? = null

    /** From 中文's model's worker thread (crates/sebtype-jni) */
    @JvmStatic fun chineseReady() = postAsync(dispatchChineseReady)

    /** Called on the main thread when 日本語's model has ranked what is typed or found the next words. */
    @Volatile @JvmStatic var onJapaneseReady: Runnable? = null

    /** From 日本語's model's worker thread (crates/sebtype-jni) */
    @JvmStatic fun japaneseReady() = postAsync(dispatchJapaneseReady)

    /** X11's keysym for a character: Latin-1 as it is, the rest as Unicode keysyms. */
    @JvmStatic fun charSym(codePoint: Int) = if(codePoint < 0x100) codePoint else 0x1000000 + codePoint

    const val XK_BackSpace = 0xff08
    const val XK_Tab = 0xff09
    const val XK_Return = 0xff0d
    const val XK_Left = 0xff51
    const val XK_Right = 0xff53
    const val XK_Delete = 0xffff
}

class NativeCandidatePage(
    @JvmField val candidates: Array<String>,
    @JvmField val comments: Array<String>,
    @JvmField val learned: BooleanArray,
)

/** What is typed after a call (crates/sebtype-jni's build_state()). Positions are in UTF-16 units, as Android's. */
class NativeState(
    @JvmField val taken: Boolean,
    /** Text to commit */
    @JvmField val commit: String,
    /** Text to delete around the cursor before the commit, in characters (Mozc's) */
    @JvmField val deleteBefore: Int,
    @JvmField val deleteAfter: Int,
    /** Where the cursor goes after the commit: 0 after it, -n n characters back, +n n on */
    @JvmField val commitCursor: Int,
    /** First, the composing text becomes the field's text from [composeBefore] characters before the cursor
     *  to [composeAfter] after it, as it is (English reopening a word); with neither, it ends where it is. */
    @JvmField val recompose: Boolean,
    @JvmField val composeBefore: Int,
    @JvmField val composeAfter: Int,
    @JvmField val segments: Array<String>,
    @JvmField val highlighted: BooleanArray,
    /** In the preedit; -1 for none */
    @JvmField val cursor: Int,
    @JvmField val candidates: Array<String>,
    /** The highlighted candidate, -1 for none */
    @JvmField val selected: Int,
    /** For how many ms more the candidates stay as they were, waiting for 中文's model's list for this key (#711) */
    @JvmField val listHeldMs: Int = 0,
    /** Valid 9-key Chinese Pinyin syllable prefixes for the current unlocked digit span (#739). */
    @JvmField val syllablePrefixes: Array<String> = emptyArray(),
    /** Whether more candidates exist beyond [candidates] (fetched lazily on scroll or grid expand). */
    @JvmField val hasMoreCandidates: Boolean = false,
    @JvmField val candidateComments: Array<String> = emptyArray(),
    @JvmField val candidateLearned: BooleanArray = BooleanArray(0),
) {
    /** When to ask again for the list ([listHeldMs]), from when the state was read, not shown (#711) */
    val heldUntil = if (listHeldMs > 0) android.os.SystemClock.uptimeMillis() + listHeldMs else 0L

    val preedit: String get() = segments.joinToString("")
}
