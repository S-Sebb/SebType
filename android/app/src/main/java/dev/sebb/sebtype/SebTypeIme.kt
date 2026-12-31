package dev.sebb.sebtype

import dev.sebb.sebtype.data.PersonalWords
import dev.sebb.sebtype.settings.SettingsActivity
import dev.sebb.sebtype.data.Prefs
import dev.sebb.sebtype.sync.Sync
import android.content.BroadcastReceiver
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.ClipDescription
import android.content.res.Configuration
import android.database.ContentObserver
import android.graphics.Rect
import android.net.Uri
import android.inputmethodservice.InputMethodService
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.UserDictionary
import android.util.Log
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.BackgroundColorSpan
import android.text.style.UnderlineSpan
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InlineSuggestionsRequest
import android.view.inputmethod.InlineSuggestionsResponse
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.Toast
import androidx.core.view.inputmethod.InputConnectionCompat
import androidx.core.view.inputmethod.InputContentInfoCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.core.NativeCore.CHINESE
import dev.sebb.sebtype.core.NativeCore.ENGLISH
import dev.sebb.sebtype.core.NativeCore.JAPANESE
import dev.sebb.sebtype.core.NativeCore.WUBI
import dev.sebb.sebtype.core.NativeCandidatePage
import dev.sebb.sebtype.core.NativeState
import dev.sebb.sebtype.Layout.Code
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * SebType's keyboard (#191), which Android runs as [org.futo.inputmethod.latin.LatinIME]. English, 中文 and 日本語 go through core/ ([NativeCore]):
 * each key goes to the engine, and what it returns (text to commit, the composition, candidates) is shown.
 * 中文's pinyin floats above the bar; English's word and 日本語's composition sit in the field. English's
 * next words come from its worker thread ([NativeCore.onEnglishReady]). Every engine call goes to
 * [NativeCore]'s engine thread and its result shows when it comes back, in the order the keys were typed (#241). The action bar, All Actions and
 * their panels (emoji, clipboard) take the keys' place; Keyboard Modes, a row over the keys, moves and resizes them.
 */
open class SebTypeIme : InputMethodService(), KeyboardView.Listener, CandidateBar.Listener, ActionRow.Listener,
    ActionsPanel.Listener, EmojiPanel.Listener, ModesPanel.Listener, ResizeFrame.Listener {
    private companion object {
        val ENGLISH_KEYS = setOf(Code.TEXT, Code.T9, Code.SPACE, Code.ENTER, Code.DELETE)
        val INCOGNITO_SET = setOf(Action.INCOGNITO)
        /** Enough of the text before the cursor to tell where a sentence starts */
        const val SHIFT_CONTEXT = 64
        /** core/'s sebtype::mod::Shift bit for capitalised 9-key (T9) taps (#739) */
        const val MOD_SHIFT = 1
        /** Debounce CJK context sync during held Backspace repeat (50 ms interval) so IPC runs once on release. */
        const val DELETE_CJK_SYNC_DEBOUNCE_MS = 120L
    }

    internal enum class Page(val file: String) { LETTERS("letters"), SYMBOLS("symbols"), SYMBOLS2("symbols2"), DIGITS("digits") }

    /** What takes the keys' place */
    private enum class Panel { NONE, ACTIONS, EDIT, EMOJI, CLIPBOARD, MODES }

    private val prefs by lazy { getSharedPreferences("keyboard", MODE_PRIVATE) }
    private val fieldEditor = Editor(this)
    /** What the keys type into: the field, or while a panel's search runs its search field */
    private var editor = fieldEditor
    private val texts by lazy { Texts(this) }
    private val clipboard by lazy { Clipboard(this) { incognito || kind.incognito } }

    private lateinit var root: FrameLayout
    private lateinit var stack: LinearLayout
    private lateinit var body: FrameLayout
    private lateinit var panel: ClothPanel
    private lateinit var strip: PreeditStrip
    private lateinit var handle: DragHandle
    private lateinit var actionRow: ActionRow
    private lateinit var bar: CandidateBar
    private lateinit var autofill: AutofillStrip
    private lateinit var keysRow: LinearLayout
    private lateinit var side: SideStrip
    private lateinit var keyboardBox: FrameLayout
    private lateinit var keyboard: KeyboardView
    private lateinit var nineKeySidebar: NineKeySidebar
    private lateinit var barFrame: FrameLayout
    /** Rarely-opened panels and search views are inflated lazily on first use to keep cold-open fast and Views minimal. */
    private var grid: CandidateGrid? = null
    private var actions: ActionsPanel? = null
    private var emoji: EmojiPanel? = null
    private var clips: ClipboardPanel? = null
    private var modes: ModesPanel? = null
    private var frame: ResizeFrame? = null
    private var search: Search? = null
    private var searchEditor: Editor? = null
    private var searchRow: SearchRow? = null
    private var results: FrameLayout? = null
    private var emojiResults: EmojiPanel? = null
    private var clipResults: ClipboardPanel? = null
    private var bottomInset = 0
    /** The panel (emoji or clipboard) whose search the keys type into, over its results (#281) */
    private var searching: Panel? = null
    private lateinit var content: KeysFrame
    private var views = false
    /** Incremented when an input session starts or ends so late async LM callbacks cannot touch a new/closed field. */
    private var inputSession = 0
    private var inputShown = false

    private var lang = ENGLISH
    private var page = Page.LETTERS
    private var kind = FieldKind.of(null)
    private var katakana = false
    private var shown = Panel.NONE
    private var expanded = false
    private var state: NativeState? = null
    /** Monotonic generation of [state] so superseded lazy-expansion requests re-fire cleanly. */
    private var stateGen = 0
    /** Full 128-candidate list fetched lazily on scroll or grid expand for [extraCandidatesGen]. */
    private var extraCandidatesGen = -1
    private var extraCandidates: NativeCandidatePage? = null
    private var loadingMoreGen = -1
    /** Pending debounced CJK context sync after non-composing Backspace repeat. */
    private var pendingDeleteCjkSync = false
    private val deferredCjkSync = Runnable {
        if (pendingDeleteCjkSync) {
            pendingDeleteCjkSync = false
            syncCjkContext()
        }
    }
    /** Multi-tap ABC fallback mode on the 9-key English keyboard (#739). */
    private var t9MultiTap = false
    private val multiTap = NineKeyMultiTap()
    /** Incremented on every multi-tap reset so replayed keys after a cursor move never backspace. */
    private var multiTapGen = 0
    /** Engine-thread uppercase flag for the active ABC multi-tap cycle (resolved against engineText). */
    private var engineMultiTapUpper = false

    private fun isChinese(l: Int = lang) = l == CHINESE || l == WUBI

    private fun resetMultiTap() {
        multiTap.reset()
        multiTapGen++
    }

    /** Desired 9-key modes from current prefs and field (applied in [refresh] when [waiting] is idle). */
    private fun wantsEnglishNineKey() = lang == ENGLISH && kind.pad == null && kind.field != NativeCore.FIELD_PASSWORD &&
        Prefs[Prefs.ENGLISH_LAYOUT] == Prefs.LAYOUT_9KEY

    private fun wantsChineseNineKey() = lang == CHINESE && kind.pad == null && !kind.plainLatin &&
        Prefs[Prefs.CHINESE_LAYOUT] == Prefs.LAYOUT_9KEY

    /** Currently applied 9-key modes, kept in sync with the visible keyboard page and core's [NativeCore.setKeys] (#739). */
    private var englishNineKey = false
    private var chineseNineKey = false
    /** Whether a deferred [refresh] has been queued behind [waiting] to apply a live layout change. */
    private var layoutRefreshQueued = false

    private val incognito get() = prefs.getBoolean("incognito", false)
    /** The action bar stays open, or closed, from one field to the next */
    private var barOpen: Boolean
        get() = prefs.getBoolean("action_bar", false)
        set(value) = prefs.edit().putBoolean("action_bar", value).apply()
    /** Modes are kept per orientation */
    private val orientation get() = if (resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE) "land" else "port"
    private var mode: Mode
        get() = Mode.entries.firstOrNull { it.name == prefs.getString("mode_$orientation", null) } ?: Mode.STANDARD
        set(value) = prefs.edit().putString("mode_$orientation", value.name).apply()
    /** The keys' height; the floating keyboard has its own, as today's */
    private val heightKey get() = if (mode == Mode.FLOATING) "floating_height_$orientation" else "height_$orientation"
    private var heightScale: Float
        get() = prefs.getFloat(heightKey, 1f)
        set(value) = prefs.edit().putFloat(heightKey, value).apply()
    private val refreshClip = Runnable { refresh() }
    /** When core stops holding 中文's or 日本語's list shown for the model's, the base list shows if that hasn't come (#711) */
    private val listWaitOver = Runnable {
        if (!inputShown) return@Runnable
        when (lang) {
            CHINESE -> NativeCore.onChineseReady?.run()
            JAPANESE -> NativeCore.onJapaneseReady?.run()
        }
    }
    /** Keyboard Modes shows the height in place of the modes (Resize Keyboard) */
    private var resizing = false
    /** What the last shown result was typing; keys still on the engine thread may have changed it. */
    private val composing get() = state?.preedit?.isNotEmpty() == true
    // What the engine has typed after its last call, and the text before it: read and written on the engine
    // thread only, so a key decides by what the keys before it typed, shown or not.
    private val engineText = EngineText()
    private val engineComposing get() = engineText.composing
    private fun NativeState.recorded() = also { engineText.record(it) }
    // English keys posted and not yet run on the engine thread
    private val englishKeysAhead = java.util.concurrent.atomic.AtomicInteger()
    // English's options and personal words as last sent to core/ (the engine thread's)
    private var englishOptionsSent: Any? = null
    @Volatile private var personalWordsDirty = true
    private var personalWordsObserver: ContentObserver? = null
    private var settingsChangedReceiver: android.content.BroadcastReceiver? = null
    private var personalWordsCached: List<dev.sebb.sebtype.data.PersonalWord> = emptyList()
    /** The emoji English's word names, and its index in the bar (-1: none) */
    private var emojiShown = ""
    private var emojiAt = -1
    /** The list [emojiShown] was named with */
    private var emojiFor: List<String>? = null
    private var keysSent: Int? = null
    /** Whether core/ currently has KEYS_NINE_KEY enabled (avoids poking idle Mozc on QWERTY). */
    private var nineKeySent = false

    /** English's results and the keys they are for (#280) */
    private val keys = Keys()

    /** Whether an English result asked for at [asked] may write to the field ([Keys], #280). */
    private fun fresh(asked: Keys.Asked) = lang != ENGLISH || keys.fresh(asked)

    /**
     * [work] on the engine thread, then [show] with its result unless that is stale ([fresh]); then [key], the
     * key it is for, is done.
     */
    private fun <T> post(work: NativeCore.() -> T, key: Keys.Key? = null, show: (T) -> Unit) {
        val asked = keys.ask()
        NativeCore.post(work) {
            if (fresh(asked)) show(it)
            key?.done()
        }
    }

    override fun onCreate() {
        super.onCreate()
        Engines.configure(this)
        Engines.setUpChineseAhead(this)
        Engines.onChange = {
            if (views && inputShown) {
                chineseContextIfMissed()
                wubiContextIfMissed()
            }
            // After the field's text: the keys that waited were typed after it (#351)
            waiting.drain()
            if (views) refresh()
        }
        Engines.onJapanesePrepared = {
            if (views && inputShown) japaneseContextIfMissed()
        }
        // From English's worker: the model's strip for the word being typed (#310), or next words for the
        // text so far. In 26-key QWERTY the word's letters are in the field already; in 9-key T9 the LM's
        // re-ranking may change the top candidate shown in the preedit (#739).
        NativeCore.onEnglishReady = Runnable {
            if (!inputShown || lang != ENGLISH) return@Runnable
            val session = inputSession
            post({ state().recorded() }) {
                if (inputShown && session == inputSession && views && lang == ENGLISH)
                    show(it, applyText = it.preedit.isEmpty() || (englishNineKey && it.preedit != state?.preedit))
            }
        }
        // From 中文's model (#264): its order and candidates for what is typed, or next words after a commit.
        // PinyinEngine's list showed already; only the list changes. A callback can come after it stopped (idle,
        // a reinstall): chineseState() then gives null and, unlike state(), doesn't start it again.
        NativeCore.onChineseReady = Runnable {
            if (!inputShown || lang != CHINESE) return@Runnable
            val session = inputSession
            post({ chineseState() }) {
                if (it != null && inputShown && session == inputSession && views && lang == CHINESE) {
                    show(it, applyText = false)
                }
            }
        }
        // From 日本語's model (#565): its reranking, beam candidates, or next words after a commit.
        NativeCore.onJapaneseReady = Runnable {
            if (!inputShown || lang != JAPANESE) return@Runnable
            val session = inputSession
            post({ japaneseState() }) {
                if (it != null && inputShown && session == inputSession && views && lang == JAPANESE) {
                    show(it, applyText = false)
                }
            }
        }
        // A fresh install starts in English (#35).
        lang = onLanguage(prefs.getInt("language", ENGLISH), Engines.languages())
        texts.language = lang
        Emoji.onLoaded = {
            if (views && inputShown && lang == ENGLISH && composing && Prefs[Prefs.EMOJI_SUGGESTIONS]) {
                emojiFor = null
                refresh()
            }
        }
        clipboard.onChange = { if (views) refresh() }
        clipboard.start()
        try {
            val obs = object : ContentObserver(Handler(Looper.getMainLooper())) {
                override fun onChange(selfChange: Boolean) { personalWordsDirty = true }
            }
            contentResolver.registerContentObserver(UserDictionary.Words.CONTENT_URI, true, obs)
            personalWordsObserver = obs
        } catch (_: Exception) {
            // Fall back to querying UserDictionary on each open if observer registration is disallowed.
        }
        val receiver = object : android.content.BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                onSettingsChangedFromSettingsProcess()
            }
        }
        val filter = android.content.IntentFilter(SettingsIpc.ACTION_SETTINGS_CHANGED)
        androidx.core.content.ContextCompat.registerReceiver(
            this,
            receiver,
            filter,
            androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        settingsChangedReceiver = receiver
    }

    private fun onSettingsChangedFromSettingsProcess() {
        personalWordsDirty = true
        Prefs.refreshNow(this) {
            val on = onLanguage(lang, Engines.languages())
            if (on != lang) {
                Engines.inUse(lang, false)
                lang = on
                texts.language = lang
                prefs.edit().putInt("language", lang).commit()
            }
            if (views) {
                keyboard.haptics = Prefs[Prefs.VIBRATE]
                keyboard.sounds = Prefs[Prefs.SOUND]
                keyboard.previews = Prefs[Prefs.KEY_POPUP]
                keyboard.longPressMs = Prefs[Prefs.LONG_PRESS_MS].toLong()
                keyboard.hints = Prefs[Prefs.SHOW_HINTS]
                keyboard.strength = Prefs[Prefs.VIBRATE_STRENGTH]
                englishOptions()
                if (inputShown) {
                    val field = field()
                    val learning = kind.learns && !incognito
                    val (scope, namedScope) = activeScope()
                    NativeCore.post {
                        setField(field, learning)
                        setScope(scope, namedScope)
                    }
                    if (prefs.getBoolean("open_modes", false)) {
                        prefs.edit().putBoolean("open_modes", false).apply()
                        shown = Panel.MODES
                    }
                    applyMode()
                    refresh()
                }
            }
        }
    }

    override fun onDestroy() {
        settingsChangedReceiver?.let {
            runCatching { unregisterReceiver(it) }
            settingsChangedReceiver = null
        }
        cancelDeleteCjkSync()
        personalWordsObserver?.let {
            runCatching { contentResolver.unregisterContentObserver(it) }
            personalWordsObserver = null
        }
        Emoji.onLoaded = null
        if (views) keyboard.release()
        Engines.onChange = null
        Engines.onJapanesePrepared = null
        NativeCore.onEnglishReady = null
        NativeCore.onChineseReady = null
        NativeCore.onJapaneseReady = null
        Engines.saveChinese(this)
        Engines.saveWubi(this)
        Engines.saveJapanese()
        Engines.saveEnglish()
        waiting.cancel()
        waiting.destroy()
        keys.forget()
        keys.destroy()
        multiTap.destroy()
        NativeCore.post { engineText.destroy() }
        clipboard.stop()
        super.onDestroy()
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (!inputShown && level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) {
            Emoji.trimMemory()
            emoji?.trimMemory()
            emojiResults?.trimMemory()
            if (views) keyboard.trimKeyCache()
            NativeCore.post { trimMemory() }
        }
    }

    private fun ensureGrid(): CandidateGrid = grid ?: CandidateGrid(this) { index, text -> onCandidate(index, text) }.also {
        it.visibility = View.GONE
        content.addView(it, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        grid = it
    }

    private fun ensureActions(): ActionsPanel = actions ?: ActionsPanel(this, texts, this).also {
        it.visibility = View.GONE
        content.addView(it, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        actions = it
    }

    private fun ensureEmoji(): EmojiPanel = emoji ?: EmojiPanel(this, texts, this).also {
        it.visibility = View.GONE
        content.addView(it, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        emoji = it
    }

    private fun ensureClips(): ClipboardPanel = clips ?: ClipboardPanel(this, texts, clipboard) { onPasteClip(it) }.also {
        it.visibility = View.GONE
        content.addView(it, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        clips = it
    }

    private fun ensureModes(): ModesPanel = modes ?: ModesPanel(this, texts, this).also {
        it.visibility = View.GONE
        val idx = panel.indexOfChild(content)
        panel.addView(it, idx, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        modes = it
    }

    private fun ensureFrame(): ResizeFrame = frame ?: ResizeFrame(this, texts, this).also {
        it.visibility = View.GONE
        val lp = FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT).apply { bottomMargin = bottomInset }
        body.addView(it, lp)
        frame = it
    }

    private fun ensureSearch() {
        if (search != null) return
        val er = EmojiPanel(this, texts, this, results = true).apply { visibility = View.GONE }
        val cr = ClipboardPanel(this, texts, clipboard, results = true) { onPasteClip(it) }.apply { visibility = View.GONE }
        val sr = SearchRow(this, texts) { endSearch() }.apply { visibility = View.GONE }
        val s = Search(root) { onSearchText(it) }
        val se = Editor(this, s.connection)
        val res = FrameLayout(this).apply {
            visibility = View.GONE
            addView(er, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
            addView(cr, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        }
        val barIdx = panel.indexOfChild(barFrame)
        panel.addView(sr, barIdx, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        panel.addView(res, barIdx + 1, LinearLayout.LayoutParams(MATCH_PARENT, 0))
        emojiResults = er
        clipResults = cr
        searchRow = sr
        search = s
        searchEditor = se
        results = res
    }

    override fun onCreateInputView(): View {
        grid = null; actions = null; emoji = null; clips = null; modes = null; frame = null
        search = null; searchEditor = null; searchRow = null; results = null; emojiResults = null; clipResults = null
        root = FrameLayout(this)
        val popups = PopupLayer(this)
        strip = PreeditStrip(this)
        panel = ClothPanel(this)
        handle = DragHandle(this, texts, ::onDrag) { saveFloating() }
        actionRow = ActionRow(this, texts, this)
        bar = CandidateBar(this, texts, this)
        bar.onShownCountChanged = { from -> if (expanded) grid?.setFrom(from) }
        autofill = AutofillStrip(this)
        keyboard = KeyboardView(this, popups, this)
        nineKeySidebar = NineKeySidebar(this) { index, text, syllableMode -> onSidebarSelect(index, text, syllableMode) }.apply { visibility = View.GONE }
        keyboard.onSidebarBounds = { rect ->
            val left = rect.left
            val top = rect.top
            val w = rect.width().coerceAtLeast(0)
            val h = rect.height().coerceAtLeast(0)
            nineKeySidebar.post {
                val lp = nineKeySidebar.layoutParams as FrameLayout.LayoutParams
                if (lp.width != w || lp.height != h || lp.leftMargin != left || lp.topMargin != top) {
                    lp.width = w
                    lp.height = h
                    lp.leftMargin = left
                    lp.topMargin = top
                    nineKeySidebar.layoutParams = lp
                }
            }
        }
        keyboardBox = FrameLayout(this)
        keyboardBox.addView(keyboard, FrameLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        keyboardBox.addView(nineKeySidebar, FrameLayout.LayoutParams(0, 0, android.view.Gravity.TOP or android.view.Gravity.START))
        side = SideStrip(this, texts, { onSwapSide() }) { onMode(Mode.STANDARD) }
        keysRow = LinearLayout(this)
        keysRow.addView(keyboardBox, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        keysRow.addView(side, LinearLayout.LayoutParams(0, MATCH_PARENT, 0f))
        content = KeysFrame(this)
        content.addView(keysRow, FrameLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        barFrame = FrameLayout(this)
        barFrame.addView(bar, FrameLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        barFrame.addView(autofill, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        panel.addView(handle, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        panel.addView(actionRow, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        panel.addView(barFrame, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        panel.addView(content, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        stack = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        stack.addView(strip, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        // Floating mode's resize frame over the whole keyboard (inflated lazily on resize)
        body = FrameLayout(this)
        body.addView(panel, FrameLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        stack.addView(body, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        root.addView(stack, FrameLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT, android.view.Gravity.BOTTOM))
        root.addView(popups, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        // A resized window, or a keyboard grown taller, moves the floating keyboard to its share of the room.
        for (v in listOf(root, stack)) v.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> placeFloating() }
        // The keys stay clear of the navigation bar the window reaches under. With gesture navigation the
        // keyboard's own bar (back and the keyboard switcher) is taller than the gesture area the
        // navigation-bar inset gives: it is the tappable part. Whether the bar shows or not, as Android's
        // own keyboard window does (#472): the system shows the bar whenever a keyboard is up, but insets
        // taken while it was still hidden (an app in full screen, the keyboard on its way up) left the
        // bottom row under it.
        ViewCompat.setOnApplyWindowInsetsListener(panel) { v, insets ->
            val bottom = maxOf(insets.getInsetsIgnoringVisibility(WindowInsetsCompat.Type.navigationBars()).bottom,
                insets.getInsetsIgnoringVisibility(WindowInsetsCompat.Type.tappableElement()).bottom)
            bottomInset = bottom
            v.setPadding(0, 0, 0, bottom)
            // The resize frame's corner stays above it, out of the system's gesture area.
            frame?.let { (it.layoutParams as FrameLayout.LayoutParams).bottomMargin = bottom }
            insets
        }
        // The system's back and keyboard-switch buttons under the keys: dark, on the light cloth
        window.window?.let { WindowCompat.getInsetsController(it, it.decorView).isAppearanceLightNavigationBars = true }
        views = true
        return root
    }

    override fun onEvaluateFullscreenMode() = false

    /**
     * The app sees the keyboard from the bar down; the floating pinyin above it lets touches through. A
     * floating keyboard takes no room from the app: only its own touches are its.
     */
    override fun onComputeInsets(outInsets: Insets) {
        super.onComputeInsets(outInsets)
        if (!views || !panel.isShown) return
        val at = IntArray(2).also { panel.getLocationInWindow(it) }
        val top = if (mode == Mode.FLOATING) root.height else at[1]
        outInsets.contentTopInsets = top
        outInsets.visibleTopInsets = top
        outInsets.touchableInsets = Insets.TOUCHABLE_INSETS_REGION
        outInsets.touchableRegion.set(Rect(at[0], at[1], at[0] + panel.width, at[1] + panel.height))
    }

    override fun onStartInput(info: EditorInfo, restarting: Boolean) {
        super.onStartInput(info, restarting)
        val wasComposing = composing
        inputSession++
        deferredContext.reset(inputSession)
        cancelDeleteCjkSync()
        if (views) bar.removeCallbacks(listWaitOver)
        // A search ends with its field.
        searching = null
        editor = fieldEditor
        kind = FieldKind.of(info)
        editor.start(info, kind)
        val (scope, namedScope) = activeScope(info)
        NativeCore.post {
            if (wasComposing && !restarting) clear().recorded()
            setScope(scope, namedScope)
        }
        keys.forget()
        waiting.cancel()
        layoutRefreshQueued = false
        resetMultiTap()
        state = null
        stateGen++
        extraCandidatesGen = -1
        extraCandidates = null
        loadingMoreGen = -1
        if (views && !restarting) strip.preedit = ""
    }

    override fun onStartInputView(info: EditorInfo, restarting: Boolean) {
        super.onStartInputView(info, restarting)
        inputShown = true
        // The window's insets again for a view the window already had: one dispatched before the view
        // came into the window never reaches it, and an unchanged inset isn't dispatched again (#472).
        ViewCompat.requestApplyInsets(root)
        resetMultiTap()
        if (!restarting) {
            page = Page.LETTERS
            shown = Panel.NONE
            expanded = false
            t9MultiTap = false
            keyboard.setShift(KeyboardView.Shift.OFF) // Caps Lock ends with its field, as today's does
            // A held key or 🌐 list ends with its field, also when the page stays (setPage then keeps them). The same
            // field restarted keeps them: a spurious restartInput mustn't end the finger's gesture.
            keyboard.cancelTouches()
        }
        // Turned off in the settings while this process lived: the next field opens in one that is on (#526)
        val on = onLanguage(lang, Engines.languages())
        if (on != lang) {
            Engines.inUse(lang, false)
            lang = on
            texts.language = lang
            prefs.edit().putInt("language", lang).commit()
        }
        enterLanguage()
        keyboard.enter = kind.enter
        keyboard.haptics = Prefs[Prefs.VIBRATE]
        keyboard.sounds = Prefs[Prefs.SOUND]
        keyboard.previews = Prefs[Prefs.KEY_POPUP]
        keyboard.longPressMs = Prefs[Prefs.LONG_PRESS_MS].toLong()
        keyboard.hints = Prefs[Prefs.SHOW_HINTS]
        keyboard.strength = Prefs[Prefs.VIBRATE_STRENGTH]
        englishOptions()
        // Settings' Size and position opened a field to show the keyboard in its Keyboard Modes
        if (prefs.getBoolean("open_modes", false)) {
            prefs.edit().putBoolean("open_modes", false).apply()
            shown = Panel.MODES
        }
        applyMode()
        refresh()
        autoShift()
        Sync.onKeyboardShown(this)
    }

    override fun onFinishInputView(finishingInput: Boolean) {
        super.onFinishInputView(finishingInput)
        inputShown = false
        cancelDeleteCjkSync()
        if (views) {
            bar.removeCallbacks(listWaitOver)
            autofill.clear()
            keyboard.cancelTouches() // a held key or TalkBack's 🌐 list doesn't outlive the keyboard
        }
        waiting.cancel()
        layoutRefreshQueued = false
        resetMultiTap()
        Engines.inUse(lang, false)
        Engines.saveChinese(this)
        Engines.saveWubi(this)
        Engines.saveJapanese()
        Sync.onKeyboardHidden(this)
        Engines.saveEnglish()
    }

    override fun onFinishInput() {
        super.onFinishInput()
        inputSession++
        deferredContext.reset(inputSession)
        cancelDeleteCjkSync()
        if (views) bar.removeCallbacks(listWaitOver)
        resetMultiTap()
        NativeCore.drain() // the results still to come land in this field
        keys.forget()
        waiting.cancel()
        layoutRefreshQueued = false
        if (composing) NativeCore.post { clear().recorded() }
        NativeCore.post { setScope("", false) }
        editor.finishComposing()
        state = null
        stateGen++
        extraCandidatesGen = -1
        extraCandidates = null
        loadingMoreGen = -1
        if (views) strip.preedit = ""
    }

    override fun onUpdateSelection(oldSelStart: Int, oldSelEnd: Int, newSelStart: Int, newSelEnd: Int,
                                   candidatesStart: Int, candidatesEnd: Int) {
        super.onUpdateSelection(oldSelStart, oldSelEnd, newSelStart, newSelEnd, candidatesStart, candidatesEnd)
        val external = fieldEditor.selectionChanged(newSelStart, newSelEnd, candidatesStart, candidatesEnd)
        // The keys type into a search: what they typed isn't in the field.
        if (searching != null) return
        if (external || editor.movedInside >= 0) resetMultiTap()
        // The user moved the cursor away: what was being typed stays as it is in the field.
        // In 9-key T9, moving the cursor inside the composing word also finishes the composition so Backspace
        // edits at the new cursor position instead of popping the last T9 tap (#739).
        val finishT9Inside = !external && englishNineKey && composing && editor.movedInside >= 0
        if ((external && composing) || finishT9Inside) {
            editor.finishComposing()
            post({ clear().recorded() }) { show(it, applyText = false) }
        }
        // 日本語's undo is for Mozc's commit where the cursor was: it goes with the move (#379). In turn, after the keys
        // waiting; one typed since has ended it already.
        else if (external && lang == JAPANESE) waiting.run {
            if (lang == JAPANESE) NativeCore.post { if (!engineComposing) clear().recorded() }
        }
        // English reads the words around the cursor for its corrections and next words, and reopens the word
        // the cursor went into; a move inside the word being typed moves its cursor.
        if (lang == CHINESE && toEngine && external) chineseContext()
        if (lang == WUBI && toEngine && external) wubiContext()
        if (lang == JAPANESE && toEngine && external) japaneseContext()
        if (lang == ENGLISH && toEngine) {
            if (external || finishT9Inside) englishContext()
            else if (editor.movedInside >= 0) {
                val preedit = state?.preedit.orEmpty()
                val chars = preedit.codePointCount(0, minOf(editor.movedInside, preedit.length))
                post({ moveCursor(chars).recorded() }) { show(it, applyText = false) }
            }
        }
        if (views) autoShift()
    }

    /**
     * The field's text around the cursor for the engines' context; none in a password field, where the core
     * predicts nothing, so a password never sits in its memory. Incognito and no-learn fields keep it on
     * purpose, in English and 中文 alike: the models predict from what is on screen and learn nothing there.
     */
    private fun aroundForEngine() =
        if (kind.field == NativeCore.FIELD_PASSWORD) Editor.Around("", "", false)
        else editor.around(needPosition = lang == ENGLISH)

    /**
     * English reads the text around the cursor again, after it changed other than by its keys: the results
     * asked for before are dropped, and the keys they were for follow the read ([Keys.reread]).
     */
    private fun englishContext(clearPendingTurn: Boolean = false): Unit = keys.reread {
        val session = inputSession
        val around = aroundForEngine()
        val selection = englishContextSelection(around, editor.selStart, editor.selEnd)
        post({
            if (clearPendingTurn && !engineComposing) {
                key(NativeCore.XK_Delete, 0)
            }
            if (!around.blind) {
                // No word reopened where it couldn't be placed (#280): as with a selection, the engine reopens none,
                // except on readable fallback editors cleared to empty cursor (0, 0) so Core flushes pending_turn.
                setContext(around.before, around.after, selection)
                engineText.read(around.before)
            }
            state().recorded()
        }) {
            if (session != inputSession) return@post
            // The app changed the text since, with its update still to come
            show(it)
        }
    }

    // Fields entered while 中文 / 五笔 / 日本語 wasn't ready (initial setup or restart after idle stop)
    // track deferred context delivery per session/epoch so stale callbacks cannot clear a newer field.
    private val deferredContext = DeferredContextState()

    /**
     * 中文's model reads the text before the cursor for its next words and its ranking, after it changed other
     * than by what 中文 committed. Only a running Rime is told: asking a stopped one would start it (#351),
     * and it reads the text when the field is entered next.
     */
    private fun chineseContext(
        allowFlushTurn: Boolean = true,
        clearPendingTurn: Boolean = false,
        clearMissed: Boolean = false,
    ) {
        val session = inputSession
        val epoch = deferredContext.currentEpoch()
        val around = aroundForEngine()
        if (around.blind) {
            if (clearPendingTurn) {
                post({
                    if (!running(CHINESE)) return@post null
                    if (!engineComposing) key(NativeCore.XK_Delete, 0)
                    null
                }) {}
            }
            if (clearMissed) deferredContext.markDelivered(session, epoch, CHINESE, lang)
            return
        }
        post({
            if (!running(CHINESE)) return@post null
            // On delete / direct-edit paths, never let an empty field flush deleted or unsent text
            // from Core::pendingTurn_ into RecentContext as if it had been sent (#815).
            if ((clearPendingTurn || (!allowFlushTurn && around.before.isEmpty())) && !engineComposing) {
                key(NativeCore.XK_Delete, 0)
            }
            setContext(around.before, around.after, around.hasSelection)
            state()
        }) {
            if (session != inputSession || epoch != deferredContext.currentEpoch()) return@post
            if (it != null) {
                deferredContext.markDelivered(session, epoch, CHINESE, this.lang)
                show(it, applyText = false)
            }
        }
    }

    /**
     * 中文 is ready now in a field entered before it was: Rime gets the field's text as it is now, ahead of
     * anything else sent to it (the strip's refresh, the next key), so the model ranks and predicts from it.
     * Non-starting: deferred flag stays true if 中文 is not running yet (e.g. idle-stopped).
     */
    private fun chineseContextIfMissed() {
        if (!deferredContext.needs(inputSession, CHINESE) || lang != CHINESE || !toEngine) return
        chineseContext(clearMissed = true)
    }

    /**
     * Delivers missed context unconditionally right before a key that is about to wake/use 中文
     * (matching [deferredContext] for 日本語 in [type]), so an idle-stopped engine receives context ahead of the key.
     */
    private fun chineseContextBeforeKey() {
        if (lang != CHINESE || !toEngine || !deferredContext.consumeBeforeKey(inputSession, CHINESE)) return
        val around = aroundForEngine()
        if (around.blind) return
        NativeCore.post { setContext(around.before, around.after, around.hasSelection) }
    }

    private fun wubiContext(
        allowFlushTurn: Boolean = true,
        clearPendingTurn: Boolean = false,
        clearMissed: Boolean = false,
    ) {
        val session = inputSession
        val epoch = deferredContext.currentEpoch()
        val around = aroundForEngine()
        if (around.blind) {
            if (clearPendingTurn) {
                post({
                    if (!running(WUBI)) return@post null
                    if (!engineComposing) key(NativeCore.XK_Delete, 0)
                    null
                }) {}
            }
            if (clearMissed) deferredContext.markDelivered(session, epoch, WUBI, lang)
            return
        }
        post({
            if (!running(WUBI)) return@post null
            if ((clearPendingTurn || (!allowFlushTurn && around.before.isEmpty())) && !engineComposing) {
                key(NativeCore.XK_Delete, 0)
            }
            setContext(around.before, around.after, around.hasSelection)
            state()
        }) {
            if (session != inputSession || epoch != deferredContext.currentEpoch()) return@post
            if (it != null) {
                deferredContext.markDelivered(session, epoch, WUBI, this.lang)
                show(it, applyText = false)
            }
        }
    }

    private fun wubiContextIfMissed() {
        if (!deferredContext.needs(inputSession, WUBI) || lang != WUBI || !toEngine) return
        wubiContext(clearMissed = true)
    }

    private fun wubiContextBeforeKey() {
        if (lang != WUBI || !toEngine || !deferredContext.consumeBeforeKey(inputSession, WUBI)) return
        val around = aroundForEngine()
        if (around.blind) return
        NativeCore.post { setContext(around.before, around.after, around.hasSelection) }
    }

    /**
     * 日本語's model reads the text before the cursor for its next words and its ranking, after it changed other
     * than by what 日本語 committed. Only a running engine is told: asking a stopped one would start it on the
     * keys' thread instead of [Engines.prepareJapanese]'s background thread.
     */
    private fun japaneseContext(
        allowFlushTurn: Boolean = true,
        clearPendingTurn: Boolean = false,
        clearMissed: Boolean = false,
    ) {
        val session = inputSession
        val epoch = deferredContext.currentEpoch()
        val around = aroundForEngine()
        if (around.blind) {
            if (clearPendingTurn) {
                post({
                    if (!running(JAPANESE)) return@post null
                    if (!engineComposing) key(NativeCore.XK_Delete, 0)
                    null
                }) {}
            }
            if (clearMissed) deferredContext.markDelivered(session, epoch, JAPANESE, lang)
            return
        }
        post({
            if (!running(JAPANESE)) return@post null
            // On delete / direct-edit paths, never let an empty field flush deleted or unsent text
            // from Core::pendingTurn_ into RecentContext as if it had been sent (#815).
            if ((clearPendingTurn || (!allowFlushTurn && around.before.isEmpty())) && !engineComposing) {
                key(NativeCore.XK_Delete, 0)
            }
            setContext(around.before, around.after, around.hasSelection)
            state()
        }) {
            if (session != inputSession || epoch != deferredContext.currentEpoch()) return@post
            if (it != null) {
                deferredContext.markDelivered(session, epoch, JAPANESE, this.lang)
                show(it, applyText = false)
            }
        }
    }

    private fun japaneseContextIfMissed() {
        if (!deferredContext.needs(inputSession, JAPANESE) || lang != JAPANESE || !toEngine) return
        japaneseContext(clearMissed = true)
    }

    /**
     * Refreshes 中文 / 日本語 context after direct field mutations (non-composing Backspace, emoji,
     * long-press punctuation, clipboard paste, cursor/delete swipes) whose [Editor.expect] causes
     * [onUpdateSelection] to treat them as internal rather than external edits. Never flushes
     * [Core::pendingTurn_] into RecentContext on empty-field delete/move paths (#815).
     */
    private fun syncCjkContext(clearPendingTurn: Boolean = false) {
        cancelDeleteCjkSync()
        if (!toEngine) return
        when (lang) {
            CHINESE -> chineseContext(allowFlushTurn = false, clearPendingTurn = clearPendingTurn)
            WUBI -> wubiContext(allowFlushTurn = false, clearPendingTurn = clearPendingTurn)
            JAPANESE -> japaneseContext(allowFlushTurn = false, clearPendingTurn = clearPendingTurn)
        }
    }

    private fun scheduleDeleteCjkSync() {
        if (!views || !toEngine || (lang != CHINESE && lang != WUBI && lang != JAPANESE)) return
        // Clear pre-delete next-word predictions immediately so a tap within the debounce window cannot
        // commit a stale prediction for deleted text.
        if (!composing && state?.candidates?.isNotEmpty() == true) {
            state = null
            stateGen++
            extraCandidatesGen = -1
            extraCandidates = null
            loadingMoreGen = -1
            refresh()
        }
        pendingDeleteCjkSync = true
        bar.removeCallbacks(deferredCjkSync)
        bar.postDelayed(deferredCjkSync, DELETE_CJK_SYNC_DEBOUNCE_MS)
    }

    private fun cancelDeleteCjkSync() {
        pendingDeleteCjkSync = false
        if (views) bar.removeCallbacks(deferredCjkSync)
    }

    private fun flushDeleteCjkSync() {
        if (pendingDeleteCjkSync) {
            cancelDeleteCjkSync()
            syncCjkContext()
        }
    }

    /** RAM-only per-app context scope for [NativeCore.setScope]; cleared on password, incognito, search, or unnamed fields. */
    private fun activeScope(info: EditorInfo? = currentInputEditorInfo): Pair<String, Boolean> {
        if (searching != null) return "" to false
        val learningAllowed = kind.learns && !incognito
        return resolveAppScope(info?.packageName, field(), incognito, learningAllowed)
    }

    /**
     * Settings' English options and the personal dictionary's English words (Android's user dictionary,
     * read on the engine thread): core/ makes its dictionary of them again only when they changed.
     */
    private fun englishOptions() {
        val autocorrect = Prefs[Prefs.AUTOCORRECT]
        val period = Prefs[Prefs.DOUBLE_SPACE_PERIOD]
        val app = applicationContext
        if (Prefs[Prefs.EMOJI_SUGGESTIONS]) Emoji.warmUp(app)
        val hasObserver = personalWordsObserver != null
        NativeCore.post {
            if (!hasObserver || personalWordsDirty) {
                personalWordsDirty = false
                personalWordsCached = PersonalWords.all(app).filter { it.locale == null || it.locale.startsWith("en") }
            }
            val words = personalWordsCached
            val options = Triple(autocorrect, period, words)
            if (options != englishOptionsSent) {
                englishOptionsSent = options
                setEnglishOptions(autocorrect, period, words.map { it.word }.toTypedArray(), words.map { it.frequency }.toIntArray(),
                    words.map { it.shortcut }.toTypedArray())
            }
        }
    }

    /** The current language for this field: core/'s engine, its field kind, the keys. */
    private fun enterLanguage() {
        val session = inputSession
        val lang = lang
        val field = field()
        val learning = kind.learns && !incognito
        val (scope, namedScope) = activeScope()
        // English reads the words around the cursor for its corrections and next words, and reopens the word
        // the cursor is at. Its edits are checked against the field first (#280).
        editor.checked = lang == ENGLISH
        val around = aroundForEngine()
        val before = if (lang == ENGLISH && toEngine && !around.blind) around.before else null
        val englishSelection = englishContextSelection(around, editor.selStart, editor.selEnd)
        // 中文's, 五笔's and 日本語's models read it too, from a running engine only: asking a stopped one would start it here (#351).
        val chineseBefore = if (lang == CHINESE && toEngine && !around.blind) around.before else null
        val wubiBefore = if (lang == WUBI && toEngine && !around.blind) around.before else null
        val japaneseBefore = if (lang == JAPANESE && toEngine && !around.blind) around.before else null
        // Unlike 日本語, toEngine is false while Engines.chinese != READY; keep this true on non-pad fields so
        // Engines.onChange delivers context once setup finishes, and clear it only once running(CHINESE) gets it.
        val epoch = deferredContext.enter(session, lang, nonPad = kind.pad == null, toEngine = toEngine)
        post({
            clear()
            selectLanguage(lang)
            setField(field, learning)
            setScope(scope, namedScope)
            // Nothing typed in the new field: the next letter's capital reads no word left from the last one
            engineText.enter(before.orEmpty())
            before?.let { setContext(it, around.after, englishSelection) }
            var zhContextSent = false
            if (chineseBefore != null && running(CHINESE)) {
                setContext(chineseBefore, around.after, around.hasSelection)
                zhContextSent = true
            }
            var wbContextSent = false
            if (wubiBefore != null && running(WUBI)) {
                setContext(wubiBefore, around.after, around.hasSelection)
                wbContextSent = true
            }
            // A new field (or 日本語 again) starts on あ (#38). KanaKanjiEngine starts on あ by itself; asking a
            // stopped one would load it here, ahead of the keys.
            var jaContextSent = false
            if (lang == JAPANESE && running(JAPANESE)) {
                setAlternate(false)
                if (japaneseBefore != null) {
                    setContext(japaneseBefore, around.after, around.hasSelection)
                    jaContextSent = true
                }
            }
            // The word the cursor is at, reopened: it becomes the composing text
            Pair(
                before?.let { state().takeIf { it.recompose }?.recorded() },
                Triple(zhContextSent, wbContextSent, jaContextSent),
            )
        }) { (recomposed, sent) ->
            if (session != inputSession || epoch != deferredContext.currentEpoch()) return@post
            val (zhContextSent, wbContextSent, jaContextSent) = sent
            if (zhContextSent) deferredContext.markDelivered(session, epoch, CHINESE, this.lang)
            if (wbContextSent) deferredContext.markDelivered(session, epoch, WUBI, this.lang)
            if (jaContextSent) deferredContext.markDelivered(session, epoch, JAPANESE, this.lang)
            if (recomposed != null) show(recomposed)
        }
        keysSent = null
        Engines.inUse(lang, true)
        when (lang) {
            CHINESE -> Engines.prepareChinese(this)
            WUBI -> Engines.prepareWubi(this)
            JAPANESE -> {
                katakana = false
                // Words added elsewhere while 日本語 was stopped (Android's settings) reach it as it starts (#97).
                PersonalWords.refreshJapanese(this, starting = true)
                Engines.prepareJapanese(this)
            }
        }
        state = null
    }

    // --- Keys ---

    /** Keys go to core/ in 中文/五笔 (once set up) and 日本語, outside number and phone pads. */
    private val toEngine get() = kind.pad == null && when (lang) {
        CHINESE -> Engines.chinese == Engines.Chinese.READY
        WUBI -> Engines.wubi == Engines.Chinese.READY
        else -> true
    }

    /** The field as the language's engine treats it: English corrects nothing in URL and e-mail fields. */
    private fun field() = if (lang == ENGLISH) kind.englishField else kind.field

    /** Keys held back from the engine while 中文/五笔 starts or an edit waits for it, and the edits ([WaitingKeys], #351). */
    private val waiting = WaitingKeys(
        ready = { kind.pad != null || !chineseStarting },
        feed = { dispatch(it.code, it.text, it.x, it.y, it.userShift, it.timeMs, it.alternate) },
        fedForRime = { Log.w(Engines.TAG, "Fed $it keys that waited for Rime") },  // a count only, never typed text
    )

    private val chineseStarting get() =
        (lang == CHINESE && Engines.chinese == Engines.Chinese.PREPARING) ||
        (lang == WUBI && Engines.wubi == Engines.Chinese.PREPARING)

    override fun onKey(code: Code, text: String, x: Int, y: Int, alternate: Boolean) {
        val userShift = keyboard.typedWithUserShift
        val nowMs = android.os.SystemClock.uptimeMillis()
        if (waiting.hold(WaitingKeys.Key(code, text, x, y, userShift, nowMs, alternate), kind.pad == null && chineseStarting)) return refresh()
        dispatch(code, text, x, y, userShift, nowMs, alternate)
    }

    /** A key as tapped, now or when it stops waiting: [userShift], the user's Shift; [timeMs], tap uptime ms; [alternate], long-press popup pick. */
    private fun dispatch(code: Code, text: String, x: Int, y: Int, userShift: Boolean?, timeMs: Long, alternate: Boolean = false) {
        if (code != Code.DELETE && pendingDeleteCjkSync) flushDeleteCjkSync()
        if (lang == ENGLISH && toEngine && code in ENGLISH_KEYS) english(code, text, x, y, userShift, timeMs)
        else when (code) {
            Code.TEXT -> { resetMultiTap(); type(withoutEnglishShift(text, userShift), x, y, alternate) }
            Code.T9 -> {
                if (chineseNineKey && toEngine) {
                    resetMultiTap()
                    chineseNineKeyDigit(text)
                } else {
                    val targetEditor = editor
                    val upper = userShift == true || (userShift == null && keyboard.shift != KeyboardView.Shift.OFF)
                    val step = text.firstOrNull()?.let { multiTap.tap(it, upper, timeMs, target = targetEditor) }
                    if (step != null) {
                        if (step.replacePrevious) NativeCore.after { if (editor === targetEditor) editor.deleteBefore() }
                        commit(step.text)
                    }
                }
            }
            Code.T9_SEP -> {
                resetMultiTap()
                if (chineseNineKey && toEngine && text.isNotEmpty()) {
                    chineseContextBeforeKey()
                    val idleCp = text.codePointAt(0)
                    post({
                        if (engineComposing) key(NativeCore.charSym('1'.code), 0).recorded()
                        else key(NativeCore.charSym(idleCp), 0).recorded()
                    }) {
                        if (show(it, then = if (!it.taken) { { editor.commit(text) } } else null) && !it.taken) syncCjkContext()
                    }
                } else {
                    type(text)
                }
            }
            Code.T9_CLEAR -> {
                resetMultiTap()
                if (chineseNineKey && toEngine && text.isNotEmpty()) {
                    chineseContextBeforeKey()
                    val idleCp = text.codePointAt(0)
                    post({
                        if (engineComposing) clear().recorded()
                        else key(NativeCore.charSym(idleCp), 0).recorded()
                    }) {
                        if (show(it, then = if (!it.taken) { { editor.commit(text) } } else null) && !it.taken) syncCjkContext()
                    }
                } else {
                    type(text)
                }
            }
            Code.T9_MODE -> {
                if (field() != NativeCore.FIELD_TEXT) return
                t9MultiTap = !t9MultiTap
                resetMultiTap()
                refresh()
            }
            Code.SPACE -> { resetMultiTap(); whileComposing(NativeCore.charSym(' '.code)) { editor.commit(" "); syncCjkContext() } }
            Code.ENTER -> {
                resetMultiTap()
                whileComposing(NativeCore.XK_Return) {
                    editor.enter()
                    if (kind.enter == FieldKind.Enter.NEWLINE) syncCjkContext()
                }
            }
            Code.DELETE -> {
                resetMultiTap()
                if (toEngine) {
                    chineseContextIfMissed()
                    wubiContextIfMissed()
                    val curLang = lang
                    post({
                        if (engineComposing) key(NativeCore.XK_BackSpace, 0).recorded()
                        else {
                            // Feed idle BackSpace to Core::key so Core::pendingTurn_ pops the deleted char (#815).
                            if (running(curLang)) key(NativeCore.XK_BackSpace, 0)
                            null
                        }
                    }) {
                        if (it != null) show(it)
                        else {
                            editor.deleteBefore()
                            scheduleDeleteCjkSync()
                        }
                    }
                } else {
                    NativeCore.after { editor.deleteBefore() }
                }
            }
            Code.SYMBOLS -> { resetMultiTap(); setPage(if (page != Page.SYMBOLS) Page.SYMBOLS else Page.LETTERS) }
            Code.SYMBOLS2 -> { resetMultiTap(); setPage(Page.SYMBOLS2) }
            Code.DIGITS -> { resetMultiTap(); setPage(Page.DIGITS) }
            Code.LETTERS -> { resetMultiTap(); setPage(Page.LETTERS) }
            Code.GLOBE -> { resetMultiTap(); globe() }
            Code.KEYBOARDS -> onPickKeyboard()
            Code.SHIFT, Code.GAP -> {}
        }
        // By the field as the keys before left it: once their results have shown
        NativeCore.after {
            if (lang == ENGLISH && toEngine && NativeCore.idle) {
                if (editor.hasKnownModel()) {
                    autoShift()
                    // All shown: the field is what the engine thread's copy should be (less the word typed).
                    val before = editor.knownBefore(SHIFT_CONTEXT).dropLast(state?.preedit?.length ?: 0)
                    NativeCore.post { engineText.read(before) }
                } else {
                    val fetched = editor.textBeforeOrNull(SHIFT_CONTEXT)
                    autoShift(fetched)
                    if (fetched != null) {
                        val before = fetched.dropLast(state?.preedit?.length ?: 0)
                        NativeCore.post { engineText.read(before) }
                    }
                }
            } else {
                autoShift()
            }
        }
    }

    private fun chineseNineKeyDigit(text: String) {
        val cp = text.firstOrNull()?.code ?: return
        chineseContextBeforeKey()
        post({ key(NativeCore.charSym(cp), 0).recorded() }) {
            if (show(it, then = if (!it.taken) { { editor.commit(text) } } else null) && !it.taken) syncCjkContext()
        }
    }

    private fun onSidebarSelect(index: Int, text: String, syllableMode: Boolean) {
        if (syllableMode) {
            waiting.run {
                if (!chineseNineKey || page != Page.LETTERS || !toEngine) return@run
                post({ selectSyllablePrefix(index, text)?.recorded() }) { if (it != null) show(it) }
            }
            return
        }
        onKey(Code.TEXT, text, -1, -1, alternate = lang == CHINESE)
    }

    private fun type(text: String, x: Int = -1, y: Int = -1, alternate: Boolean = false) {
        if (!toEngine) return commit(text)
        // READY can reach this key before Engines.onChange does, or 中文/五笔 may be idle-stopped.
        chineseContextBeforeKey()
        wubiContextBeforeKey()
        if (lang == JAPANESE && deferredContext.consumeBeforeKey(inputSession, JAPANESE)) {
            val around = aroundForEngine()
            if (!around.blind) NativeCore.post { setContext(around.before, around.after, around.hasSelection) }
        }
        // Long-press popup alternates, Chinese sidebar punctuation, the dedicated '$' on =\<, and '.' on the
        // digits pad commit literally after flushing any active composition so '-' never pages candidates,
        // '_' stays literal (#739), and '$' / '.' are not mapped to '￥' / '。'.
        if (isChinese() && commitsLiterallyInChinese(text, alternate, page)) {
            val curLang = lang
            val around = if (text.isNotEmpty() && text.last() !in '0'..'9') aroundForEngine() else null
            post({
                val st = if (engineComposing) flush().recorded() else null
                // Clear stale numeric-separator state synchronously on the engine thread before a rapid
                // follow-up '.' can run (e.g. '1' -> '$' -> '。' must produce '1$。', not '1$.').
                if (around != null && !around.blind && st == null && running(curLang)) {
                    setContext(around.before + text, around.after, around.hasSelection)
                }
                st
            }) { st ->
                if (st != null) show(st)
                editor.commit(text)
                syncCjkContext()
            }
            return
        }
        val cp = text.codePointAt(0)
        // On Chinese 9-key, literal digits/letters from the number row must not
        // be interpreted as 9-key Pinyin digits or switch into a 26-key session (#739).
        if (chineseNineKey && page == Page.LETTERS && Character.charCount(cp) == text.length &&
            ((cp in '0'.code..'9'.code) || (cp in 'a'.code..'z'.code) || (cp in 'A'.code..'Z'.code))) {
            post({ if (engineComposing) flush().recorded() else null }) { st ->
                if (st != null) show(st)
                editor.commit(text)
                syncCjkContext()
            }
            return
        }
        if (Character.charCount(cp) == text.length && cp < 0x80) {
            post({ (if (x >= 0) keyAt(NativeCore.charSym(cp), 0, x, y) else key(NativeCore.charSym(cp), 0)).recorded() }) {
                if (show(it, then = if (!it.taken) { { editor.commit(text) } } else null) && !it.taken) syncCjkContext()
            }
            return
        }
        // A long-press choice the engine has no key for (？, …): what is typed goes first. In 中文 that is
        // the first candidate of the list for all of it, as Rime's own punctuation and Space commit (#711).
        post({ if (engineComposing) flush().recorded() else null }) { st ->
            if (st != null) show(st)
            editor.commit(text)
            syncCjkContext()
        }
    }

    /** Space, Enter or Delete: to the engine while it has something typed, else [otherwise] in the field. */
    private fun whileComposing(sym: Int, otherwise: () -> Unit) {
        if (!toEngine) return NativeCore.after(otherwise)
        chineseContextIfMissed()
        wubiContextIfMissed()
        post({ if (engineComposing) key(sym, 0).recorded() else null }) {
            if (it != null) show(it) else otherwise()
        }
    }

    /**
     * English: every key goes to the engine, letters with where they were tapped. A key it doesn't take
     * (a digit, a symbol, Enter, Delete with no word typed) does what it does after the engine committed the
     * word being typed. On the engine thread too, after the keys before it (#241).
     */
    private fun english(code: Code, text: String, x: Int, y: Int, userShift: Boolean?, timeMs: Long) {
        val targetEditor = editor
        // Compute multi-tap step once before keys.type so a reread replay never double-advances the cycle (#739).
        val multiTapStep = if (code == Code.T9 && (t9MultiTap || field() != NativeCore.FIELD_TEXT)) {
            val digit = text.firstOrNull() ?: return
            // Omit digits from multi-tap in normal text fields so cycling never splits/learns a word fragment
            // (digits remain available via long-press and the 1 2 / 3 4 key). Casing is resolved on the engine
            // thread against engineText for consistency with T9 auto-caps.
            multiTap.tap(digit, upper = false, nowMs = timeMs, includeDigit = field() != NativeCore.FIELD_TEXT, target = targetEditor) ?: return
        } else {
            resetMultiTap()
            null
        }
        val tapGen = multiTapGen
        // Sent again if the field changes before its result comes (#280)
        keys.type { key -> english(key, code, text, x, y, userShift, multiTapStep, tapGen, targetEditor) }
    }

    private fun english(key: Keys.Key, code: Code, text: String, x: Int, y: Int, userShift: Boolean?,
                        multiTapStep: NineKeyMultiTap.Step? = null, tapGen: Int = 0, targetEditor: Editor = editor) {
        /**
         * [sym] to the engine; if it doesn't take it, [otherwise] in the field, where [typed] goes on the
         * engine thread's copy of the text (null: Delete's character comes off).
         */
        fun send(sym: () -> Int, typed: String?, mods: () -> Int = { 0 }, otherwise: () -> Unit) {
            englishKeysAhead.incrementAndGet()
            post({
                englishKeysAhead.decrementAndGet()
                val s = sym()
                val m = mods()
                (if (x >= 0) keyAt(s, m, x, y) else key(s, m)).recorded().also { if (!it.taken) engineText.typed(typed) }
            }, key) {
                // What the key does when the engine doesn't take it goes in as checked with the engine's edit
                show(it, then = if (!it.taken) otherwise else null)
            }
            // The key's text shows first; its suggestions follow, unless another key is on its way (#310).
            post({ if (englishKeysAhead.get() == 0) settle()?.recorded() else null }) {
                if (it != null) show(it, applyText = englishNineKey && it.preedit != state?.preedit)
            }
        }
        when (code) {
            Code.T9 -> {
                if (multiTapStep != null) {
                    val caps = if (Prefs[Prefs.CAPITALISE]) targetEditor.capsFlags else 0
                    val baseChar = multiTapStep.text[0]
                    val replace = multiTapStep.replacePrevious && tapGen == multiTapGen && editor === targetEditor
                    var outText = multiTapStep.text
                    if (field() != NativeCore.FIELD_TEXT) {
                        englishKeysAhead.incrementAndGet()
                        post({
                            englishKeysAhead.decrementAndGet()
                            if (replace) {
                                key(NativeCore.XK_BackSpace, 0)
                                engineText.typed(null)
                            } else {
                                engineMultiTapUpper = when (userShift) {
                                    true -> true
                                    false -> false
                                    null -> engineText.shouldCapitalise(caps)
                                }
                            }
                            outText = if (engineMultiTapUpper && baseChar.isLetter()) baseChar.uppercaseChar().toString() else baseChar.toString()
                            key(NativeCore.charSym(outText.codePointAt(0)), 0).recorded().also { if (!it.taken) engineText.typed(outText) }
                        }, key) {
                            show(it, then = if (!it.taken) {
                                {
                                    if (replace && editor === targetEditor) editor.deleteBefore()
                                    editor.commit(outText)
                                }
                            } else null)
                        }
                        return
                    }
                    // Replace the previous letter atomically inside the engine's composition so cursor moves
                    // or replays can never delete unrelated text outside the composition.
                    englishKeysAhead.incrementAndGet()
                    post({
                        englishKeysAhead.decrementAndGet()
                        val doReplace = replace && engineComposing
                        if (doReplace) {
                            key(NativeCore.XK_BackSpace, 0)
                        } else {
                            engineMultiTapUpper = when (userShift) {
                                true -> true
                                false -> false
                                null -> engineText.shouldCapitalise(caps)
                            }
                        }
                        outText = if (engineMultiTapUpper && baseChar.isLetter()) baseChar.uppercaseChar().toString() else baseChar.toString()
                        key(NativeCore.charSym(outText.codePointAt(0)), 0).recorded().also { if (!it.taken) engineText.typed(outText) }
                    }, key) {
                        show(it, then = if (!it.taken) { { editor.commit(outText) } } else null)
                    }
                    post({ if (englishKeysAhead.get() == 0) settle()?.recorded() else null }) {
                        if (it != null) show(it, applyText = englishNineKey && it.preedit != state?.preedit)
                    }
                    return
                }
                val digit = text.firstOrNull() ?: return
                val caps = if (Prefs[Prefs.CAPITALISE]) editor.capsFlags else 0
                var shifted = false
                send(
                    sym = {
                        shifted = when (userShift) {
                            true -> true
                            false -> false
                            null -> engineText.shouldCapitalise(caps)
                        }
                        NativeCore.charSym(digit.code)
                    },
                    typed = text,
                    mods = { if (shifted) MOD_SHIFT else 0 },
                ) { editor.commit(text) }
            }
            Code.TEXT -> {
                val cp = text.codePointAt(0)
                if (Character.charCount(cp) != text.length) return post({ flush().recorded() }, key) {
                    show(it, then = { editor.commit(text) })
                }
                // A literal digit 2-9 from a long-press popup or the number row while on 9-key must not be
                // interpreted as a T9 predictive key press (#739).
                if (englishNineKey && page == Page.LETTERS && cp in '2'.code..'9'.code) {
                    return post({ flush().recorded() }, key) {
                        if (show(it, then = { editor.commit(text) }) && lang == ENGLISH && toEngine) {
                            key.done()
                            englishContext()
                        }
                    }
                }
                if (!Character.isLetter(cp)) return send({ NativeCore.charSym(cp) }, text) { editor.commit(text) }
                // The field's capital, by the text this letter follows once the keys before it are in
                val caps = if (Prefs[Prefs.CAPITALISE]) editor.capsFlags else 0
                val lower = text.lowercase()
                var cased = lower
                send({
                    cased = englishLetter(text, userShift) {
                        engineText.shouldCapitalise(caps)
                    }
                    NativeCore.charSym(cased.codePointAt(0))
                }, lower) { editor.commit(cased) }
            }
            Code.SPACE -> send({ ' '.code }, " ") { editor.commit(" ") }
            Code.ENTER -> send({ NativeCore.XK_Return }, "\n") { editor.enter() }
            else -> send({ NativeCore.XK_BackSpace }, null) { editor.deleteBefore() }
        }
    }

    /** Text into the field, after what the keys before it typed. */
    private fun commit(text: String) = NativeCore.after { editor.commit(text) }

    private fun setPage(page: Page) {
        if (chineseNineKey && this.page == Page.LETTERS && page != Page.LETTERS && toEngine) {
            post({ if (engineComposing) flush().recorded() else null }) { st ->
                if (st != null) show(st)
            }
        }
        this.page = page
        refresh()
    }

    /** 🌐's tap: [globeTarget], the last other language kept by [switchTo] */
    private fun globe() =
        switchTo(globeTarget(Engines.languages(), lang, Prefs[Prefs.QUICK_SWITCH], prefs.getInt("other_language", ENGLISH)))

    override fun languagesOn() = Engines.languages().let { on -> on.map { it to name(it) } to on.indexOf(lang) }

    /** A language the list showed but the settings have turned off since (split screen) is no longer picked */
    override fun onPickLanguage(lang: Int) = waiting.run {
        if (lang in Engines.languages()) switchTo(lang)
    }

    private fun switchTo(next: Int) {
        if (next == lang) return
        cancelDeleteCjkSync()
        stateGen++
        extraCandidatesGen = -1
        extraCandidates = null
        loadingMoreGen = -1
        resetMultiTap()
        NativeCore.drain() // what the keys before typed shows in this language
        // English's word stays as it shows, and a word reopened was the field's text already (#280). 中文's and
        // 日本語's letters go in as typed (#492): phizz, not its pinyin or kana. Shown before the switch, as the
        // keys before it were.
        if (lang == ENGLISH) editor.finishComposing()
        else {
            val flushCandidate = chineseNineKey
            post({ if (engineComposing) (if (flushCandidate) flush() else flushInput()).recorded() else null }) { if (it != null) show(it) }
            NativeCore.drain()
        }
        strip.preedit = ""
        Engines.inUse(lang, false)
        val was = lang
        lang = next
        texts.language = lang
        // Written at once: the process may be stopped right after a switch, and the next start must be in it.
        prefs.edit().putInt("language", lang).putInt("other_language", lastOther(was, lang, prefs.getInt("other_language", ENGLISH))).commit()
        page = Page.LETTERS
        shown = Panel.NONE
        expanded = false
        enterLanguage()
        refresh()
        // At once: a letter tapped right after the globe must not take English's capital into 中文 or 日本語
        autoShift()
    }

    private var layoutSent: List<Int>? = null

    override fun onLayout(width: Int, height: Int, keys: IntArray) {
        val sig = listOf(width, height) + keys.toList()
        if (sig == layoutSent) return
        layoutSent = sig
        val copy = keys.copyOf()
        NativeCore.post { setLayout(width, height, copy) }
    }

    /** The space bar's swipe: in 中文's and 日本語's composition the engine's cursor, elsewhere the field's. */
    override fun onCursor(by: Int) = waiting.run {
        resetMultiTap()
        val english = lang == ENGLISH
        val sym = if (by < 0) NativeCore.XK_Left else NativeCore.XK_Right
        val asked = keys.ask()
        NativeCore.post({
            when {
                !engineComposing -> null
                english -> listOf(flush().recorded())
                else -> List(kotlin.math.abs(by)) { key(sym, 0) }.also { it.lastOrNull()?.recorded() }
            }
        }) { states ->
            // The move is the user's: it goes ahead even when the word's result is stale (#280)
            if (fresh(asked)) states?.forEach { show(it) }
            if (states == null || english) editor.moveBy(by)
            // As any cursor move, into a word reopens it (#280)
            if (english && toEngine) englishContext()
            else if (states == null) syncCjkContext()
        }
    }

    /** Delete's swipe: what is being typed goes (English's word is kept, as typed), then whole words. */
    override fun onDeleteWords(words: Int, done: Boolean) = waiting.run {
        resetMultiTap()
        val english = lang == ENGLISH
        val asked = keys.ask()
        NativeCore.post({ if (engineComposing) (if (english) flush() else clear()).recorded() else null }) { st ->
            // The deletion is the user's: it goes ahead even when the word's result is stale (#280)
            if (st != null && fresh(asked)) {
                if (!english) editor.compose("")
                show(st)
            }
            editor.selectWordsBefore(words, done)
            if (done) autoShift()
            // English reads the text the words went from (#280)
            if (done && english && toEngine) englishContext(clearPendingTurn = words > 0)
            else if (done) syncCjkContext(clearPendingTurn = true)
        }
    }

    override fun onPickKeyboard() {
        getSystemService(InputMethodManager::class.java).showInputMethodPicker()
    }

    /** English's Shift for the start of a sentence, as the field asks. */
    private fun autoShift(prefetchedBefore: String? = null) {
        if (!views || keyboard.shift == KeyboardView.Shift.LOCKED) return
        val on = lang == ENGLISH && kind.pad == null && page == Page.LETTERS && Prefs[Prefs.CAPITALISE] &&
            editor.capsMode(prefetchedBefore, SHIFT_CONTEXT)
        keyboard.setShift(if (on) KeyboardView.Shift.ON else KeyboardView.Shift.OFF)
    }

    /**
     * The engine's state after a call: its text into the field (unless [applyText] is false), then [then], and
     * the rest shown. English writes only where the field is as its edits left it: if it isn't, nothing goes
     * in, English reads the field again and false is returned (#280).
     */
    private fun show(st: NativeState, applyText: Boolean = true, then: (() -> Unit)? = null): Boolean {
        if (applyText) {
            if (!editor.write(st, if (!isChinese()) composition(st) else null, then)) {
                englishContext()
                return false
            }
            if (st.commit.isNotEmpty()) {
                if (lang == CHINESE) Sync.onChineseCommit(this)
                else if (lang == WUBI) Sync.onWubiCommit(this)
            }
        }
        val prevState = state
        val prevExtra = if (extraCandidatesGen == stateGen) extraCandidates else null
        val retainExpanded = prevState != null && prevExtra != null &&
            shouldRetainExpandedCandidates(
                prevExpanded = prevExtra.candidates.asList(),
                nextPrefix = st.candidates,
                prevPreedit = prevState.preedit,
                nextPreedit = st.preedit,
                nextHasMore = st.hasMoreCandidates,
            )
        state = st
        stateGen++
        if (retainExpanded) {
            extraCandidatesGen = stateGen
            // The labels still match, but learning or reverse hints may have changed before the refetch.
            extraCandidates = prevExtra?.withUpdatedPrefix(st)
            loadingMoreGen = -1
        } else {
            extraCandidatesGen = -1
            extraCandidates = null
            loadingMoreGen = -1
        }
        bar.removeCallbacks(listWaitOver)
        if (st.listHeldMs > 0 && inputShown) bar.postDelayed(listWaitOver, maxOf(0, st.heldUntil - android.os.SystemClock.uptimeMillis()))
        if (expanded && st.candidates.isEmpty()) expanded = false
        refresh()
        if (retainExpanded) requestMoreCandidates(force = true)
        return true
    }

    /** 日本語's composition: the segment being converted highlighted, the rest underlined. */
    private fun composition(st: NativeState): CharSequence {
        val out = SpannableStringBuilder()
        st.segments.forEachIndexed { i, s ->
            val start = out.length
            out.append(s)
            val span: Any = if (st.highlighted.getOrElse(i) { false }) BackgroundColorSpan(Picnic.PINK) else UnderlineSpan()
            out.setSpan(span, start, out.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
        return out
    }

    // --- What shows ---

    private fun name(lang: Int) = when (lang) {
        CHINESE -> "中文 (拼音)"
        WUBI -> "中文 (五笔)"
        JAPANESE -> "日本語"
        else -> "English"
    }

    private fun refresh() {
        if (!views) return
        val code = when (lang) { CHINESE, WUBI -> "zh"; JAPANESE -> "ja"; else -> "en" }
        val wantEnglish9 = wantsEnglishNineKey()
        val wantChinese9 = wantsChineseNineKey()
        if (waiting.idle) {
            englishNineKey = wantEnglish9
            chineseNineKey = wantChinese9
        } else if ((wantEnglish9 != englishNineKey || wantChinese9 != chineseNineKey) && !layoutRefreshQueued) {
            layoutRefreshQueued = true
            waiting.run {
                layoutRefreshQueued = false
                refresh()
            }
        }
        val nineKeyPage = page == Page.LETTERS && (englishNineKey || chineseNineKey)
        val fullWidth = !isChinese() || Engines.setting("Chinese", "FullWidthPunctuation") != false
        val layoutFile = kind.pad ?: if (nineKeyPage) "letters_9key" else page.file
        val layout = Layout.load(this, layoutFile, code, fullWidth)
        // The number row shows over the letters; the other pages keep the keyboard as tall (#531).
        val numbers = if ((kind.numberRow || Prefs[Prefs.NUMBER_ROW]) && kind.pad == null) Layout.load(this, "numbers", code) else null
        val fillRows = if (numbers == null) 0f else rowsHeight(Layout.load(this, Page.LETTERS.file, code).rows + numbers.rows)
        keyboard.setPage(layout, numbers?.takeIf { page == Page.LETTERS }, if (lang == ENGLISH) "$" else "¥", fillRows)
        val multiTapActive = lang == ENGLISH && nineKeyPage && (t9MultiTap || field() != NativeCore.FIELD_TEXT)
        keyboard.t9MultiTap = multiTapActive
        keyboard.t9ModeLocked = lang == ENGLISH && nineKeyPage && field() != NativeCore.FIELD_TEXT
        keyboard.composing = composing || (chineseStarting && waiting.hasComposing())
        keyboard.spaceLabel = name(lang)
        keyboard.quickSwitch = Prefs[Prefs.QUICK_SWITCH]
        if (layout.nineKey) {
            if (lang == CHINESE) {
                val prefixes = state?.syllablePrefixes?.asList().orEmpty()
                if (composing && prefixes.isNotEmpty()) {
                    nineKeySidebar.show(prefixes, selected = -1, syllableMode = true)
                } else {
                    nineKeySidebar.show(
                        if (fullWidth) NineKeySidebar.CHINESE_PUNCTUATION else NineKeySidebar.ENGLISH_PUNCTUATION,
                        selected = -1,
                        syllableMode = false,
                    )
                }
            } else {
                nineKeySidebar.show(NineKeySidebar.ENGLISH_PUNCTUATION, selected = -1, syllableMode = false)
            }
            nineKeySidebar.visibility = View.VISIBLE
        } else {
            nineKeySidebar.visibility = View.GONE
        }
        if (waiting.idle) {
            if (lang == JAPANESE) {
                val keys = if (page == Page.LETTERS) NativeCore.KEYS_KANA else NativeCore.KEYS_SYMBOLS
                val landscape = resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
                val sent = keys * 2 + if (landscape) 1 else 0
                if (sent != keysSent) {
                    keysSent = sent
                    nineKeySent = false
                    NativeCore.post { setKeys(keys, landscape) }
                }
            } else if (nineKeyPage != nineKeySent) {
                nineKeySent = nineKeyPage
                keysSent = null
                val keys = if (nineKeyPage) NativeCore.KEYS_NINE_KEY else NativeCore.KEYS_LETTERS
                val landscape = resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
                NativeCore.post { setKeys(keys, landscape) }
            }
        }

        val st = state
        strip.preedit = when {
            !isChinese() -> ""
            waiting.hasKeys() -> waiting.reading()
            else -> st?.preedit.orEmpty()
        }
        // English's word may name an emoji: it takes the bar's third place. It goes with the list it was named
        // with, which core/ keeps showing after a key until the list for its letters comes (#450).
        val page = if (st != null && extraCandidatesGen == stateGen) extraCandidates else null
        val rawCandidates = (page?.candidates ?: st?.candidates)?.asList().orEmpty()
        val hasMore = st != null && st.hasMoreCandidates && extraCandidatesGen != stateGen
        val words = st?.candidates?.asList()
        if (words != emojiFor) {
            emojiFor = words
            emojiShown = (if (lang == ENGLISH && composing && kind.pad == null && Prefs[Prefs.EMOJI_SUGGESTIONS]) {
                Emoji.warmUp(this)
                Emoji.forWordIfLoaded(st!!.preedit)
            } else null).orEmpty()
        }
        val named = emojiShown.ifEmpty { null }
        val candidates: List<String> = if (named == null) {
            emojiAt = -1
            rawCandidates
        } else {
            ArrayList<String>(rawCandidates.size + 1).apply {
                addAll(rawCandidates)
                emojiAt = minOf(2, size)
                add(emojiAt, named)
            }
        }
        val details = displayCandidateDetails(
            lang, page?.comments ?: st?.candidateComments, page?.learned ?: st?.candidateLearned,
            emojiAt, candidates.size,
        )
        val notice = if (kind.pad != null) null else when (lang) {
            CHINESE -> when (Engines.chinese) {
                Engines.Chinese.PREPARING -> getString(R.string.chinese_preparing)
                Engines.Chinese.FAILED -> getString(R.string.chinese_failed)
                Engines.Chinese.READY -> null
            }
            WUBI -> when (Engines.wubi) {
                Engines.Chinese.PREPARING -> getString(R.string.wubi_preparing)
                Engines.Chinese.FAILED -> getString(R.string.wubi_failed)
                Engines.Chinese.READY -> null
            }
            else -> null
        }
        val chip = if (lang == JAPANESE && kind.pad == null) (if (katakana) "ア" else "あ") else null
        val header = if (searching != null) null else when (shown) {
            Panel.NONE -> null
            Panel.ACTIONS -> CandidateBar.Header(texts[R.string.menu_title], texts[R.string.edit_shortcuts])
            Panel.EDIT -> CandidateBar.Header(texts[R.string.edit_shortcuts], texts[R.string.edit_done])
            Panel.EMOJI -> CandidateBar.Header(texts[R.string.action_emoji], null, texts[R.string.emoji_search], pill = true)
            Panel.CLIPBOARD -> CandidateBar.Header(texts[R.string.action_clipboard], null,
                if (clipboard.keep) texts[R.string.clipboard_search] else null)
            Panel.MODES -> CandidateBar.Header(texts[R.string.action_modes], texts[R.string.mode_resize])
        }
        // What was just copied, while nothing is typed; never in a password or private field (#281)
        val clip = clipboard.quickClip?.takeIf { !composing && kind.pad == null && searching == null && !secretField }
        bar.removeCallbacks(refreshClip)
        if (clip != null) bar.postDelayed(refreshClip, 5_000)
        val style = when {
            englishNineKey && composing -> CandidateBar.Style.CELLS
            lang == ENGLISH -> CandidateBar.Style.SLOTS
            lang == JAPANESE -> CandidateBar.Style.WIDE_FIRST
            else -> CandidateBar.Style.CELLS
        }
        val corrected = lang == ENGLISH && composing && st?.selected == 0
        bar.show(candidates, composing, style, corrected, barOpen, chip, notice,
            header, expanded, clip, hasMore = hasMore, listGen = stateGen,
            comments = details.comments, learned = details.learned)
        val on = if (incognito) INCOGNITO_SET else emptySet()
        val traditional = if (isChinese()) Engines.setting("Chinese", "Traditional") == true else null
        // The action bar: open, over the bar; never over a panel's title
        val rowShown = barOpen && shown == Panel.NONE
        actionRow.visibility = if (rowShown) View.VISIBLE else View.GONE
        content.extra = if (barOpen && overKeys) (ActionRow.HEIGHT_DP * resources.displayMetrics.density).toInt() else 0
        if (rowShown) actionRow.show(Action.pinned(this), on, traditional)
        val autofilling = autofill.showing && candidates.isEmpty() && shown == Panel.NONE
        autofill.visibility = if (autofilling) View.VISIBLE else View.GONE
        bar.visibility = if (autofilling) View.INVISIBLE else View.VISIBLE
        if (expanded) {
            val gridCandidates = if (style == CandidateBar.Style.SLOTS) candidates.take(MAX_ENGLISH_SLOTS) else candidates
            ensureGrid().show(gridCandidates, bar.shownCount(),
                quoted = if (style == CandidateBar.Style.SLOTS && corrected) 1 else -1,
                comments = details.comments, learned = details.learned)
            if (hasMore) requestMoreCandidates()
        }
        val over = if (expanded || searching != null) null else shown
        when (over) {
            Panel.ACTIONS, Panel.EDIT -> ensureActions().show(traditional, on, Action.pinned(this), shown == Panel.EDIT)
            Panel.EMOJI -> ensureEmoji()
            Panel.CLIPBOARD -> ensureClips().show()
            // Floating mode resizes in its frame; the row keeps the modes under it.
            Panel.MODES -> ensureModes().show(mode, heightScale, resizing && mode != Mode.FLOATING)
            else -> {}
        }
        grid?.visibility = if (expanded) View.VISIBLE else View.GONE
        val searchActive = searching != null
        searchRow?.visibility = if (searchActive) View.VISIBLE else View.GONE
        results?.visibility = if (searchActive) View.VISIBLE else View.GONE
        // As today's, a search has no bar: its field takes the bar's place
        barFrame.visibility = if (searchActive) View.GONE else View.VISIBLE
        emojiResults?.visibility = if (searching == Panel.EMOJI) View.VISIBLE else View.GONE
        clipResults?.visibility = if (searching == Panel.CLIPBOARD) View.VISIBLE else View.GONE
        actions?.visibility = if (over == Panel.ACTIONS || over == Panel.EDIT) View.VISIBLE else View.GONE
        emoji?.visibility = if (over == Panel.EMOJI) View.VISIBLE else View.GONE
        clips?.visibility = if (over == Panel.CLIPBOARD) View.VISIBLE else View.GONE
        modes?.visibility = if (over == Panel.MODES) View.VISIBLE else View.GONE
        val framed = over == Panel.MODES && resizing && mode == Mode.FLOATING
        // TalkBack reaches only the frame while it shows: the keys under it would type through it.
        panel.importantForAccessibility =
            if (framed) View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS else View.IMPORTANT_FOR_ACCESSIBILITY_AUTO
        if (framed) {
            val f = ensureFrame()
            if (f.visibility != View.VISIBLE) {
                f.visibility = View.VISIBLE
                f.post { f.focusCorner() }
            }
        } else {
            frame?.visibility = View.GONE
        }
        // The keys keep their place (and the keyboard its height) under the grid and the panels.
        if (shown != Panel.MODES) keysAside = false
        showKeys()
    }

    /** A panel over the keys: they keep their place (and the keyboard its height) under it */
    private val overKeys get() = shown != Panel.NONE && shown != Panel.MODES && searching == null

    /**
     * Keyboard Modes open on a floating keyboard in a window too short for it and today's smallest keys
     * (a landscape phone, #283): the keys step aside while it is open, rather than shrink past reading.
     */
    private var keysAside = false

    private fun showKeys() {
        keysRow.visibility = when {
            keysAside -> View.GONE
            expanded || overKeys -> View.INVISIBLE
            else -> View.VISIBLE
        }
    }

    // --- Keyboard modes (#53 B5) ---

    /** The mode and height for this orientation: the keys' width and side, split, floating */
    private fun applyMode() {
        if (!views) return
        val m = mode
        floatScale = heightScale
        keyboard.heightScale = heightScale
        keyboard.split = m == Mode.SPLIT
        val oneHanded = m == Mode.ONE_HANDED
        (keyboardBox.layoutParams as LinearLayout.LayoutParams).weight = if (oneHanded) Mode.ONE_HANDED_WIDTH else 1f
        (side.layoutParams as LinearLayout.LayoutParams).weight = if (oneHanded) 1 - Mode.ONE_HANDED_WIDTH else 0f
        side.visibility = if (oneHanded) View.VISIBLE else View.GONE
        // The strip on the side the keys aren't
        val left = prefs.getBoolean("one_handed_left_$orientation", false)
        if ((keysRow.indexOfChild(side) == 0) != !left) {
            keysRow.removeView(side)
            keysRow.addView(side, if (left) 1 else 0)
        }
        val floating = m == Mode.FLOATING
        handle.visibility = if (floating) View.VISIBLE else View.GONE
        floatWidth = prefs.getFloat("floating_width_$orientation", 0f)
        stack.layoutParams = (stack.layoutParams as FrameLayout.LayoutParams).apply {
            this.width = if (floating) floatingWidth().roundToInt() else MATCH_PARENT
            gravity = android.view.Gravity.BOTTOM or android.view.Gravity.CENTER_HORIZONTAL
        }
        floatX = prefs.getFloat("floating_x_$orientation", 0f)
        floatY = prefs.getFloat("floating_y_$orientation", 0f)
        placeFloating()
        layoutSent = null
    }

    /**
     * The floating keyboard's place, as shares of the room it has to move in: -1 (left) to 1 (right), and 0
     * (bottom) to 1 (top). Not pixels, so a window resized (split screen, a fold, #283) still shows it.
     */
    private var floatX = 0f
    private var floatY = 0f
    /** The floating keyboard's width in dp as resized, as today's keeps it; 0: [Mode.FLOATING_WIDTH] of the window */
    private var floatWidth = 0f

    /** The floating keyboard's width in px, in the window as it is now: never wider than the window */
    private fun floatingWidth(): Float {
        val room = (root.width.takeIf { it > 0 } ?: resources.displayMetrics.widthPixels).toFloat()
        val wanted = if (floatWidth > 0) floatWidth * resources.displayMetrics.density else room * Mode.FLOATING_WIDTH
        return wanted.coerceIn(minOf(Mode.FLOATING_MIN_WIDTH_DP * resources.displayMetrics.density, room), room)
    }

    /** The floating keyboard's keys' height as saved; shown smaller while the window is too short for it */
    private var floatScale = 1f

    /** The floating keyboard's height in px with its keys at [scale] */
    private fun floatingHeight(scale: Float) = floatingChrome() + keyboard.heightAt(scale)

    /**
     * The floating keyboard's height but for its keys: the pinyin strip, the handle, the bars, the panel's
     * padding. Added up, not the stack's height less the keys': in a window too short for it, the stack is
     * cut to the window while its parts keep their whole height.
     */
    private fun floatingChrome(): Float {
        var sum = strip.height + panel.paddingTop + panel.paddingBottom +
            if (keysRow.visibility == View.GONE) 0 else content.height - keyboard.height
        for (i in 0 until panel.childCount) panel.getChildAt(i).takeIf { it !== content && it.visibility != View.GONE }?.let { sum += it.height }
        return sum.toFloat()
    }

    /** The floating keys' height limits for resizing: today's (in four rows' dp), and the window's height above all */
    private fun floatingScales(): ClosedFloatingPointRange<Float> {
        val dp = root.height / resources.displayMetrics.density
        val min = keyboard.scaleForFourRows(Mode.FLOATING_MIN_HEIGHT_DP)
        val max = keyboard.scaleForFourRows(maxOf(dp * 2 / 3, Mode.FLOATING_MAX_HEIGHT_DP))
        return min..maxOf(min, minOf(max, fittingScale()))
    }

    /** The keys' scale that fills the window's height left by the rest of the floating keyboard */
    private fun fittingScale() = keyboard.scaleFor(root.height - floatingChrome())

    /**
     * The floating keys' scale as shown: the saved one, within the limits; shorter than the minimum when the
     * window is too short for it (Keyboard Modes open in a split screen), so every row stays reachable.
     */
    private fun shownScale() = minOf(floatScale.coerceIn(floatingScales()), fittingScale()).coerceAtLeast(0f)

    /** Puts the keyboard where [floatX] and [floatY] say, in the window as it is now (after each layout) */
    private fun placeFloating() {
        val floating = mode == Mode.FLOATING
        // A narrower window (split screen, a fold) narrows the keyboard too.
        val lp = stack.layoutParams as FrameLayout.LayoutParams
        if (floating && root.width > 0 && lp.width != floatingWidth().roundToInt()) {
            lp.width = floatingWidth().roundToInt()
            stack.layoutParams = lp
        }
        // A shorter window (split screen, a smaller display size) shows the keys shorter, all of them
        // reachable; the saved height comes back when there is room.
        if (floating && root.height > 0 && stack.height > 0) {
            val aside = shown == Panel.MODES && fittingScale() < floatingScales().start
            if (aside != keysAside) {
                keysAside = aside
                showKeys()
            }
            keyboard.heightScale = shownScale()
        }
        stack.translationX = if (floating) floatX * ((root.width - stack.width) / 2f).coerceAtLeast(0f) else 0f
        stack.translationY = if (floating) -floatY * (root.height - stack.height).coerceAtLeast(0) else 0f
    }

    /** The floating keyboard dragged by its handle: it stays on the screen. */
    private fun onDrag(dx: Float, dy: Float) {
        val roomX = (root.width - stack.width) / 2f
        val roomY = (root.height - stack.height).toFloat()
        if (roomX > 0) floatX = (floatX + dx / roomX).coerceIn(-1f, 1f)
        if (roomY > 0) floatY = (floatY - dy / roomY).coerceIn(0f, 1f)
        placeFloating()
    }

    private fun saveFloating() {
        prefs.edit().putFloat("floating_x_$orientation", floatX).putFloat("floating_y_$orientation", floatY)
            .putFloat("floating_width_$orientation", floatWidth).putFloat(heightKey, floatScale).apply()
        layoutSent = null
        // A layout pass computes the insets again: the touchable region follows the keyboard.
        stack.requestLayout()
    }

    override fun onMode(mode: Mode) {
        this.mode = mode
        shown = Panel.NONE
        applyMode()
        refresh()
    }

    override fun onHeight(by: Float) {
        heightScale = ((heightScale + by) * 20).roundToInt() / 20f
        heightScale = heightScale.coerceIn(Mode.MIN_HEIGHT, Mode.MAX_HEIGHT)
        applyMode()
        refresh()
    }

    /**
     * The resize frame's corner dragged (#283): the width and the keys' height follow it, within today's
     * limits (as narrow as [Mode.FLOATING_MIN_WIDTH_DP], as wide as the window; [floatingScales]). The
     * keyboard's top left stays where it is, unless that would put it off the screen: then it moves back on.
     */
    override fun onResize(dx: Float, dy: Float): Boolean {
        val oldWidth = floatingWidth()
        val oldScale = keyboard.heightScale
        val oldHeight = floatingHeight(oldScale)
        val left = (root.width - oldWidth) / 2f * (1 + floatX)
        val top = (root.height - oldHeight) * (1 - floatY)
        val density = resources.displayMetrics.density
        val width = (oldWidth + dx).coerceIn(minOf(Mode.FLOATING_MIN_WIDTH_DP * density, root.width.toFloat()), root.width.toFloat())
        val wanted = keyboard.scaleFor(keyboard.heightAt(oldScale) + dy)
        val scale = wanted.coerceIn(floatingScales())
        // A side saves its size only when the keyboard shown changes along it: one shown cut to a short or
        // narrow window, or held at the window's edge, isn't the user's (within half a pixel: the scale's
        // round trip through px isn't exact).
        if (abs(width - oldWidth) >= 0.5f) floatWidth = width / density
        if (abs(keyboard.heightAt(minOf(scale, fittingScale())) - keyboard.heightAt(oldScale)) >= 0.5f) floatScale = scale
        keyboard.heightScale = shownScale()
        val height = floatingHeight(keyboard.heightScale)
        val roomX = (root.width - width) / 2f
        val roomY = root.height - height
        if (roomX > 0) floatX = (left / roomX - 1).coerceIn(-1f, 1f)
        if (roomY > 0) floatY = (1 - top / roomY).coerceIn(0f, 1f)
        placeFloating()
        return width == oldWidth + dx && scale == wanted
    }

    override fun onResizeStep(wider: Int, taller: Int) {
        val scale = keyboard.heightScale
        onResize(wider * Mode.WIDTH_STEP * root.width, keyboard.heightAt(scale + taller * Mode.HEIGHT_STEP) - keyboard.heightAt(scale))
        saveFloating()
    }

    override fun onMove(dx: Float, dy: Float) = onDrag(dx, dy)

    override fun onResizeDone() = saveFloating()

    /** Reset: the floating keyboard's width, height and place before any change, as today's */
    override fun onResetSize() {
        prefs.edit().remove("floating_width_$orientation").remove(heightKey)
            .remove("floating_x_$orientation").remove("floating_y_$orientation").apply()
        applyMode()
        refresh()
    }

    override fun onApplySize() {
        resizing = false
        refresh()
    }

    private fun onSwapSide() {
        val key = "one_handed_left_$orientation"
        prefs.edit().putBoolean(key, !prefs.getBoolean(key, false)).apply()
        applyMode()
    }

    // --- Inline autofill (#53 B9): the password manager's chips over the bar ---

    override fun onCreateInlineSuggestionsRequest(uiExtras: Bundle): InlineSuggestionsRequest? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && views) autofill.request(bar.height.takeIf { it > 0 } ?: CandidateBar.height(resources.displayMetrics.density))
        else null

    override fun onInlineSuggestionsResponse(response: InlineSuggestionsResponse): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R || !views) return false
        autofill.show(response.inlineSuggestions, bar.height) { refresh() }
        return true
    }

    // --- The bar, the action bar and the panels ---

    override fun onCandidate(index: Int, text: String) {
        if (pendingDeleteCjkSync && !composing) {
            flushDeleteCjkSync()
            return
        }
        val emoji = emojiAt
        val tappedEmoji = emoji >= 0 && index == emoji && text == emojiShown
        val nativeIndex = if (emoji >= 0 && index > emoji) index - 1 else index
        val tappedComposing = composing
        waiting.run {
            resetMultiTap()
            if (tappedEmoji) {
                // The emoji in place of the word; with none typed it is on a word's list kept after its commit (#450)
                if (!composing || emojiShown != text) return@run
                expanded = false
                post({ clear().recorded() }) {
                    if (show(it, then = { editor.commit(text) })) englishContext()
                }
                return@run
            }
            if (!toEngine) return@run
            post({
                if (tappedComposing != engineComposing) null
                else selectCandidate(nativeIndex, text)?.recorded()
            }) {
                if (it != null) {
                    expanded = false
                    show(it)
                }
            }
        }
    }

    /** The bar's › and ^ (opening and closing the action bar), or ← over a panel (Edit actions goes back to All Actions) */
    override fun onMenu() {
        if (searching != null) return endSearch()
        when (shown) {
            Panel.NONE -> barOpen = !barOpen
            Panel.EDIT -> shown = Panel.ACTIONS
            else -> shown = Panel.NONE
        }
        expanded = false
        refresh()
    }

    override fun onAllActions() = open(Panel.ACTIONS)

    override fun onHeaderButton() {
        if (shown != Panel.MODES) return open(if (shown == Panel.ACTIONS) Panel.EDIT else Panel.ACTIONS)
        resizing = !resizing
        refresh()
    }

    private fun open(panel: Panel) {
        shown = panel
        resizing = false
        expanded = false
        if (panel == Panel.EMOJI) ensureEmoji().open()
        if (panel == Panel.CLIPBOARD) clipboard.prune()
        refresh()
    }

    override fun onAction(action: Action) {
        when (action) {
            Action.EMOJI -> return open(Panel.EMOJI)
            Action.CLIPBOARD -> return open(Panel.CLIPBOARD)
            Action.MODES -> return open(Panel.MODES)
            Action.INCOGNITO -> return onIncognito(!incognito)
            Action.LANGUAGE -> waiting.run { globe() }
            Action.SETTINGS -> finishTyping {
                startActivity(Intent(this, SettingsActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                requestHideSelf(0)
            }
            Action.UNDO -> finishTyping(undo = true) { editor.undo(false) }
            Action.REDO -> finishTyping { editor.undo(true) }
            Action.SELECT_ALL, Action.CUT, Action.COPY, Action.PASTE -> finishTyping(clearPendingTurn = action == Action.CUT) {
                editor.menuAction(when (action) {
                    Action.SELECT_ALL -> android.R.id.selectAll
                    Action.CUT -> android.R.id.cut
                    Action.COPY -> android.R.id.copy
                    else -> android.R.id.paste
                })
            }
        }
        // An edit from All Actions goes back to the keys, to see it.
        if (shown != Panel.NONE) open(Panel.NONE)
    }

    override fun onPinned(actions: List<Action>) {
        Action.setPinned(this, actions)
        refresh()
    }

    /**
     * What is being typed goes into the field as it is (中文's pinyin is dropped), then [then]: an edit that isn't typing.
     * 日本語's [undo] goes to Mozc instead ([endTyping], #379); [then] (the app's undo) only if Mozc's isn't written
     * ([Editor.engineUndo]). Any other edit in 日本語 ends Mozc's undo: it would delete by where its commit was.
     */
    private fun finishTyping(undo: Boolean = false, clearPendingTurn: Boolean = false, then: () -> Unit) = waiting.switch { finish ->
        resetMultiTap()
        // As the keys typed before it left the language and field: it may run after them (#351)
        val language = lang
        val asked = keys.ask()
        var preedit = ""
        NativeCore.post({
            preedit = engineText.preedit
            when (endTyping(language, engineComposing, undo)) {
                EndTyping.NOTHING -> null
                EndTyping.FLUSH -> flush()
                EndTyping.CLEAR -> clear()
                EndTyping.UNDO -> undo()
            }?.recorded().also {
                if (language == JAPANESE && !undo) clear().recorded()
                if (clearPendingTurn && running(language) && !engineComposing) {
                    key(NativeCore.XK_Delete, 0)
                }
            }
        }) { st ->
            // Nothing, if the field, language or search changed meanwhile
            finish {
                if (st != null && undo && language == JAPANESE) {
                    // Which undo went, for the checks: no typed text
                    val mozc = editor.engineUndo(st, composition(st), preedit)
                    Log.i(Engines.TAG, if (mozc) "Undo: Mozc's" else "Undo: the app's")
                    if (mozc) {
                        show(st, applyText = false)
                        return@finish
                    }
                    // Mozc undid nothing, or not where its commit is: what is typed stays as it is, as before
                    // #379, Mozc forgets it, and the app undoes
                    editor.finishComposing()
                    NativeCore.post({ clear().recorded() }) { show(it, applyText = false) }
                    return@finish then()
                }
                // The edit itself is the user's: it goes ahead even when the word's result is stale (#280)
                if (st != null && fresh(asked)) {
                    show(st)
                    if (!isChinese(language)) editor.finishComposing()
                }
                then()
            }
        }
    }

    // From a search's results it goes into the field, and the search stays, as today's.
    override fun onEmoji(text: String, face: Boolean) = intoField(endsSearch = false) {
        // An ASCII face gets a space either side, as today's
        if (!face) {
            fieldEditor.commit(text)
        } else {
            val before = fieldEditor.textBefore(1)
            fieldEditor.commit((if (before.isEmpty() || before.last().isWhitespace()) "" else " ") + text + " ")
        }
        if (searching == null) {
            if (lang == ENGLISH && toEngine) englishContext() else syncCjkContext()
        }
    }

    override fun onLetters() = open(Panel.NONE)

    override fun onDelete() = onKey(Code.DELETE, "", -1, -1)

    override fun onClip() {
        val quick = clipboard.quickClip ?: return
        intoField {
            if (quick.text != null) {
                fieldEditor.commit(quick.text)
                if (searching == null) {
                    if (lang == ENGLISH && toEngine) englishContext() else syncCjkContext()
                }
            } else quick.uri?.let { pasteImage(it, quick.mimeTypes) }
        }
        clipboard.dropQuick()
    }

    private fun onPasteClip(clip: Clipboard.Clip) {
        intoField {
            val file = clipboard.imageFile(clip)
            if (clip.text != null) {
                fieldEditor.commit(clip.text)
                if (searching == null) {
                    if (lang == ENGLISH && toEngine) englishContext() else syncCjkContext()
                }
            } else if (file != null) pasteImage(ClipProvider.share(this, file, clip.mimeTypes.firstOrNull() ?: "image/png"), clip.mimeTypes)
        }
        clipboard.pasted(clip)
        clipboard.dropQuick()
        if (shown == Panel.CLIPBOARD) open(Panel.NONE)
    }

    /** An image into the field, for apps that take one (today's paste); a note for those that don't */
    private fun pasteImage(uri: Uri, mimeTypes: List<String>) {
        val info = currentInputEditorInfo
        val ic = currentInputConnection
        // The history's own images are granted by the paste; another app's (the quick clip's) only if it lets us.
        val pkg = info?.packageName
        if (!pkg.isNullOrEmpty()) {
            try {
                grantUriPermission(pkg, uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            } catch (_: SecurityException) {
            } catch (_: IllegalArgumentException) {
            }
        }
        val pasted = info != null && ic != null && InputConnectionCompat.commitContent(ic, info,
            InputContentInfoCompat(uri, ClipDescription("", mimeTypes.toTypedArray()), null),
            InputConnectionCompat.INPUT_CONTENT_GRANT_READ_URI_PERMISSION, null)
        if (!pasted) Toast.makeText(this, texts[R.string.image_unsupported], Toast.LENGTH_SHORT).show()
    }

    /** Into the field, what is typed there first going in as it is; from a search, which then ends ([endsSearch]). */
    private fun intoField(endsSearch: Boolean = true, then: () -> Unit) {
        if (searching == null) return finishTyping(then = then)
        waiting.run {
            then()
            if (endsSearch) endSearch()
        }
    }

    /** A password field, or a private one (a private browser tab): the quick clip isn't offered there. */
    private val secretField get() = kind.field == NativeCore.FIELD_PASSWORD ||
        (currentInputEditorInfo?.imeOptions ?: 0) and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING != 0

    // --- Search (#281) ---

    /** The emoji or clipboard panel's search: the keys type into it, over its results. */
    override fun onSearch() {
        val panel = shown
        // At once, not once the engine has finished: Rime may get ready in between and take them (#351).
        waiting.cancel()
        layoutRefreshQueued = false
        resetMultiTap()
        finishTyping {
            resetMultiTap()
            ensureSearch()
            searching = panel
            val s = search!!
            s.clear()
            editor = searchEditor!!
            kind = FieldKind.of(s.info)
            editor.start(s.info, kind)
            keyboard.enter = kind.enter
            page = Page.LETTERS
            // Two thirds of the bar and keys, which the search's field and results replace: today's results
            // take two thirds of its keyboard view, which has the room our bar takes.
            val res = results!!
            res.layoutParams = res.layoutParams.apply { height = ((barFrame.height + keysRow.height) / 1.5f).toInt() }
            // Keys typed since the search was tapped go into it (#280)
            keys.reread { enterLanguage() }
            onSearchText("")
            refresh()
            autoShift()
        }
    }

    private fun onSearchText(query: String) {
        emojiResults?.query = query
        clipResults?.query = query
        searchRow?.show(query, texts[if (searching == Panel.CLIPBOARD) R.string.clipboard_search_hint else R.string.emoji_search])
    }

    /** Back to the keys and the field: what is typed in the search stays there. */
    private fun endSearch() {
        if (searching == null) return
        // At once, as in onSearch
        waiting.cancel()
        layoutRefreshQueued = false
        resetMultiTap()
        finishTyping {
            resetMultiTap()
            searching = null
            editor = fieldEditor
            kind = FieldKind.of(currentInputEditorInfo)
            keyboard.enter = kind.enter
            // Keys typed since the search ended go into the field (#280)
            keys.reread { enterLanguage() }
            open(Panel.NONE)
            autoShift()
        }
    }

    override fun onChip() = waiting.run {
        katakana = !katakana
        val on = katakana
        post({
            setAlternate(on)
            state().recorded()
        }) { show(it) }
    }

    override fun onExpand() {
        expanded = !expanded
        if (expanded) requestMoreCandidates()
        refresh()
    }

    override fun onMoreCandidates() = requestMoreCandidates()

    private fun requestMoreCandidates(force: Boolean = false) {
        val st = state ?: return
        val gen = stateGen
        if (!st.hasMoreCandidates || (!force && extraCandidatesGen == gen) || loadingMoreGen == gen) return
        loadingMoreGen = gen
        val curLang = lang
        val session = inputSession
        post({ moreCandidatesWithMeta(curLang) }) { full ->
            if (loadingMoreGen == gen) loadingMoreGen = -1
            if (full != null && inputShown && session == inputSession && views && lang == curLang && stateGen == gen) {
                extraCandidatesGen = gen
                extraCandidates = full
                refresh()
            } else if (full == null && inputShown && session == inputSession && views && lang == curLang && stateGen == gen) {
                bar.resetMoreRequest(gen)
            }
        }
    }

    override fun onNotice() {
        if (lang == CHINESE && Engines.chinese == Engines.Chinese.FAILED) Engines.retryChinese(this)
        else if (lang == WUBI && Engines.wubi == Engines.Chinese.FAILED) Engines.retryWubi(this)
    }

    override fun onTraditional(on: Boolean) = waiting.run {
        // core/ turns rime-ice's option on at once and saves the choice in sebtype.conf (#36).
        post({
            Engines.setSetting(this@SebTypeIme, "Chinese", "Traditional", on)
            state().recorded()
        }) { show(it) }
    }

    private fun onIncognito(on: Boolean) = waiting.run {
        prefs.edit().putBoolean("incognito", on).apply()
        val field = field()
        val learning = kind.learns && !on
        val (scope, namedScope) = activeScope()
        NativeCore.post {
            setField(field, learning)
            setScope(scope, namedScope)
        }
        refresh()
    }
}

/** Only Wubi displays reverse codes, completion hints and learned markers in the bar and grid. */
internal fun displayCandidateDetails(
    lang: Int, comments: Array<String>?, learned: BooleanArray?, emojiAt: Int, count: Int,
): CandidateDetails {
    if (lang != WUBI) return CandidateDetails(emptyList(), BooleanArray(0))
    return CandidateDetails(comments?.asList().orEmpty(), learned ?: BooleanArray(0)).withEmoji(emojiAt, count)
}

internal fun NativeCandidatePage.withUpdatedPrefix(state: NativeState): NativeCandidatePage {
    val prefix = CandidateDetails(state.candidateComments.asList(), state.candidateLearned)
    val existing = CandidateDetails(comments.asList(), learned)
    if (prefix.matchesPrefix(existing, state.candidates.size)) return this
    return NativeCandidatePage(
        candidates,
        Array(candidates.size) { if (it < state.candidates.size) prefix.comment(it) else existing.comment(it) },
        BooleanArray(candidates.size) { if (it < state.candidates.size) prefix.learned(it) else existing.learned(it) },
    )
}

/**
 * Whether an async state update (e.g. LM refresh returning only the initial 32-candidate window) should keep
 * displaying [prevExpanded] (up to 128 candidates) until the replacement full list arrives, avoiding a
 * 128 -> 32 shrink and scroll reset when the preedit and leading prefix are unchanged (#856).
 */
internal fun shouldRetainExpandedCandidates(
    prevExpanded: List<String>,
    nextPrefix: Array<String>,
    prevPreedit: String,
    nextPreedit: String,
    nextHasMore: Boolean,
): Boolean {
    if (!nextHasMore || prevPreedit != nextPreedit) return false
    if (nextPrefix.isEmpty() || prevExpanded.size <= nextPrefix.size) return false
    for (i in nextPrefix.indices) {
        if (prevExpanded[i] != nextPrefix[i]) return false
    }
    return true
}

/**
 * Computes the `selection` flag for English `NativeCore.setContext`.
 *
 * When [around.reopen] is true, the editor reported exact cursor position with no selection, so `false`
 * permits word reopening and turn flushing. On fallback editors where `reopen` is false, we still pass
 * `false` when the field is readable (`!around.blind`), genuinely empty (`before` and `after` empty),
 * has no active selection, and cursor is at `(0, 0)` (e.g. app Send button cleared the compose box) so
 * `Core::set_context` flushes `pending_turn` into `RecentContext`.
 */
internal fun englishContextSelection(around: Editor.Around, selStart: Int, selEnd: Int): Boolean {
    if (around.reopen) return false
    val emptyCursorAtStart = !around.blind && !around.hasSelection &&
        around.before.isEmpty() && around.after.isEmpty() &&
        selStart == 0 && selEnd == 0
    return !emptyCursorAtStart
}

/**
 * Tracks deferred CJK surrounding-text delivery (`*NeedsContext`) across input sessions and language
 * switches so stale async engine callbacks from a previous field or language can never clear the
 * active field's pending-context flag.
 */
internal class DeferredContextState {
    private var session: Int = 0
    private var epoch: Int = 0
    var chinese: Boolean = false
        private set
    var wubi: Boolean = false
        private set
    var japanese: Boolean = false
        private set

    /** Resets all pending flags when a field session starts or finishes. */
    fun reset(newSession: Int) {
        session = newSession
        epoch++
        chinese = false
        wubi = false
        japanese = false
    }

    /**
     * Marks deferred context state when entering [lang] in [newSession]. Returns the current [epoch]
     * token to pass back to [markDelivered] when the async engine callback finishes.
     */
    fun enter(newSession: Int, lang: Int, nonPad: Boolean, toEngine: Boolean): Int {
        session = newSession
        epoch++
        chinese = lang == CHINESE && nonPad
        wubi = lang == WUBI && nonPad
        japanese = lang == JAPANESE && toEngine
        return epoch
    }

    /** Snapshot of the current monotonic epoch for async `*Context` calls. */
    fun currentEpoch(): Int = epoch

    /** Whether [lang] still needs deferred context in [activeSession]. */
    fun needs(activeSession: Int, lang: Int): Boolean {
        if (activeSession != session) return false
        return when (lang) {
            CHINESE -> chinese
            WUBI -> wubi
            JAPANESE -> japanese
            else -> false
        }
    }

    /**
     * Clears the deferred flag for [targetLang] only if the callback's [callbackSession] and
     * [callbackEpoch] still match the active session/language entry and [currentLang] == [targetLang].
     */
    fun markDelivered(
        callbackSession: Int,
        callbackEpoch: Int,
        targetLang: Int,
        currentLang: Int,
    ): Boolean {
        if (callbackSession != session || callbackEpoch != epoch || currentLang != targetLang) {
            return false
        }
        when (targetLang) {
            CHINESE -> chinese = false
            WUBI -> wubi = false
            JAPANESE -> japanese = false
        }
        return true
    }

    /** Consumes and clears the deferred flag synchronously right before a key press wakes [lang]. */
    fun consumeBeforeKey(activeSession: Int, lang: Int): Boolean {
        if (!needs(activeSession, lang)) return false
        when (lang) {
            CHINESE -> chinese = false
            WUBI -> wubi = false
            JAPANESE -> japanese = false
        }
        return true
    }
}

/**
 * Resolves the trusted RAM-only app scope for [NativeCore.setScope]. Only non-blank package names in normal
 * text fields with learning enabled (non-password, non-incognito) receive a named scope.
 */
internal fun resolveAppScope(
    packageName: String?,
    field: Int,
    incognito: Boolean,
    learningAllowed: Boolean,
): Pair<String, Boolean> {
    val pkg = packageName?.takeIf { it.isNotBlank() }
    val named = pkg != null && field == NativeCore.FIELD_TEXT && !incognito && learningAllowed
    return if (named) pkg to true else "" to false
}

/**
 * Whether [text] typed in 中文 commits literally after flushing any active composition instead of passing
 * through the engine's full-width punctuation mapping: long-press popup picks / sidebar punctuation
 * ([alternate]), the dedicated `$` key on `=\<` (otherwise mapped to `￥`), and `.` on the digits pad
 * (otherwise mapped to `。` when not following a digit).
 */
internal fun commitsLiterallyInChinese(text: String, alternate: Boolean, page: SebTypeIme.Page) =
    alternate || (page == SebTypeIme.Page.SYMBOLS2 && text == "$") || (page == SebTypeIme.Page.DIGITS && text == ".")

/** An update gets 中文 ready before the keyboard next shows (#40). */
class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == Intent.ACTION_MY_PACKAGE_REPLACED) Engines.setUpChineseAhead(context)
    }
}

/**
 * Holds the keys, and the expanded candidates and the panels over them at exactly the keys' height, plus
 * [extra]: the action bar's row while a panel takes its place, so the keyboard keeps its height.
 */
private class KeysFrame(context: Context) : FrameLayout(context) {
    var extra = 0
        set(value) {
            if (field != value) requestLayout()
            field = value
        }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val keys = getChildAt(0)
        keys.measure(widthMeasureSpec, MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED))
        val height = keys.measuredHeight + extra
        val exact = MeasureSpec.makeMeasureSpec(height, MeasureSpec.EXACTLY)
        for (i in 1 until childCount) {
            val child = getChildAt(i)
            if (child.visibility != View.GONE) child.measure(widthMeasureSpec, exact)
        }
        setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), height)
    }
}
