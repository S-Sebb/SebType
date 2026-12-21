package dev.sebb.sebtype

import android.inputmethodservice.InputMethodService
import android.text.InputType
import android.os.Build
import android.os.SystemClock
import android.view.KeyEvent
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.ExtractedTextRequest
import android.view.inputmethod.InputConnection
import dev.sebb.sebtype.core.NativeState
import java.text.BreakIterator
import java.util.Locale

/**
 * Standard English abbreviations whose trailing period does not end a sentence (#728).
 * Multi-period forms ("e.g.", "i.e.", "U.S.", "Ph.D.") and ellipses ("...") are handled structurally.
 */
private val NON_SENTENCE_ABBREVIATIONS = setOf(
    // Latin & general
    "etc", "vs", "v", "cf", "approx", "al", "eg", "ie", "viz", "ibid", "cit",
    "misc", "esp", "incl", "excl", "avg", "cont", "abbr", "abbrev",
    // Reference & publishing
    "fig", "no", "nos", "vol", "vols", "p", "pp", "ch", "sect", "eq", "eds", "tel", "ext",
    // Titles, honorifics, ranks & suffixes
    "mr", "mrs", "ms", "mx", "dr", "prof", "jr", "sr", "gov",
    "lt", "sgt", "cpl", "capt", "maj", "cmdr", "adm", "supt",
    "messrs", "mme", "mlle", "esq",
    // Companies, places & institutions
    "st", "inc", "ltd", "corp", "co", "ave", "blvd", "rd", "ln", "sq", "ste", "bldg", "mt",
    "dept", "univ", "assn", "intl", "natl", "govt",
    // Months & days (excluding common standalone words/names: Jan, Mar, May, Jun, Mon, Wed, Sat, Sun)
    "feb", "apr", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
    "tue", "tues", "thur", "thurs", "fri",
)

private fun isOpeningCapsPunct(c: Char): Boolean {
    if (c == '"' || c == '\'') return true
    val type = Character.getType(c)
    return type == Character.START_PUNCTUATION.toInt() || type == Character.INITIAL_QUOTE_PUNCTUATION.toInt()
}

private fun isClosingCapsPunct(c: Char): Boolean {
    if (c == '"' || c == '\'') return true
    val type = Character.getType(c)
    return type == Character.END_PUNCTUATION.toInt() || type == Character.FINAL_QUOTE_PUNCTUATION.toInt()
}

private fun isOnlyCapsPrefix(text: CharSequence): Boolean {
    var i = text.length
    while (i > 0 && isOpeningCapsPunct(text[i - 1])) i--
    while (i > 0 && (text[i - 1] == ' ' || text[i - 1] == '\t')) i--
    return i == 0
}

/**
 * Whether the period at [dotIndex] in [text] belongs to an ellipsis ("...") or a non-sentence-ending
 * abbreviation ("etc.", "vs.", "e.g.", "Mr.") rather than ending a sentence (#728).
 */
internal fun isNonSentencePeriod(text: CharSequence, dotIndex: Int, atStart: Boolean = true): Boolean {
    if (dotIndex !in text.indices || text[dotIndex] != '.') return false
    var start = dotIndex
    while (start > 0) {
        val cp = Character.codePointBefore(text, start)
        if (!Character.isLetter(cp)) break
        start -= Character.charCount(cp)
    }
    // Ellipsis ("...") or multi-period abbreviation / domain ("e.g.", "i.e.", "U.S.", "Ph.D.")
    if (start > 0 && text[start - 1] == '.') return true
    if (start == dotIndex) return false
    if (start > 0) {
        val prev = Character.codePointBefore(text, start)
        val type = Character.getType(prev)
        if (Character.isDigit(prev) || prev == '_'.code ||
            type == Character.NON_SPACING_MARK.toInt() ||
            type == Character.COMBINING_SPACING_MARK.toInt() ||
            type == Character.ENCLOSING_MARK.toInt()) return false
        if (prev == '\''.code || prev == '\u2019'.code || prev == '-'.code) {
            val beforePrev = start - Character.charCount(prev)
            if (beforePrev > 0 && Character.isLetterOrDigit(Character.codePointBefore(text, beforePrev))) return false
        }
    } else if (!atStart) {
        return false
    }
    return text.subSequence(start, dotIndex).toString().lowercase(Locale.ROOT) in NON_SENTENCE_ABBREVIATIONS
}

/**
 * Whether the next letter typed at [offset] in [text] should be auto-capitalised for [capsFlags]
 * (`TYPE_TEXT_FLAG_CAP_*`). Follows Android's `TextUtils.getCapsMode` semantics while suppressing
 * sentence-mode capitalisation after non-sentence-ending abbreviations and ellipses (#728).
 */
fun shouldCapitalise(text: CharSequence, capsFlags: Int, offset: Int = text.length, atStart: Boolean = true): Boolean {
    if (capsFlags == 0) return false
    if (capsFlags and InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS != 0) return true
    val words = capsFlags and InputType.TYPE_TEXT_FLAG_CAP_WORDS != 0
    val sentences = capsFlags and InputType.TYPE_TEXT_FLAG_CAP_SENTENCES != 0
    if (!words && !sentences) return false

    var i = offset.coerceIn(0, text.length)
    while (i > 0 && isOpeningCapsPunct(text[i - 1])) i--
    var j = i
    while (j > 0 && (text[j - 1] == ' ' || text[j - 1] == '\t')) j--

    if (j == 0) return atStart || (!sentences && i != j)
    if (text[j - 1] == '\n') return true
    if (i == j) return false
    if (!sentences) return true

    while (j > 0 && isClosingCapsPunct(text[j - 1])) j--
    if (j == 0) return false
    return when (text[j - 1]) {
        '!', '?' -> true
        '.' -> !isNonSentencePeriod(text, j - 1, atStart)
        else -> false
    }
}

/**
 * The text field, through its InputConnection: commits, the composing text, deletes and the enter key. It
 * keeps the selection it expects after its own edits, so a selection update it didn't cause (the user moved
 * the cursor) can be told apart, and the text it expects around it, so English's edits go in only where the
 * field still is as the engine knows it (#280). The ideas follow pristine AOSP's RichInputConnection
 * (Apache-2.0); the code is SebType's.
 */
class Editor(private val ime: InputMethodService?, private val target: InputConnection? = null) {
    private companion object {
        /** Delete's swipe looks this far back for words */
        const val MAX_SWIPE = 2000
        /** How much of the text before the cursor [around] reads for English's context */
        const val AROUND_BEFORE = 1000
        /** How much of the text either side of the selection [write] checks, besides the composing text */
        const val CHECK = 64
        /** How much of the text before the cursor [capsMode] reads when [model] isn't usable */
        const val CAPS_CONTEXT = 64
    }

    // [target]: a search in a panel takes the typing instead of the field (#281).
    private val ic: InputConnection? get() = target ?: ime?.currentInputConnection
    private var info: EditorInfo? = null
    private var kind = FieldKind.of(null)

    /**
     * English (#280): [write] checks the field before each edit, and an update whose composing text isn't the
     * one our edits left counts as the field's own change.
     */
    var checked = false

    /** The selection as the field last reported it, or as it will be after our own edits */
    var selStart = -1
        private set
    var selEnd = -1
        private set
    private var composing = false
    /** Where the composing text starts in the field, from the last update; -1 unknown */
    private var composeStart = -1
    /** The composing text's length in the field */
    private var composeLength = 0
    /** Our recent edits' updates, still to come: the selection and the composing text they leave (-1, -1: none) */
    private val expected = ArrayDeque<List<Int>>()
    /** The field's text that [composeRegion] made the composing text, until it changes */
    private var regionText: String? = null
    /** Where the user put the cursor inside the composing text at the last update, from its start; -1: not there */
    var movedInside = -1
        private set

    /**
     * The field as we expect it: the text around the selection as last read, with each of our own edits since
     * done to it as the field does them. [text]'s [start] to [end] is the selection, [region] the composing
     * text, and [offset] where [text] starts in the field (-1: the field can't say).
     */
    private class Model(var text: String, var start: Int, var end: Int, val offset: Int, val atStart: Boolean) {
        var region: IntRange? = null

        /** commitText's and setComposingText's edit: the composing text, else the selection, replaced */
        fun replace(with: String, compose: Boolean) {
            val r = region ?: (start until end)
            text = text.substring(0, r.first) + with + text.substring(r.last + 1)
            start = r.first + with.length
            end = start
            region = if (compose && with.isNotEmpty()) r.first until start else null
        }

        /** deleteSurroundingText's edit, [b] and [a] characters either side of the selection: false when it reaches past what we know */
        fun delete(b: Int, a: Int): Boolean {
            if (region != null || b > start || end + a > text.length) return false
            text = text.substring(0, start - b) + text.substring(start, end) + text.substring(end + a)
            start -= b
            end -= b
            return true
        }
    }
    private var model: Model? = null
    /** The field gave nothing when read: what is in it, and where, is unknown */
    private var blind = false
    /** The field says where its text starts in getSurroundingText (Android 12+): [check] reads that */
    private var surrounds = false
    /** Reused UI-thread break iterators so Backspace and Delete-swipe avoid per-key ICU allocations. */
    private val charBreaks by lazy { BreakIterator.getCharacterInstance() }
    private val wordBreaks by lazy { BreakIterator.getWordInstance() }

    /**
     * What an engine's [write] last committed, with the cursor right after it (or after our composing text right
     * after it) and nothing else done to the field since; else empty. 日本語's Undo takes back only that ([engineUndo], #379).
     */
    private var engineCommit = ""

    /** [model], or nothing known when [edit] can't say how the field changed */
    private inline fun model(edit: Model.() -> Boolean) {
        if (model?.edit() == false) model = null
    }

    /** The field's text around the cursor (English's context) as it is now, and whether a word may be reopened in it */
    class Around(val before: String, val after: String, val reopen: Boolean)

    /**
     * Reads the field's text around the cursor: where the field says its cursor is, read with the text, becomes
     * ours. A word may be reopened only where the field says so (#280): one is placed by the cursor. A field
     * that gives nothing is [blind]. When [needPosition] is false (CJK context), avoids pulling the entire
     * document via `getExtractedText()` if `getSurroundingText()` is unavailable.
     */
    fun around(needPosition: Boolean = true): Around {
        blind = false
        if (!needPosition) {
            val s = surroundingText(AROUND_BEFORE, 0)
            if (s != null) return Around(s.before, "", false)
            val before = ic?.getTextBeforeCursor(AROUND_BEFORE, 0)?.toString()
            if (before == null) {
                blind = true
                model = null
                return Around("", "", false)
            }
            return Around(before, "", false)
        }
        val s = read(AROUND_BEFORE, 64)
        if (s != null) return Around(s.before, s.after, s.start == s.end)
        val ic = ic
        val before = ic?.getTextBeforeCursor(AROUND_BEFORE, 0)?.toString()
        val after = ic?.getTextAfterCursor(64, 0)?.toString()
        val selected = if (selEnd > selStart) ic?.getSelectedText(0)?.toString() else ""
        if (before == null || after == null || selected == null) {
            blind = true
            model = null
            return Around("", "", false)
        }
        model = Model(before + selected + after, before.length, before.length + selected.length, -1, before.length < AROUND_BEFORE)
        return Around(before, after, false)
    }

    /** The field's text around the selection and where the selection is in the field, read at once */
    private class Snapshot(val before: String, val selected: String, val after: String, val start: Int, val end: Int)

    /**
     * Up to [before] and [after] characters around the selection, with where it is, in one read: a cursor read
     * apart from the text, or our own idea of it, can be older than the text (#280). Null when the field can't.
     */
    private fun snapshot(before: Int, after: Int): Snapshot? = surroundingText(before, after) ?: extracted(before, after)

    /** getSurroundingText, from a field that says where its text starts */
    private fun surroundingText(before: Int, after: Int): Snapshot? {
        if (Build.VERSION.SDK_INT < 31) return null
        val s = ic?.getSurroundingText(before, after, 0) ?: return null
        return if (s.offset >= 0) snapshot(s.text, s.selectionStart, s.selectionEnd, s.offset, before, after) else null
    }

    /** getExtractedText: the whole text */
    private fun extracted(before: Int, after: Int): Snapshot? {
        val e = ic?.getExtractedText(ExtractedTextRequest(), 0) ?: return null
        // A part of the text (one that changed) doesn't say where the selection is in the rest
        if (e.partialStartOffset != -1) return null
        return snapshot(e.text, e.selectionStart, e.selectionEnd, e.startOffset, before, after)
    }

    /** [text], which starts at [offset] in the field, with the selection from [a] to [b] in it */
    private fun snapshot(text: CharSequence?, a: Int, b: Int, offset: Int, before: Int, after: Int): Snapshot? {
        val t = text?.toString() ?: return null
        val start = minOf(a, b)
        val end = maxOf(a, b)
        if (offset < 0 || start < 0 || end > t.length) return null
        return Snapshot(t.substring(maxOf(0, start - before), start), t.substring(start, end), t.substring(end, minOf(t.length, end + after)), offset + start, offset + end)
    }

    /** [snapshot], which becomes what we expect of the field: the selection and the text */
    private fun read(before: Int, after: Int): Snapshot? {
        val surrounding = surroundingText(before, after)
        surrounds = surrounding != null
        val s = surrounding ?: extracted(before, after) ?: return null
        selStart = s.start
        selEnd = s.end
        val offset = s.start - s.before.length
        model = Model(s.before + s.selected + s.after, s.before.length, s.before.length + s.selected.length, offset, offset == 0)
        return s
    }

    /** What [check] found */
    private enum class Check { SAME, CHANGED, UNKNOWN }

    /** Whether the last [check] found the field's cursor where we have it: an edit may be placed by it */
    private var placed = false

    /**
     * Whether the field is as we expect it ([model]): the text either side of the selection, all the composing
     * text (setComposingText replaces it), and where the selection is when the field says. One read: with
     * getSurroundingText where the field says where its text starts, else the text before and after the cursor.
     */
    private fun check(): Check {
        placed = false
        if (blind) return Check.UNKNOWN
        val m = model ?: return Check.CHANGED
        val r = m.region
        val b = maxOf(minOf(CHECK, m.start), if (r != null) m.start - r.first else 0)
        val a = maxOf(minOf(CHECK, m.text.length - m.end), if (r != null) r.last + 1 - m.end else 0)
        if (b > m.start || m.end + a > m.text.length) return Check.CHANGED
        val before = m.text.substring(m.start - b, m.start)
        val selected = m.text.substring(m.start, m.end)
        val after = m.text.substring(m.end, m.end + a)
        if (surrounds) {
            val s = surroundingText(b, a) ?: return Check.UNKNOWN
            placed = s.start == selStart && s.end == selEnd && (m.offset < 0 || s.start == m.offset + m.start)
            return if (placed && s.before == before && s.selected == selected && s.after == after) Check.SAME else Check.CHANGED
        }
        val ic = ic ?: return Check.UNKNOWN
        val fieldBefore = ic.getTextBeforeCursor(b, 0)?.toString() ?: return Check.UNKNOWN
        val fieldAfter = ic.getTextAfterCursor(a, 0)?.toString() ?: return Check.UNKNOWN
        // A selection where none is expected shows in the text after the cursor
        val fieldSelected = if (selected.isEmpty()) "" else ic.getSelectedText(0)?.toString() ?: return Check.UNKNOWN
        return if (fieldBefore == before && fieldSelected == selected && fieldAfter == after) Check.SAME else Check.CHANGED
    }

    /**
     * The engine's edit [st] into the field, then [composition] as the composing text (null: as it is) and
     * [then], in one batch. English's edits of a range ([checked]: a word reopened, the text an undone correction
     * deletes) go in only where the field is as our edits left it ([check]) and that is known. False, with what
     * was composing left in the field as it is, when they can't: the engine must read the field again.
     */
    fun write(st: NativeState, composition: CharSequence?, then: (() -> Unit)? = null): Boolean {
        val kept = engineCommit
        beginBatch()
        try {
            val range = st.recompose || st.deleteBefore > 0 || st.deleteAfter > 0
            // Typing (a letter, a space, punctuation, a suggestion picked) goes in by the composing text and the
            // cursor and relies on the field's updates, as today's app does: a read before it would delay every
            // key. Taking the composing text away with nothing committed in its place is checked: it would erase
            // what is there.
            val edits = range || st.commitCursor != 0 || st.commit.isEmpty() && composition?.isEmpty() == true && composing
            val check = if (checked && edits) check() else Check.SAME
            if (check == Check.CHANGED || check == Check.UNKNOWN && range || st.recompose && !composeRegion(st.composeBefore, st.composeAfter)) {
                finishComposing()
                return false
            }
            if (st.deleteBefore > 0 || st.deleteAfter > 0) delete(st.deleteBefore, st.deleteAfter, known = checked)
            if (st.commit.isNotEmpty()) commit(st.commit)
            if (st.commitCursor != 0) moveCursor(st.commitCursor)
            if (composition != null) compose(composition)
            then?.invoke()
            engineCommit = when {
                // A partial conversion's commit too, with the rest still composing after it
                st.commit.isNotEmpty() && st.commitCursor == 0 && then == null -> st.commit
                range || st.commit.isNotEmpty() || !composition.isNullOrEmpty() || then != null -> ""
                else -> kept
            }
            return true
        } finally {
            placed = false
            endBatch()
        }
    }

    fun start(info: EditorInfo, kind: FieldKind) {
        engineCommit = ""
        this.info = info
        this.kind = kind
        selStart = info.initialSelStart
        selEnd = info.initialSelEnd
        composing = false
        composeStart = -1
        regionText = null
        expected.clear()
        model = null
        blind = false
        // A swipe going on was in the field before
        swipe?.dead = true
    }

    /** A terminal or other field that takes raw key events rather than text */
    private val raw get() = (info?.inputType ?: 0) and InputType.TYPE_MASK_CLASS == InputType.TYPE_NULL

    fun commit(text: String) {
        if (text.isEmpty()) return
        val ic = ic ?: return
        if (raw && text == "\n") return key(KeyEvent.KEYCODE_ENTER)
        engineCommit = ""
        val start = if (composing && composeStart >= 0) composeStart else selStart
        ic.commitText(text, 1)
        model { replace(text, compose = false); true }
        composing = false
        regionText = null
        if (start >= 0) expect(start + text.length)
    }

    /** Shows [text] as the composing text (日本語's conversion), or removes it when empty. */
    fun compose(text: CharSequence) {
        val ic = ic ?: return
        if (text.isEmpty() && !composing) return
        // The field's own text, marked as it is: the cursor stays where it is in it
        if (text.toString() == regionText.also { regionText = null }) return
        if (!composing) composeStart = selStart // a new composing text starts at the cursor
        ic.setComposingText(text, 1)
        model { replace(text.toString(), compose = true); true }
        composing = text.isNotEmpty()
        composeLength = text.length
        if (composeStart >= 0) expect(composeStart + text.length)
    }

    /** Leaves the composing text in the field as typed text. */
    fun finishComposing() {
        if (!composing) return
        ic?.finishComposingText()
        model { region = null; true }
        composing = false
        regionText = null
        if (selStart >= 0) expect(selStart)
    }

    /**
     * Makes the field's text from [before] characters (code points) before the cursor to [after] after it the
     * composing text, as it is (English reopening a word); with neither, the composing text ends where it is.
     * False, and nothing marked, when the field's cursor isn't ours: the region is placed by it (#280).
     */
    private fun composeRegion(before: Int, after: Int): Boolean {
        if (before == 0 && after == 0) return true.also { finishComposing() }
        val ic = ic ?: return false
        // Where [check] has just found the cursor ours, the text is the model's; else one read finds both
        val m = model
        val s = if (placed && m != null) Snapshot(m.text.substring(0, m.start), "", m.text.substring(m.end), selStart, selEnd)
            else snapshot(2 * before, 2 * after)?.takeIf { it.start == selStart } ?: return false
        if (s.start != s.end) return false
        val b = s.before.length - s.before.offsetByCodePoints(s.before.length, -minOf(before, s.before.codePointCount(0, s.before.length)))
        val a = s.after.offsetByCodePoints(0, minOf(after, s.after.codePointCount(0, s.after.length)))
        ic.setComposingRegion(selStart - b, selStart + a)
        model { (start - b >= 0 && start + a <= text.length).also { if (it) region = (start - b) until (start + a) } }
        composing = true
        composeStart = selStart - b
        composeLength = b + a
        regionText = s.before.takeLast(b) + s.after.take(a)
        expect(selStart)
        return true
    }

    /** Backspace: the selection, else the character (a whole emoji or accented letter) before the cursor. */
    fun deleteBefore() {
        val ic = ic ?: return
        engineCommit = ""
        if (selEnd > selStart && selStart >= 0) {
            ic.commitText("", 1)
            model { replace("", compose = false); true }
            expect(selStart)
            return
        }
        val before = ic.getTextBeforeCursor(32, 0)
        if (raw || before.isNullOrEmpty()) return key(KeyEvent.KEYCODE_DEL)
        charBreaks.setText(before.toString())
        val last = charBreaks.preceding(before.length).coerceAtLeast(0)
        val n = before.length - last
        ic.deleteSurroundingText(n, 0)
        model { delete(n, 0) }
        if (selStart >= 0) expect(selStart - n)
    }

    /**
     * An engine's edit around a commit: characters (code points) before and after the cursor, counted in
     * [model]'s text when [write] has just found it the field's ([known]), else in the field's.
     */
    private fun delete(before: Int, after: Int, known: Boolean) {
        val ic = ic ?: return
        val m = model?.takeIf { known }
        // Unchecked (日本語's Undo of a partial conversion), the field deletes before the composing text, which
        // moves back with it
        val skip = if (m == null && composing) composeLength else 0
        val text = m?.text?.substring(0, m.start) ?: ic.getTextBeforeCursor(2 * before + skip, 0)?.toString().orEmpty().dropLast(skip)
        // The cursor moves back by the UTF-16 length of what goes.
        val gone = text.length - text.offsetByCodePoints(text.length, -minOf(before, text.codePointCount(0, text.length)))
        ic.deleteSurroundingTextInCodePoints(before, after)
        if (skip > 0 && composeStart >= 0) composeStart -= gone
        if (m != null) {
            val rest = m.text.substring(m.end)
            model { delete(gone, rest.offsetByCodePoints(0, minOf(after, rest.codePointCount(0, rest.length)))) }
        } else model = null
        if (selStart >= 0) expect(selStart - gone)
    }

    /** The field's text before the cursor (up to [max] characters): English's context. */
    fun textBefore(max: Int = 1000): String = ic?.getTextBeforeCursor(max, 0)?.toString().orEmpty()

    /** The field's text before the cursor, or null if the InputConnection cannot supply it. */
    fun textBeforeOrNull(max: Int = 1000): String? = ic?.getTextBeforeCursor(max, 0)?.toString()

    /** Whether [knownBefore] and [capsMode] can be answered from the local [model] with zero IPC. */
    fun hasKnownModel(): Boolean = model?.let { checked && it.start == it.end } == true

    /** The start of the field's text after the cursor: the rest of a word English reopens. */
    fun textAfter(max: Int = 64): String = ic?.getTextAfterCursor(max, 0)?.toString().orEmpty()

    /** The text before the cursor (up to [max] characters) as English's checked edits left it, with no read; else the field's */
    fun knownBefore(max: Int): String {
        val m = model?.takeIf { checked && it.start == it.end } ?: return textBefore(max)
        return m.text.substring(maxOf(0, m.start - max), m.start)
    }

    /** Moves the cursor [by] characters from where it is (Mozc puts it between a pair of brackets). */
    fun moveCursor(by: Int) {
        if (by == 0 || selStart < 0) return
        val at = (selStart + by).coerceAtLeast(0)
        ic?.setSelection(at, at)
        model = null
        engineCommit = ""
        expect(at)
    }

    /**
     * Moves the cursor [by] characters (whole code points), as far as the text goes: the space bar's swipe. Each
     * step goes from where a read of the field finds the cursor, not where we last had it (#325); a field that
     * can't say where its cursor is gets arrow keys.
     */
    fun moveBy(by: Int) {
        engineCommit = ""
        val ic = ic ?: return
        val s = snapshot(maxOf(0, -2 * by), maxOf(0, 2 * by))
        if (s == null) {
            repeat(kotlin.math.abs(by)) { key(if (by < 0) KeyEvent.KEYCODE_DPAD_LEFT else KeyEvent.KEYCODE_DPAD_RIGHT) }
            return
        }
        val at = if (by < 0) s.start - (s.before.length - s.before.offsetByCodePoints(s.before.length, -minOf(-by, s.before.codePointCount(0, s.before.length))))
            else s.end + s.after.offsetByCodePoints(0, minOf(by, s.after.codePointCount(0, s.after.length)))
        ic.setSelection(at, at)
        model = null
        expect(at)
    }

    /**
     * Delete's swipe so far: where it started ([end], -1 where the field can't say), the selection's start our
     * last step left, the text before [end] as last read, and how far back in the field its words may go
     * ([floor]). Where the field can't say, the most [words] a step reached. [dead]: the field changed, the
     * rest of the swipe does nothing.
     */
    private class Swipe(val end: Int, var start: Int, var text: String, val floor: Int) {
        var dead = false
        var words = 0
    }
    private var swipe: Swipe? = null

    /**
     * Delete's swipe: selects [words] words before the cursor (none: back to the cursor), deleted when [done]
     * with some selected; a cancelled touch is done with none. Each step reads the field first and goes ahead
     * only where it is as the steps before left it: an edit or a cursor move since ends the swipe, and the words
     * are found in the text read (#325), no further back than the first read found. Let go, what the last step
     * selected goes. A field that can't say where its cursor is gets a Backspace for each step further, at once,
     * as today's app does there: without the cursor's place, nothing tells where the text read starts.
     */
    fun selectWordsBefore(words: Int, done: Boolean) {
        engineCommit = ""
        val ic = ic ?: return
        val w = swipe
        if (done) swipe = null
        if (w?.dead == true) return
        val s = snapshot(MAX_SWIPE, 0)
        // The field said where its cursor is at one step and not at another
        if (w != null && (w.end < 0) != (s == null)) return run { w.dead = !done }
        if (s == null) {
            val sw = w ?: Swipe(-1, -1, "", 0).also { if (!done) swipe = it }
            // The field's own Backspace: without its cursor's place, a selection in it can't be seen either
            repeat(words - sw.words) { key(KeyEvent.KEYCODE_DEL) }
            sw.words = maxOf(sw.words, words)
            return
        }
        // The text before where the swipe started: with the selection our last step left in it
        val text = s.before + (if (w != null) s.selected else "")
        if (w != null) {
            // The text read can start further back than the last
            val n = minOf(w.text.length, text.length)
            if (s.start != w.start || s.end != w.end || text.takeLast(n) != w.text.takeLast(n)) return run { w.dead = !done }
        }
        model = null
        val end = w?.end ?: s.start
        if (done) {
            if (w == null) return
            beginBatch()
            if (words > 0 && w.start < end) {
                // A word the field marked as composing would go in the selection's place
                ic.finishComposingText()
                composing = false
                ic.setSelection(w.start, end)
                ic.commitText("", 1)
                expect(w.start)
            } else {
                ic.setSelection(end, end)
                expect(end)
            }
            endBatch()
            return
        }
        // Where the text read starts in the field, and how far back its words may go: no further than the first
        // read, nor than this one
        val textStart = end - text.length
        val readFloor = textStart + floor(text, textStart == 0)
        val floor = maxOf(w?.floor ?: readFloor, readFloor)
        val start = maxOf(textStart + wordsStart(text, words), floor)
        ic.setSelection(start, end)
        expect(start, end)
        swipe = (w ?: Swipe(end, end, text, floor)).also { it.start = start; it.text = text }
    }

    /**
     * How far back in [text] the words may go: to its start where that is the field's ([whole]); else a read
     * cut at its limit can start inside a word or any character cluster (a flag, a skin tone, a ZWJ sequence),
     * so no further back than the end of the cluster its first whitespace is in (CR LF, a space with an accent).
     * That end is the field's: it depends only on the whitespace and what follows, all in the read, and no
     * cluster reaches back across whitespace. A read without any can't show where a word starts: nothing of it goes.
     */
    private fun floor(text: String, whole: Boolean): Int {
        if (whole) return 0
        val i = text.indexOfFirst { it.isWhitespace() }
        if (i < 0) return text.length
        charBreaks.setText(text)
        return charBreaks.following(i)
    }

    /**
     * Where [words] words before the end of [text] start, with the spaces after each. Words are the
     * system's word breaks, as today's delete does: Chinese and Japanese, written without spaces, go a word
     * (or a punctuation mark) at a time rather than a sentence.
     */
    private fun wordsStart(text: String, words: Int): Int {
        wordBreaks.setText(text)
        var i = text.length
        repeat(words) {
            while (i > 0 && text[i - 1].isWhitespace()) i--
            if (i > 0) i = wordBreaks.preceding(i).coerceAtLeast(0)
        }
        return i
    }

    fun enter() {
        engineCommit = ""
        when (kind.enter) {
            FieldKind.Enter.NEWLINE -> commit("\n")
            // The app's own action: its actionId, whatever it is (the old app's InputLogic)
            FieldKind.Enter.CUSTOM -> ic?.performEditorAction(info!!.actionId)
            else -> ic?.performEditorAction(info!!.imeOptions and EditorInfo.IME_MASK_ACTION)
        }
    }

    /**
     * Whether the next letter starts a sentence (or a word, as the field asks): English's automatic Shift. From
     * the text English's checked edits left, as today's app does from its own copy, with no read; else from
     * the field's text before the cursor (or its own caps mode if the field is unreadable), using the same
     * abbreviation-aware rule as typed-letter casing (#728).
     */
    fun capsMode(prefetchedBefore: String? = null, prefetchedLimit: Int = CAPS_CONTEXT): Boolean {
        val flags = capsFlags
        if (flags == 0) return false
        if (flags and InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS != 0) return true
        val m = model?.takeIf { checked && it.start == it.end }
        if (m != null) return shouldCapitalise(m.text, flags, m.start, m.atStart)
        val limit = if (prefetchedBefore != null) prefetchedLimit else CAPS_CONTEXT
        val before = prefetchedBefore ?: ic?.getTextBeforeCursor(CAPS_CONTEXT, 0)?.toString()
        if (before != null) {
            val atStart = before.length < limit
            if (!atStart && isOnlyCapsPrefix(before)) return (ic?.getCursorCapsMode(flags) ?: 0) != 0
            return shouldCapitalise(before, flags, before.length, atStart)
        }
        return (ic?.getCursorCapsMode(flags) ?: 0) != 0
    }

    /** The capitals the field asks for (TextUtils.getCapsMode's modes), 0 for none */
    val capsFlags: Int get() {
        val type = info?.inputType ?: return 0
        if (type and InputType.TYPE_MASK_CLASS != InputType.TYPE_CLASS_TEXT) return 0
        return type and (InputType.TYPE_TEXT_FLAG_CAP_SENTENCES or InputType.TYPE_TEXT_FLAG_CAP_WORDS or
            InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS)
    }

    /** A key event: what it does to the text is the field's, so what we expect of it is gone */
    private fun key(code: Int) {
        model = null
        engineCommit = ""
        if (target == null) ime?.sendDownUpKeyEvents(code)
    }

    /**
     * 日本語's Undo as Mozc answered it ([st], #379), written when it undid something: the reading of the
     * conversion it committed back in its place, or a step back in what is being typed. False, with nothing
     * written, when it changed nothing ([preedit]: what was being typed before it), or would delete other text
     * than its own commit right before the cursor ([engineCommit]): the app's undo goes instead.
     */
    fun engineUndo(st: NativeState, composition: CharSequence, preedit: String): Boolean {
        val deletes = st.deleteBefore > 0 || st.deleteAfter > 0
        if (!st.taken || !deletes && st.commit.isEmpty() && st.preedit == preedit) return false
        val c = engineCommit
        // What is composing after the commit (a partial conversion's rest), with the cursor at its end
        val after = if (composing) composeLength else 0
        if (deletes && (st.deleteAfter > 0 || selEnd != selStart || c.isEmpty() ||
                composing && selStart != composeStart + composeLength || c.codePointCount(0, c.length) != st.deleteBefore ||
                textBefore(c.length + after).dropLast(after) != c)) return false
        return write(st, composition)
    }

    /** Undo (Ctrl+Z) and redo (Ctrl+Shift+Z): the field's own, as a hardware keyboard sends them */
    fun undo(redo: Boolean) {
        model = null
        engineCommit = ""
        val meta = KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON or (if (redo) KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_LEFT_ON else 0)
        val now = SystemClock.uptimeMillis()
        ic?.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_Z, 0, meta))
        ic?.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, KeyEvent.KEYCODE_Z, 0, meta))
    }

    /** Select all, cut, copy or paste ([android.R.id]'s), as the field's own menu does them */
    fun menuAction(id: Int) {
        model = null
        engineCommit = ""
        ic?.performContextMenuAction(id)
    }

    private fun expect(at: Int, end: Int = at) {
        selStart = at
        selEnd = end
        expected.addLast(listOf(at, end, if (composing) composeStart else -1, if (composing) composeStart + composeLength else -1))
        if (expected.size > 64) expected.removeFirst()
    }

    /**
     * The field's selection changed; true when the user moved it (or the app changed the text): out of the
     * composing text, or to a place none of our recent edits put it. Updates come late, in order: one for
     * the last letter of a word can arrive after the word's commit, while the next word already composes.
     * Where [checked], one of ours must also have the composing text where our edit left it: an app that
     * dropped or moved it changed the field (#280).
     */
    fun selectionChanged(newStart: Int, newEnd: Int, candidatesStart: Int, candidatesEnd: Int): Boolean {
        val out = candidatesStart >= 0 && (newStart < candidatesStart || newEnd > candidatesEnd)
        val ours = if (out) -1 else expected.indexOfFirst {
            it[0] == newStart && it[1] == newEnd && (!checked || it[2] == candidatesStart && it[3] == candidatesEnd)
        }
        if (ours >= 0) {
            repeat(ours) { expected.removeFirst() } // the edits before it were reported already
            movedInside = -1
            return false
        }
        // Where our edit left the selection, but not the composing text
        val moved = !out && expected.any { it[0] == newStart && it[1] == newEnd }
        // Not ours: the edits still to be reported were placed by the cursor as we had it, so where they leave
        // it can't be told any more; one of those places may be where the user goes next (#280).
        val quiet = expected.isEmpty()
        expected.clear()
        // At the composing text's end is where our own typing leaves it (a field that gave no cursor at the start)
        movedInside = if (!out && composing && candidatesStart >= 0 && newStart == newEnd && quiet &&
            newStart != candidatesEnd) newStart - candidatesStart else -1
        selStart = newStart
        selEnd = newEnd
        if (composing && candidatesStart >= 0) composeStart = candidatesStart
        // A field that gave no cursor at the start: our composing text is where it says.
        val external = out || moved || !(composing && candidatesStart >= 0 && quiet)
        // The user's cursor in the word being typed; else what the field has is to be read again
        if (movedInside >= 0) model { region?.let { start = it.first + movedInside; end = start } != null }
        else if (external) model = null
        if (external) engineCommit = ""
        return external
    }

    fun beginBatch() = ic?.beginBatchEdit()
    fun endBatch() = ic?.endBatchEdit()
}
