package dev.sebb.sebtype

import dev.sebb.sebtype.Layout.Code
import dev.sebb.sebtype.core.NativeCore
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WaitingKeysTest {
    /** The keyboard around the queue: what reaches the field, in order, and the edits still waiting for the engine. */
    private class Keyboard {
        val field = StringBuilder()
        val shifts = ArrayList<Boolean?>()
        var ready = true
        var english = true
        val engine = ArrayDeque<() -> Unit>()
        // As the keyboard's dispatch: the globe switches language, other languages drop English's Shift
        val q = WaitingKeys({ ready }, { feed(it) }, {})

        fun feed(key: WaitingKeys.Key) {
            if (key.code == Code.GLOBE) english = !english
            field.append(if (english) key.text else withoutEnglishShift(key.text, key.userShift))
            shifts += key.userShift
        }

        /** A key tapped: held, or typed at once */
        fun tap(text: String, userShift: Boolean? = null, chineseStarting: Boolean = false, code: Code = Code.TEXT, alternate: Boolean = false) {
            val key = WaitingKeys.Key(code, text, 1, 2, userShift, alternate = alternate)
            if (!q.hold(key, chineseStarting)) feed(key)
        }

        /** An edit that puts [text] in once the engine answers (finishTyping) */
        fun edit(text: String) = q.switch { finish -> engine.addLast { finish { field.append(text) } } }

        /** Any other action that reaches the field (a chip, a swipe), shown as [text] */
        fun action(text: String) = q.run { field.append(text) }

        fun engineAnswers() = engine.removeFirst()()
    }

    /** #351: a search closes, Rime gets ready before the close's reset, then n is tapped: it waits for the reset. */
    @Test
    fun keyAfterReadyWaitsForPendingSwitch() {
        val k = Keyboard()
        k.edit("|")
        k.tap("n")
        assertEquals("", k.field.toString())
        k.engineAnswers()
        assertEquals("|n", k.field.toString())
    }

    /** #351: paste, a, paste, both pastes still waiting for the engine: x a x, not x x a. */
    @Test
    fun editsAndKeysKeepTheirOrder() {
        val k = Keyboard()
        k.edit("x")
        k.tap("a")
        k.edit("x")
        while (k.engine.isNotEmpty()) k.engineAnswers()
        assertEquals("xax", k.field.toString())
        k.tap("b")
        assertEquals("xaxb", k.field.toString())
    }

    /** #351: each key waiting replays with the Shift it was tapped with: H then i, not the last tap's for both. */
    @Test
    fun waitingKeysKeepTheirShift() {
        val k = Keyboard()
        k.edit("")
        k.tap("H", userShift = true)
        k.tap("i")
        k.engineAnswers()
        assertEquals(listOf(true, null), k.shifts)
    }

    /** #351: letters typed while Rime starts wait, with what follows them, and leave the reading they type. */
    @Test
    fun keysWaitForRimeInOrder() {
        val k = Keyboard()
        k.ready = false
        k.tap(" ", code = Code.SPACE, chineseStarting = true)
        for (ch in "ranh") k.tap("$ch", chineseStarting = true)
        k.tap("", code = Code.DELETE)
        assertEquals("ran", k.q.reading())
        k.q.drain()
        assertEquals(" ", k.field.toString())
        k.ready = true
        k.q.drain()
        assertEquals(" ranh", k.field.toString())
        // Rime ready, nothing waiting, no edit pending: keys go straight to it
        assertFalse(k.q.hold(WaitingKeys.Key(Code.TEXT, "n", 0, 0, false), chineseStarting = false))
    }

    /** #739: 9-key Chinese digit taps while Chinese starts wait in order and build the preedit reading. */
    @Test
    fun nineKeyChineseDigitsWaitForEngineAndTrackReading() {
        val k = Keyboard()
        k.ready = false
        for (ch in "94") k.tap("$ch", chineseStarting = true, code = Code.T9)
        assertTrue(k.q.hasComposing())
        k.tap("@", chineseStarting = true, code = Code.T9_SEP)
        for (ch in "26") k.tap("$ch", chineseStarting = true, code = Code.T9)
        assertEquals("94'26", k.q.reading())
        k.tap("", chineseStarting = true, code = Code.DELETE)
        assertEquals("94'2", k.q.reading())
        assertTrue(k.q.hasComposing())
        k.tap(",", chineseStarting = true, code = Code.T9_CLEAR)
        assertEquals("", k.q.reading())
        assertFalse(k.q.hasComposing())
        assertTrue(k.q.hasKeys())
        k.tap("2", chineseStarting = true, code = Code.T9)
        assertEquals("2", k.q.reading())
        assertTrue(k.q.hasComposing())
        k.tap("-", chineseStarting = true, code = Code.TEXT, alternate = true)
        assertEquals("", k.q.reading())
        assertFalse(k.q.hasComposing())
        k.ready = true
        k.q.drain()
        assertEquals("94@26,2-", k.field.toString())
    }

    /** #739: page switches wait behind queued startup digits so setKeys(KEYS_LETTERS) never overtakes them. */
    @Test
    fun nineKeyPageSwitchWaitsBehindStartupDigits() {
        val k = Keyboard()
        k.ready = false
        // With nothing queued yet, page switches and long-press alternates run immediately even while Chinese starts.
        k.tap("[D]", chineseStarting = true, code = Code.DIGITS)
        k.tap("[L]", chineseStarting = true, code = Code.LETTERS)
        k.tap("-", chineseStarting = true, code = Code.TEXT, alternate = true)
        assertEquals("[D][L]-", k.field.toString())
        assertFalse(k.q.hasKeys())
        assertTrue(k.q.idle)

        // Once a startup 9-key digit is held, subsequent page switches wait in order behind it.
        k.tap("6", chineseStarting = true, code = Code.T9)
        assertTrue(k.q.hasComposing())
        assertFalse(k.q.idle)
        k.tap("[D]", chineseStarting = true, code = Code.DIGITS)
        k.tap("[S]", chineseStarting = true, code = Code.SYMBOLS)
        assertEquals("[D][L]-", k.field.toString())
        assertFalse(k.q.hasComposing())

        k.ready = true
        k.q.drain()
        assertEquals("[D][L]-6[D][S]", k.field.toString())
        assertTrue(k.q.idle)
    }

    /** #351: two pastes queued behind keys waiting for Rime, then a new field: neither lands, in either field. */
    @Test
    fun newFieldDropsQueuedEdits() {
        val k = Keyboard()
        k.ready = false
        k.tap("n", chineseStarting = true)
        k.edit("x")
        k.edit("y")
        k.q.cancel()
        k.ready = true
        k.q.drain()
        while (k.engine.isNotEmpty()) k.engineAnswers()
        assertEquals("", k.field.toString())
        assertFalse(k.q.hasKeys())
    }

    /** #351: a paste under way when the field changes lands nowhere, and starts nothing queued before the change. */
    @Test
    fun editUnderWayLandsNowhereAfterNewField() {
        val k = Keyboard()
        k.edit("x")
        k.edit("y")
        k.q.cancel()
        k.engineAnswers()
        assertEquals("", k.field.toString())
        assertTrue(k.engine.isEmpty())
        // The new field types at once
        k.tap("a")
        assertEquals("a", k.field.toString())
    }

    /** #351: 日本語, a paste pending: ka, Enter, then あ→ア: the chip waits for the keys, so か is committed, not カ. */
    @Test
    fun chipWaitsForKeysBeforeIt() {
        val k = Keyboard()
        k.edit("|")
        k.tap("k")
        k.tap("a")
        k.tap("\n", code = Code.ENTER)
        k.action("[ア]")
        k.engineAnswers()
        assertEquals("|ka\n[ア]", k.field.toString())
    }

    /** #351: English, a paste pending: a, then a Space swipe left: the cursor moves after a is typed. */
    @Test
    fun swipeWaitsForKeysBeforeIt() {
        val k = Keyboard()
        k.edit("x")
        k.tap("a")
        k.action("<")
        k.engineAnswers()
        assertEquals("xa<", k.field.toString())
        // Nothing waiting: an action runs at once
        k.action(">")
        assertEquals("xa<>", k.field.toString())
    }

    /** #351: a paste pending, a, then the globe: the paste lands, a goes in the old language, then the switch. */
    @Test
    fun globeWaitsItsTurn() {
        val k = Keyboard()
        k.edit("x")
        k.tap("a")
        k.tap("🌐", code = Code.GLOBE)
        k.engineAnswers()
        assertEquals("xa🌐", k.field.toString())
        // Nothing waiting: the globe switches at once
        k.tap("🌐", code = Code.GLOBE)
        assertEquals("xa🌐🌐", k.field.toString())
    }

    /** #351: English's auto Shift on, a paste pending, globe, R (auto Shift) and R (the user's): r and R in 中文. */
    @Test
    fun keysAfterGlobeDropEnglishShift() {
        val k = Keyboard()
        k.edit("x")
        k.tap("🌐", code = Code.GLOBE)
        k.tap("R")
        k.tap("R", userShift = true)
        k.engineAnswers()
        assertEquals("x🌐rR", k.field.toString())
        assertFalse(k.english)
    }

    /** #479: Shift turned off at the start of a sentence types the letter in lower case, as the keys show. */
    @Test
    fun shiftOffCancelsTheFieldsCapital() {
        assertEquals("h", englishLetter("h", userShift = false) { true })
        assertEquals("H", englishLetter("h", userShift = null) { true })
        assertEquals("h", englishLetter("H", userShift = null) { false })
        assertEquals("H", englishLetter("H", userShift = true) { false })
    }

    /** #379: 日本語's Undo is Mozc's, even while typing, so a conversion committed comes back; elsewhere the app's after what is typed goes in. */
    @Test
    fun undoInJapaneseGoesToMozc() {
        assertEquals(EndTyping.UNDO, endTyping(NativeCore.JAPANESE, composing = false, undo = true))
        assertEquals(EndTyping.UNDO, endTyping(NativeCore.JAPANESE, composing = true, undo = true))
        assertEquals(EndTyping.FLUSH, endTyping(NativeCore.JAPANESE, composing = true, undo = false))
        assertEquals(EndTyping.FLUSH, endTyping(NativeCore.ENGLISH, composing = true, undo = true))
        assertEquals(EndTyping.CLEAR, endTyping(NativeCore.CHINESE, composing = true, undo = true))
        assertEquals(EndTyping.CLEAR, endTyping(NativeCore.WUBI, composing = true, undo = true))
        assertEquals(EndTyping.CLEAR, endTyping(NativeCore.WUBI, composing = true, undo = false))
        assertEquals(EndTyping.NOTHING, endTyping(NativeCore.WUBI, composing = false, undo = true))
        assertEquals(EndTyping.NOTHING, endTyping(NativeCore.ENGLISH, composing = false, undo = true))
    }

    /** #526: quick switch toggles English ⇄ the last other language; off, or without English, the globe cycles. */
    @Test
    fun globeTapTogglesEnglishAndTheLastOther() {
        val en = NativeCore.ENGLISH
        val zh = NativeCore.CHINESE
        val wb = NativeCore.WUBI
        val ja = NativeCore.JAPANESE
        val all = listOf(en, zh, ja)
        val withWubi = listOf(en, zh, wb, ja)
        assertEquals(zh, globeTarget(all, en, quick = true, last = en)) // none used yet: the first other one
        assertEquals(en, globeTarget(all, zh, quick = true, last = zh))
        assertEquals(ja, globeTarget(all, en, quick = true, last = ja))
        assertEquals(en, globeTarget(all, ja, quick = true, last = ja))
        // Pinyin and Wubi enabled simultaneously: quick switch toggles EN ⇄ Wubi, off cycles all four.
        assertEquals(wb, globeTarget(withWubi, en, quick = true, last = wb))
        assertEquals(en, globeTarget(withWubi, wb, quick = true, last = wb))
        assertEquals(wb, globeTarget(withWubi, zh, quick = false, last = zh))
        assertEquals(ja, globeTarget(withWubi, wb, quick = false, last = wb))
        // The last one turned off since, or the only other one on
        assertEquals(zh, globeTarget(listOf(en, zh), en, quick = true, last = ja))
        assertEquals(en, globeTarget(listOf(en), en, quick = true, last = zh))
        // Off: the order, as before
        assertEquals(ja, globeTarget(all, zh, quick = false, last = zh))
        assertEquals(en, globeTarget(all, ja, quick = false, last = ja))
        assertEquals(zh, globeTarget(all, en, quick = false, last = ja))
        // English off: the other two in turn
        assertEquals(zh, globeTarget(listOf(ja, zh), ja, quick = true, last = ja))
    }

    /** #526: an install updated while in 日本語 (no last other saved) returns to 日本語 after a tap to English. */
    @Test
    fun theLanguageLeftForEnglishIsTheLastOther() {
        val en = NativeCore.ENGLISH
        val zh = NativeCore.CHINESE
        val wb = NativeCore.WUBI
        val ja = NativeCore.JAPANESE
        assertEquals(ja, lastOther(ja, en, last = en)) // 日 -> EN, nothing saved before
        assertEquals(ja, globeTarget(listOf(en, zh, ja), en, quick = true, last = lastOther(ja, en, last = en)))
        assertEquals(zh, lastOther(en, zh, last = ja))
        assertEquals(wb, lastOther(zh, wb, last = zh))
        assertEquals(wb, lastOther(wb, en, last = zh))
        assertEquals(zh, lastOther(ja, zh, last = ja))
        assertEquals(ja, lastOther(en, en, last = ja))
    }

    /** #526: a language turned off while the keyboard runs gives way to English, or the first one on. */
    @Test
    fun aLanguageTurnedOffGivesWay() {
        val en = NativeCore.ENGLISH
        val zh = NativeCore.CHINESE
        val wb = NativeCore.WUBI
        val ja = NativeCore.JAPANESE
        assertEquals(ja, onLanguage(ja, listOf(en, zh, ja)))
        assertEquals(wb, onLanguage(wb, listOf(en, zh, wb, ja)))
        assertEquals(en, onLanguage(wb, listOf(en, zh, ja)))
        assertEquals(en, onLanguage(ja, listOf(en, zh)))
        assertEquals(zh, onLanguage(en, listOf(zh, ja)))
    }
}
