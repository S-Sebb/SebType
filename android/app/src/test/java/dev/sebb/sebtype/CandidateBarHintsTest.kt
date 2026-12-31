package dev.sebb.sebtype

import dev.sebb.sebtype.core.NativeCandidatePage
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.core.NativeState
import org.junit.Assert.*
import org.junit.Test

class CandidateBarHintsTest {
    @Test fun onlyWubiDisplaysNativeHintsAndLearnedMarkers() {
        fun shown(lang: Int) = displayCandidateDetails(
            lang, arrayOf("khlg", "~tf"), booleanArrayOf(true, true), emojiAt = 1, count = 3,
        )
        val wubi = shown(NativeCore.WUBI)
        assertEquals(listOf("khlg", "", "~tf"), wubi.comments)
        assertArrayEquals(booleanArrayOf(true, false, true), wubi.learned)
        for (lang in listOf(NativeCore.CHINESE, NativeCore.ENGLISH, NativeCore.JAPANESE)) {
            val plain = shown(lang)
            assertTrue(plain.comments.isEmpty())
            assertTrue(plain.learned.isEmpty())
        }
    }

    @Test fun emojiInsertsAnUnmarkedSlotWithoutLosingTheSuffix() {
        val original = CandidateDetails(listOf("a", "", "b"), booleanArrayOf(true, false, true))
        val shown = original.withEmoji(2, 4)
        assertEquals(listOf("a", "", "", "b"), shown.comments)
        assertArrayEquals(booleanArrayOf(true, false, false, true), shown.learned)
        assertSame(original, original.withEmoji(-1, 3))
        assertEquals(listOf(""), CandidateDetails(emptyList(), BooleanArray(0)).withEmoji(0, 1).comments)
    }

    @Test fun expansionReusesOnlyUnchangedMetadataAndRetainsTailAcrossRefresh() {
        val full = NativeCandidatePage(Array(128) { "字$it" }, Array(128) { "~tf" }, BooleanArray(128) { it % 2 == 0 })
        fun snapshot() = NativeState(false, "", 0, 0, 0, false, 0, 0, emptyArray(), BooleanArray(0), 0,
            full.candidates.take(32).toTypedArray(), 0, hasMoreCandidates = true,
            candidateComments = full.comments.take(32).toTypedArray(), candidateLearned = full.learned.copyOf(32))
        val state = snapshot()
        assertSame(full, full.withUpdatedPrefix(state))
        state.candidateComments[0] = "khlg"
        state.candidateLearned[31] = true
        val refreshed = full.withUpdatedPrefix(state)
        assertEquals("khlg", refreshed.comments[0])
        assertTrue(refreshed.learned[31])
        assertEquals("~tf", refreshed.comments[32])
        assertTrue(refreshed.learned[32])
        assertFalse(full.learned[31])
        val sparse = NativeCandidatePage(full.candidates, emptyArray(), BooleanArray(0)).withUpdatedPrefix(state)
        assertEquals("", sparse.comments[32])
        assertFalse(sparse.learned[32])
        assertFalse(CandidateDetails(emptyList(), booleanArrayOf(true))
            .matchesPrefix(CandidateDetails(emptyList(), BooleanArray(0)), 1))
    }

    @Test fun longHintsEllipsizeAtReadableScaleAndTinyCellsFallBackToDotOnly() {
        fun layout(width: Float, learned: Boolean) =
            candidateHint("環境依存文字", learned, width, 1f) { text, scale -> text.length * 10f * scale }

        val hint = layout(46f, true)!!
        assertEquals("環境依…", hint.comment)
        assertEquals(0.75f, hint.scale, 0f)
        assertEquals(0.8f, layout(63f, true)!!.scale, 0.001f)
        for (width in listOf(8f, 15f)) {
            assertNull(layout(width, false))
            val dot = layout(width, true)!!
            assertEquals("", dot.comment)
            assertEquals(0f, dot.labelOffset, 0f)
            assertEquals(1f, dot.scale, 0f)
            assertNotNull(dot.dotX)
        }
        assertEquals("", layout(20f, true)!!.comment)
    }

    @Test fun hintAndDotFitBelowChipWithoutMovingPlainLabels() {
        for (dp in listOf(1f, 1.2f, 3.6f)) {
            val width = 46 * dp
            assertNull(candidateHint("", false, width, dp) { _, _ -> error("empty hint") })
            val dot = candidateHint("", true, width, dp) { _, _ -> error("empty hint") }!!
            assertEquals(0f, dot.labelOffset, 0f)
            assertTrue(dot.dotY - 1.8f * dp > 13 * dp)
            assertTrue(dot.dotY + 1.8f * dp < 20 * dp)
            for (measured in listOf(16 * dp, 40 * dp)) {
                val hint = candidateHint("khlg", true, width, dp) { _, scale -> measured * scale }!!
                assertTrue(hint.commentX >= -width / 2 + 3 * dp)
                assertTrue(hint.commentX + measured * hint.scale < hint.dotX!! - 1.8f * dp)
                assertTrue(hint.dotX + 1.8f * dp < width / 2 - dp)
                assertTrue(hint.dotY - 1.8f * dp > 13 * dp + hint.labelOffset)
            }
        }
    }
}
