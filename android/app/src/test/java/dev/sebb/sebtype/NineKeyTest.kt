package dev.sebb.sebtype

import dev.sebb.sebtype.Layout.Code
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NineKeyTest {
    private val density = 2.625f
    private fun nineKeyLayout(lang: String = "en", fullWidth: Boolean = true) =
        Layout.parse("letters_9key", File("src/main/assets/layouts/letters_9key.json").readText(), lang, fullWidth)

    @Test
    fun nineKeyLayoutStructureAndNonOverlappingKeycaps() {
        val layout = nineKeyLayout("en")
        assertTrue(layout.nineKey)
        assertEquals(1.6f, layout.sidebarWidth, 1e-4f)
        assertEquals(3, layout.sidebarRows)
        assertEquals(4, layout.rows.size)
        for ((i, row) in layout.rows.withIndex()) {
            val total = row.keys.sumOf { it.width.toDouble() }.toFloat()
            assertEquals("row $i width", 10f, total, 1e-3f)
        }
        val t9Keys = layout.rows.flatMap { it.keys }.filter { it.code == Code.T9 }
        assertEquals(listOf("2", "3", "4", "5", "6", "7", "8", "9"), t9Keys.map { it.text })
        assertEquals(listOf("abc", "def", "ghi", "jkl", "mno", "pqrs", "tuv", "wxyz"), t9Keys.map { it.sub })
        for (k in t9Keys) {
            val expectedMore = k.sub!!.map { it.toString() } + k.text
            assertEquals("long-press alternates for ${k.text}", expectedMore, k.more.map { it.text })
            assertTrue("long-press items are literal TEXT", k.more.all { it.code == Code.TEXT })
        }

        val digitsKey = layout.rows.last().keys.first { it.code == Code.DIGITS }
        assertEquals("1 2\n3 4", digitsKey.label)

        // Verify non-overlapping faces inside view bounds across phone sizes and heights.
        for ((dp, scale) in listOf(360f to 1f, 411f to 1f, 411f to Mode.MAX_HEIGHT, 800f to 1f, 411f * Mode.ONE_HANDED_WIDTH to 1f)) {
            val width = dp * density
            val rowHeight = 59.3f * density * scale
            val cells = keyCells(layout.rows, width, rowHeight, density, split = false).map { it.second }
            val height = keysHeight(layout.rows, rowHeight, density)
            val keyScale = keyTextScale(scale, (width - 4 * density) / 10f / density)
            val faces = cells.map { keyFace(it, density, keyScale) }
            for (f in faces) {
                assertTrue("$f inside $width x $height", f.left >= 0 && f.top >= 0 && f.right <= width && f.bottom <= height)
            }
            for (i in faces.indices) for (j in i + 1 until faces.size) {
                val (a, b) = faces[i] to faces[j]
                val overlap = a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
                assertFalse("$a overlaps $b", overlap)
            }
        }
    }

    @Test
    fun multiTapCyclesLettersPreservesCaseAndResetsOnTimeoutOrNewKey() {
        val mt = NineKeyMultiTap(timeoutMs = 750L)
        assertEquals(NineKeyMultiTap.Step("A", false), mt.tap('2', upper = true, nowMs = 1000L))
        // Repeated tap within timeout cycles and preserves the initial uppercase state.
        assertEquals(NineKeyMultiTap.Step("B", true), mt.tap('2', upper = false, nowMs = 1200L))
        assertEquals(NineKeyMultiTap.Step("C", true), mt.tap('2', upper = false, nowMs = 1400L))
        assertEquals(NineKeyMultiTap.Step("2", true), mt.tap('2', upper = false, nowMs = 1600L))
        assertEquals(NineKeyMultiTap.Step("A", true), mt.tap('2', upper = false, nowMs = 1800L))
        // Different key starts a fresh character without replacing the previous one.
        assertEquals(NineKeyMultiTap.Step("d", false), mt.tap('3', upper = false, nowMs = 1900L))
        // After timeout, same key starts a fresh character.
        assertEquals(NineKeyMultiTap.Step("d", false), mt.tap('3', upper = false, nowMs = 2800L))
        // Letter-only mode (composing text fields) omits digits so cycling never splits a word.
        mt.reset()
        assertEquals(NineKeyMultiTap.Step("a", false), mt.tap('2', upper = false, nowMs = 3000L, includeDigit = false))
        assertEquals(NineKeyMultiTap.Step("b", true), mt.tap('2', upper = false, nowMs = 3100L, includeDigit = false))
        assertEquals(NineKeyMultiTap.Step("c", true), mt.tap('2', upper = false, nowMs = 3200L, includeDigit = false))
        assertEquals(NineKeyMultiTap.Step("a", true), mt.tap('2', upper = false, nowMs = 3300L, includeDigit = false))
        // Switching target editors (e.g. Search -> main field) never replaces the previous editor's character.
        val fieldEditor = Any()
        val searchEditor = Any()
        mt.reset()
        assertEquals(NineKeyMultiTap.Step("a", false), mt.tap('2', upper = false, nowMs = 4000L, target = searchEditor))
        assertEquals(NineKeyMultiTap.Step("a", false), mt.tap('2', upper = false, nowMs = 4200L, target = fieldEditor))
        assertEquals(NineKeyMultiTap.Step("b", true), mt.tap('2', upper = false, nowMs = 4400L, target = fieldEditor))
        // Replayed original press timestamps > 750ms apart do not collapse into a cycle replacement.
        assertEquals(NineKeyMultiTap.Step("a", false), mt.tap('2', upper = false, nowMs = 5200L, target = fieldEditor))
    }

    @Test
    fun chineseNineKeyLayoutStructureAndNonOverlappingKeycaps() {
        val layout = nineKeyLayout("zh")
        assertTrue(layout.nineKey)
        assertEquals(1.6f, layout.sidebarWidth, 1e-4f)
        assertEquals(3, layout.sidebarRows)
        assertEquals(4, layout.rows.size)
        for ((i, row) in layout.rows.withIndex()) {
            val total = row.keys.sumOf { it.width.toDouble() }.toFloat()
            assertEquals("zh row $i width", 10f, total, 1e-3f)
        }

        val sepKey = layout.rows[0].keys[1]
        assertEquals(Code.T9_SEP, sepKey.code)
        assertEquals("1", sepKey.label)
        assertEquals("分词", sepKey.sub)
        assertEquals("@", sepKey.text)
        assertFalse("1 分词 key uses cream frame", sepKey.function)

        val t9Keys = layout.rows.flatMap { it.keys }.filter { it.code == Code.T9 }
        assertEquals(listOf("2", "3", "4", "5", "6", "7", "8", "9"), t9Keys.map { it.text })
        assertEquals(listOf("ABC", "DEF", "GHI", "JKL", "MNO", "PQRS", "TUV", "WXYZ"), t9Keys.map { it.sub })
        for (k in t9Keys) {
            val expectedMore = listOf(k.text) + k.sub!!.lowercase().map { it.toString() }
            assertEquals("zh long-press alternates for ${k.text}", expectedMore, k.more.map { it.text })
            assertTrue("zh long-press items are literal TEXT", k.more.all { it.code == Code.TEXT })
        }

        val clearKey = layout.rows[1].keys.last()
        assertEquals(Code.T9_CLEAR, clearKey.code)
        assertEquals("，", clearKey.label)
        assertEquals(",", clearKey.text)
        assertTrue("重输 / ， key uses pink function frame", clearKey.function)

        val periodKey = layout.rows[2].keys.last()
        assertEquals(Code.TEXT, periodKey.code)
        assertEquals("。", periodKey.label)
        assertEquals(".", periodKey.text)
        assertEquals("？", periodKey.hint)
        assertTrue("。 key uses pink frame", periodKey.pink)

        val symbolsKey = layout.rows.last().keys.first()
        assertEquals(Code.SYMBOLS, symbolsKey.code)
        assertEquals("符", symbolsKey.label)

        assertTrue(NineKeySidebar.CHINESE_PUNCTUATION.take(8) == listOf("，", "。", "？", "！", "、", "：", "；", "…"))

        // Verify non-overlapping faces inside view bounds across phone sizes and heights.
        for ((dp, scale) in listOf(360f to 1f, 411f to 1f, 411f to Mode.MAX_HEIGHT, 800f to 1f, 411f * Mode.ONE_HANDED_WIDTH to 1f)) {
            val width = dp * density
            val rowHeight = 59.3f * density * scale
            val cells = keyCells(layout.rows, width, rowHeight, density, split = false).map { it.second }
            val height = keysHeight(layout.rows, rowHeight, density)
            val keyScale = keyTextScale(scale, (width - 4 * density) / 10f / density)
            val faces = cells.map { keyFace(it, density, keyScale) }
            for (f in faces) {
                assertTrue("zh $f inside $width x $height", f.left >= 0 && f.top >= 0 && f.right <= width && f.bottom <= height)
            }
            for (i in faces.indices) for (j in i + 1 until faces.size) {
                val (a, b) = faces[i] to faces[j]
                val overlap = a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
                assertFalse("zh $a overlaps $b", overlap)
            }
        }
    }

    @Test
    fun chineseNineKeyHalfWidthLayoutUsesAsciiPunctuation() {
        val layout = nineKeyLayout("zh", fullWidth = false)
        val sepKey = layout.rows[0].keys[1]
        assertEquals(Code.T9_SEP, sepKey.code)
        assertEquals(listOf("1", "@", ".", ",", "/", "-", "_"), sepKey.more.map { it.text })

        val clearKey = layout.rows[1].keys.last()
        assertEquals(Code.T9_CLEAR, clearKey.code)
        assertEquals(",", clearKey.label)
        assertEquals(",", clearKey.text)
        assertEquals(listOf("\\", ":", ";", "?", "!"), clearKey.more.map { it.text })

        val periodKey = layout.rows[2].keys.last()
        assertEquals(Code.TEXT, periodKey.code)
        assertEquals(".", periodKey.label)
        assertEquals(".", periodKey.text)
        assertEquals("?", periodKey.hint)
        assertEquals(listOf("?", "!", ",", ":", ";", "...", "-"), periodKey.more.map { it.text })
    }
}
