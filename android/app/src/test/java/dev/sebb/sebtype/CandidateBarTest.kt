package dev.sebb.sebtype

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CandidateBarTest {
    private val available = 360f
    private val button = 45f

    /** #429: when all candidates fit in the bar, the expand arrow is hidden and candidates get the full width. */
    @Test
    fun expandHiddenWhenCandidatesFit() {
        for (extent in listOf(0f, 120f, available)) {
            val show = showExpandButton(slots = false, expanded = false, extent = extent, available = available)
            assertFalse("extent=$extent should not show expand", show)
            assertEquals(available, candidateViewport(available, show, button), 1e-4f)
        }
        // No candidates on a bar whose controls exceed its width still does not show expand
        assertFalse(showExpandButton(slots = false, expanded = false, extent = 0f, available = -10f))
    }

    /** #429: when candidates overflow the bar, the expand arrow shows and the viewport reserves room for it. */
    @Test
    fun expandShownWhenCandidatesOverflow() {
        val show = showExpandButton(slots = false, expanded = false, extent = available + 1f, available = available)
        assertTrue(show)
        assertEquals(available - button, candidateViewport(available, show, button), 1e-4f)
    }

    /** #429: while expanded, the collapse arrow stays shown even if all candidates fit, so the user can close it. */
    @Test
    fun collapseStaysShownWhileExpandedEvenWhenCandidatesFit() {
        for (extent in listOf(0f, 120f, available)) {
            val show = showExpandButton(slots = false, expanded = true, extent = extent, available = available)
            assertTrue("extent=$extent while expanded should show collapse", show)
            assertEquals(available - button, candidateViewport(available, show, button), 1e-4f)
        }
    }

    /** #491: a candidate cut off by the expand arrow isn't shown, so the expanded view starts with it. */
    @Test
    fun cutCandidateGoesToTheExpandedView() {
        val viewport = candidateViewport(available, true, button)
        assertEquals(2, wholeCandidates(listOf(58f, 116f, viewport + 20f, viewport + 78f), viewport))
        assertEquals(1, wholeCandidates(listOf(viewport, viewport + 58f), viewport))
    }

    @Test
    fun slotsNeverShowExpand() {
        assertFalse(showExpandButton(slots = true, expanded = false, extent = available + 100f, available = available))
        assertFalse(showExpandButton(slots = true, expanded = true, extent = available, available = available))
    }

    /**
     * #454: three long English words keep inside their slots, past the dividers and the chip's padding, on the
     * narrowest common phone (360 dp, the › button taking 45) and a usual one, readable and still told apart.
     */
    @Test
    fun longWordsFitTheirSlots() {
        val measure = { s: String -> s.sumOf { NUNITO_18.getValue(it).toDouble() }.toFloat() }
        val words = listOf("authentication", "authentications", "\"authdntication\"")
        for (bar in listOf(360f, 411f)) {
            val slot = (bar - button) / 3
            val fitted = words.mapIndexed { i, word ->
                val (label, size) = fitSlot(word, slot - 26f, 18f, 11f, measure)
                val w = measure(label) * size / 18f
                val left = button + i * slot + slot / 2 - w / 2
                // Clear of the divider at the slot's left, the next one at its right, and the chip's padding
                assertTrue("$word at $bar dp: $left..${left + w} in slot ${button + i * slot}", left >= button + i * slot + 13f - 1e-3f)
                assertTrue("$word at $bar dp: $left..${left + w}", left + w <= button + (i + 1) * slot - 13f + 1e-3f)
                assertTrue(size in 11f..18f)
                label
            }
            assertEquals("$fitted", words.size, fitted.toSet().size)
        }
    }

    @Test
    fun shortWordsKeepFullSize() {
        assertEquals("the" to 18f, fitSlot("the", 80f, 18f, 11f) { it.length * 9f })
    }

    /** #821: multi-page Chinese candidates shrink gently before wrapping to show 4 candidates on Page 0 at >= 0.78x. */
    @Test
    fun wholeCandidatePagingShrinksBeforeWrappingWithZeroCutoff() {
        // 411 dp phone, BAR_SCALE = 1.2 -> bar dp = 1.2, expand button = 54 dp, viewport = 357 dp
        val phoneWidth = 411f
        val barDp = 1.2f
        val expandButton = 45f * barDp
        val cjkChar = 18f * barDp // 21.6 dp
        val cellPad = 16f * barDp // 19.2 dp
        val compactPad = 12f * barDp // 14.4 dp
        val compactMin = 46f
        val candidates = listOf("我明天", "我明天去", "我明天要", "我明天不", "我明天去北京玩", "我", "明天", "去", "北京", "玩")
        val textWidths = candidates.map { it.length * cjkChar }
        val minWidths = List(candidates.size) { 58f }

        val layout = layoutCandidatePages(
            textWidths = textWidths,
            minWidths = minWidths,
            available = phoneWidth,
            button = expandButton,
            expanded = false,
            compactMin = compactMin,
            cellPad = cellPad,
            compactPad = compactPad,
        )
        assertTrue(layout.showExpand)
        assertEquals(phoneWidth - expandButton, layout.pageWidth, 1e-4f)
        assertEquals(3, layout.pageCount)
        assertEquals(4, layout.firstPageCount) // "我明天", "我明天去", "我明天要", "我明天不" all fit on Page 0!
        assertEquals(candidates.size, layout.cells.size)
        assertEquals(layout.pageCount * layout.pageWidth, layout.extent, 1e-3f)

        // Every cell stays strictly inside its own page [p * pageWidth, (p + 1) * pageWidth] and fits its text cleanly
        for (cell in layout.cells) {
            val pageStart = cell.page * layout.pageWidth
            val pageEnd = (cell.page + 1) * layout.pageWidth
            assertTrue("cell ${cell.index} left ${cell.left} < pageStart $pageStart", cell.left >= pageStart - 1e-4f)
            assertTrue("cell ${cell.index} right ${cell.right} > pageEnd $pageEnd", cell.right <= pageEnd + 1e-4f)
            assertTrue("cell ${cell.index} scale ${cell.scale} below readability floor", cell.scale >= MIN_PAGE_SCALE - 1e-4f)
            val pad = if (cell.compact) compactPad else cellPad
            assertTrue(
                "cell ${cell.index} text must fit inside cell width without clipping",
                textWidths[cell.index] * cell.scale <= (cell.right - cell.left) - pad + 1e-2f,
            )
        }

        // Uniform scale per page; non-final pages fill flush; final page keeps natural widths
        val byPage = layout.cells.groupBy { it.page }
        for (p in 0 until layout.pageCount) {
            val pageCells = byPage.getValue(p)
            val pageStart = p * layout.pageWidth
            val pageEnd = (p + 1) * layout.pageWidth
            assertEquals(pageStart, pageCells.first().left, 1e-4f)
            for (j in 1 until pageCells.size) {
                assertEquals(pageCells[j - 1].right, pageCells[j].left, 1e-4f)
                assertEquals("page $p must keep uniform text scale", pageCells[0].scale, pageCells[j].scale, 1e-5f)
            }
            if (p < layout.pageCount - 1) {
                assertEquals("page $p should fill flush to right edge", pageEnd, pageCells.last().right, 1e-4f)
            }
        }
        // Page 0 and Page 1 both snap cleanly to the discrete 0.88x step (zero micro-zoom jitter on swipe!)
        assertEquals(0.88f, byPage.getValue(0).first().scale, 1e-4f)
        assertEquals(0.88f, byPage.getValue(1).first().scale, 1e-4f)
        // Every multi-candidate page uses one of the 3 discrete steps (1.0, 0.88, 0.78)
        for (p in 0 until layout.pageCount) {
            val s = byPage.getValue(p).first().scale
            assertTrue("unexpected non-discrete page scale $s", PAGE_SCALE_STEPS.any { kotlin.math.abs(it - s) < 1e-4f })
        }
        // Page 2 (single candidate "玩") keeps full 1.0x natural width
        assertEquals(1f, byPage.getValue(2).single().scale, 1e-4f)
        assertEquals(58f, byPage.getValue(2).single().right - byPage.getValue(2).single().left, 1e-3f)

        // wholeCandidates matches page 0 exactly so expanded CandidateGrid starts right after them with zero duplication
        val shown = wholeCandidates(layout.cells.map { it.right }, layout.pageWidth)
        assertEquals(layout.firstPageCount, shown)
        assertEquals("我明天去北京玩", candidates[shown])
    }

    /** #821: Japanese WIDE_FIRST compresses excess wideWidth slack first so 4 candidates fit on Page 0 cleanly. */
    @Test
    fun japaneseWideFirstCompressesSlackBeforeWrapping() {
        val barDp = 1.2f
        val chipWidth = 78.5f * barDp
        val expandButton = 45f * barDp
        val available = 411f - chipWidth // 316.8 dp
        val cjkChar = 18f * barDp
        val cellPad = 16f * barDp
        val compactPad = 12f * barDp
        val candidates = listOf("明日", "あした", "あす", "明後日", "あさって", "今日", "きょう")
        val textWidths = candidates.map { it.length * cjkChar }
        val minWidths = List(candidates.size) { i -> if (i == 0) 122f else 58f }

        val layout = layoutCandidatePages(
            textWidths = textWidths,
            minWidths = minWidths,
            available = available,
            button = expandButton,
            expanded = false,
            compactMin = 46f,
            cellPad = cellPad,
            compactPad = compactPad,
        )
        assertTrue(layout.showExpand)
        assertEquals(available - expandButton, layout.pageWidth, 1e-4f)
        assertEquals(2, layout.pageCount)
        assertEquals(4, layout.firstPageCount) // "明日", "あした", "あす", "明後日" fit cleanly at ~0.95x!
        assertEquals(layout.firstPageCount, wholeCandidates(layout.cells.map { it.right }, layout.pageWidth))
        for (cell in layout.cells) {
            assertTrue(cell.left >= cell.page * layout.pageWidth - 1e-4f)
            assertTrue(cell.right <= (cell.page + 1) * layout.pageWidth + 1e-4f)
            assertTrue(cell.scale >= MIN_PAGE_SCALE - 1e-4f)
        }
    }

    /** #821: single-char Chinese candidates compress min-width slack (58->51 dp) at full 1.0x text size to fit 7 per page. */
    @Test
    fun singleCharCandidatesCompressMinWidthAtFullFontSize() {
        val barDp = 1.2f
        val cjkChar = 18f * barDp
        val candidates = "我握卧窝沃蜗喔斡幄挝涡倭".map { it.toString() }
        val layout = layoutCandidatePages(
            textWidths = List(candidates.size) { cjkChar },
            minWidths = List(candidates.size) { 58f },
            available = 411f,
            button = 45f * barDp,
            expanded = false,
            compactMin = 46f,
            cellPad = 16f * barDp,
            compactPad = 12f * barDp,
        )
        assertTrue(layout.showExpand)
        assertEquals(7, layout.firstPageCount)
        val page0 = layout.cells.filter { it.page == 0 }
        page0.forEach { cell ->
            assertEquals("compressing min-width should keep 1.0x font size", 1f, cell.scale, 1e-4f)
            assertEquals(357f / 7f, cell.right - cell.left, 1e-2f)
        }
    }

    /** #821: when all candidates fit on a single page at natural widths, keep natural left-aligned widths without stretching. */
    @Test
    fun singlePageKeepsNaturalWidthsWithoutStretching() {
        val barDp = 1.2f
        val cellPad = 16f * barDp
        val textWidths = listOf(21.6f, 43.2f, 64.8f) // natural: 58, 62.4, 84
        val minWidths = listOf(58f, 58f, 58f)
        val layout = layoutCandidatePages(
            textWidths = textWidths,
            minWidths = minWidths,
            available = 411f,
            button = 54f,
            expanded = false,
            compactMin = 46f,
            cellPad = cellPad,
            compactPad = 12f * barDp,
        )
        assertFalse(layout.showExpand)
        assertEquals(1, layout.pageCount)
        assertEquals(3, layout.firstPageCount)
        assertEquals(411f, layout.pageWidth, 1e-4f)
        assertEquals(58f + 62.4f + 84f, layout.extent, 1e-3f)
        assertEquals(0f, layout.cells[0].left, 1e-4f)
        assertEquals(58f, layout.cells[0].right, 1e-4f)
        assertEquals(58f, layout.cells[1].left, 1e-4f)
        assertEquals(120.4f, layout.cells[1].right, 1e-4f)
        assertEquals(120.4f, layout.cells[2].left, 1e-4f)
        assertEquals(204.4f, layout.cells[2].right, 1e-4f)
        assertTrue(layout.cells.all { it.scale == 1f && !it.compact })
    }

    /** #821: an ultra-long candidate never overflows its page viewport, alone or inside a list. */
    @Test
    fun ultraLongCandidateIsCappedToViewport() {
        val barDp = 1.2f
        val cellPad = 16f * barDp
        val compactPad = 12f * barDp
        val cjkChar = 18f * barDp

        // Single long 22-char sentence: no expand button, capped to full 411 dp, shrinks smoothly to fit
        val alone = layoutCandidatePages(
            textWidths = listOf(22 * cjkChar),
            minWidths = listOf(58f),
            available = 411f,
            button = 54f,
            expanded = false,
            compactMin = 46f,
            cellPad = cellPad,
            compactPad = compactPad,
        )
        assertFalse(alone.showExpand)
        assertEquals(1, alone.pageCount)
        assertEquals(1, alone.firstPageCount)
        assertEquals(0f, alone.cells[0].left, 1e-4f)
        assertEquals(411f, alone.cells[0].right, 1e-4f)
        assertTrue((22 * cjkChar) * alone.cells[0].scale <= 411f - compactPad + 1e-2f)

        // 25-char sentence wider than viewport even at 0.78x followed by shorter words: gets own page 0, shrinks below 0.78x
        val mixed = layoutCandidatePages(
            textWidths = listOf(25 * cjkChar, 3 * cjkChar, 2 * cjkChar),
            minWidths = listOf(58f, 58f, 58f),
            available = 411f,
            button = 54f,
            expanded = false,
            compactMin = 46f,
            cellPad = cellPad,
            compactPad = compactPad,
        )
        assertTrue(mixed.showExpand)
        val vp = 411f - 54f
        assertEquals(2, mixed.pageCount)
        assertEquals(1, mixed.firstPageCount)
        assertEquals(0f, mixed.cells[0].left, 1e-4f)
        assertEquals(vp, mixed.cells[0].right, 1e-4f)
        assertTrue(mixed.cells[0].scale < MIN_PAGE_SCALE)
        assertTrue((25 * cjkChar) * mixed.cells[0].scale <= vp - compactPad + 1e-2f)
        assertEquals(vp, mixed.cells[1].left, 1e-4f)
        assertEquals(1, wholeCandidates(mixed.cells.map { it.right }, vp))
    }

    /** #821: expanded mode keeps collapse arrow and page 0 matches shownCount cleanly even for sparse or empty lists. */
    @Test
    fun expandedModePageZeroAndEmptySafety() {
        val barDp = 1.2f
        val cellPad = 16f * barDp
        val compactPad = 12f * barDp

        val emptyExpanded = layoutCandidatePages(emptyList(), emptyList(), 411f, 54f, true, 46f, cellPad, compactPad)
        assertTrue(emptyExpanded.showExpand)
        assertEquals(0, emptyExpanded.pageCount)
        assertEquals(0, emptyExpanded.firstPageCount)
        assertTrue(emptyExpanded.cells.isEmpty())

        val degenerate = layoutCandidatePages(listOf(80f, 80f), listOf(58f, 58f), 30f, 54f, false, 46f, cellPad, compactPad)
        assertTrue(degenerate.cells.isEmpty())
        assertEquals(0f, degenerate.pageWidth, 1e-4f)

        // Few candidates while expanded: kept natural (no stretching), collapse chevron shown
        val sparseExpanded = layoutCandidatePages(listOf(64.8f, 43.2f), listOf(58f, 58f), 411f, 54f, true, 46f, cellPad, compactPad)
        assertTrue(sparseExpanded.showExpand)
        assertEquals(1, sparseExpanded.pageCount)
        assertEquals(2, sparseExpanded.firstPageCount)
        assertEquals(84f, sparseExpanded.cells[0].right, 1e-3f)
        assertEquals(146.4f, sparseExpanded.cells[1].right, 1e-3f)
    }

    /** #821: horizontal page snapping honors drag threshold, fling direction, and page bounds. */
    @Test
    fun snapPageTargetHonorsThresholdFlingAndBounds() {
        val page = 357f
        val maxScroll = 2 * page // 3 pages: 0, 357, 714
        val minFling = 150f

        // Slow drags snap to nearest page
        assertEquals(0f, snapPageTarget(0f, 0f, minFling, page, maxScroll), 1e-4f)
        assertEquals(0f, snapPageTarget(170f, 0f, minFling, page, maxScroll), 1e-4f)
        assertEquals(page, snapPageTarget(190f, 0f, minFling, page, maxScroll), 1e-4f)
        assertEquals(page, snapPageTarget(520f, 50f, minFling, page, maxScroll), 1e-4f)
        assertEquals(2 * page, snapPageTarget(560f, -50f, minFling, page, maxScroll), 1e-4f)

        // Quick forward fling advances 1 page even on small drag
        assertEquals(page, snapPageTarget(30f, 600f, minFling, page, maxScroll), 1e-4f)
        assertEquals(2 * page, snapPageTarget(page + 25f, 600f, minFling, page, maxScroll), 1e-4f)
        assertEquals(2 * page, snapPageTarget(page, 600f, minFling, page, maxScroll), 1e-4f)

        // Quick backward fling retreats 1 page even on small drag
        assertEquals(0f, snapPageTarget(page - 30f, -600f, minFling, page, maxScroll), 1e-4f)
        assertEquals(0f, snapPageTarget(page, -600f, minFling, page, maxScroll), 1e-4f)
        assertEquals(page, snapPageTarget(2 * page - 30f, -600f, minFling, page, maxScroll), 1e-4f)

        // Mid-drag reversal: dragged backward from page 1 then flicked forward -> settles cleanly on page 1
        assertEquals(page, snapPageTarget(page - 25f, 600f, minFling, page, maxScroll), 1e-4f)
        // Dragged forward from page 1 then flicked backward -> settles cleanly on page 1
        assertEquals(page, snapPageTarget(page + 25f, -600f, minFling, page, maxScroll), 1e-4f)

        // Clamped at page 0 and last page
        assertEquals(0f, snapPageTarget(0f, -800f, minFling, page, maxScroll), 1e-4f)
        assertEquals(2 * page, snapPageTarget(2 * page, 800f, minFling, page, maxScroll), 1e-4f)
        assertEquals(0f, snapPageTarget(10f, 600f, minFling, page, 0f), 1e-4f)
    }

    /** #821: shrink-to-fit keeps normal candidates at full size, fits long phrases cleanly, and shrinks gently before spanning in CandidateGrid. */
    @Test
    fun shrinkToFitPreventsClippingInBarAndGrid() {
        val barBase = 18f * 1.2f // 21.6 dp
        val cellRoom = 357f - 16f * 1.2f // 337.8 dp inside a full-page cell on 411 dp screen

        // Normal 4-char CJK candidate fits at full size
        val shortMeasured = 4 * barBase
        assertEquals(barBase, fitCellTextSize(shortMeasured, cellRoom, barBase), 1e-4f)

        // Long 22-char CJK sentence shrinks proportionally so rendered width fits inside room
        val longCjkMeasured = 22 * barBase // 475.2 dp > 337.8 dp
        val cjkFitted = fitCellTextSize(longCjkMeasured, cellRoom, barBase)
        assertTrue("expected shrinkage below $barBase, got $cjkFitted", cjkFitted < barBase)
        assertTrue("fitted width must fit inside room", longCjkMeasured * (cjkFitted / barBase) <= cellRoom + 1e-3f)

        // Very long English phrase in 9-key CELLS mode fits inside room
        val longEngMeasured = 520f
        val engFitted = fitCellTextSize(longEngMeasured, cellRoom, barBase)
        assertTrue(longEngMeasured * (engFitted / barBase) <= cellRoom + 1e-3f)

        // CandidateGrid full-width columns have zero right-hand dead margin and shrink long phrases to fit
        for (w in listOf(360, 390, 411, 480, 120)) {
            val metrics = candidateGridColumns(w, density = 1f)
            assertTrue(metrics.columns >= 1)
            assertEquals(w.toFloat(), metrics.columns * metrics.colWidth, 1e-4f)
            val gridRoom = w - 12f
            val gridBase = 18f
            val longGridText = 30 * gridBase // 540 > w
            val gridFitted = fitCellTextSize(longGridText, gridRoom, gridBase)
            assertTrue("grid text at width $w must fit in $gridRoom", longGridText * (gridFitted / gridBase) <= gridRoom + 1e-3f)
        }

        // CandidateGrid gentle shrink-before-spanning on 411 dp (7 cols of 58.714 dp, textSize = 18 dp, pad = 12 dp)
        // with discrete 1.0 / 0.88 / 0.78 steps (and continuous fallback only for ultra-long full-row phrases)
        val grid411 = candidateGridColumns(411, density = 1f)
        assertEquals(7, grid411.columns)
        // 3-char phrase (54 dp) stays in 1 col at discrete 0.78x (14.04 dp) instead of jumping to 2 cols
        assertEquals(1, candidateGridSpan(3 * 18f, grid411.colWidth, grid411.columns, pad = 12f))
        assertEquals(18f * 0.78f, fitQuantizedTextSize(3 * 18f, grid411.colWidth - 12f, 18f), 1e-4f)
        // 4-char phrase (72 dp) steps cleanly to 2 cols at full 1.0x
        assertEquals(2, candidateGridSpan(4 * 18f, grid411.colWidth, grid411.columns, pad = 12f))
        assertEquals(18f, fitQuantizedTextSize(4 * 18f, 2 * grid411.colWidth - 12f, 18f), 1e-4f)
        // 6-char (108 dp) and 7-char (126 dp) stay in 2 cols at discrete 0.88x and 0.78x instead of jumping to 3
        assertEquals(2, candidateGridSpan(6 * 18f, grid411.colWidth, grid411.columns, pad = 12f))
        assertEquals(18f * 0.88f, fitQuantizedTextSize(6 * 18f, 2 * grid411.colWidth - 12f, 18f), 1e-4f)
        assertEquals(2, candidateGridSpan(7 * 18f, grid411.colWidth, grid411.columns, pad = 12f))
        assertEquals(18f * 0.78f, fitQuantizedTextSize(7 * 18f, 2 * grid411.colWidth - 12f, 18f), 1e-4f)
        // 8-char phrase (144 dp) steps up to 3 cols at full 1.0x
        assertEquals(3, candidateGridSpan(8 * 18f, grid411.colWidth, grid411.columns, pad = 12f))
        // Ultra-long 35-char full-row phrase falls back to continuous shrink below 0.78x with zero clipping
        val ultraLongGrid = fitQuantizedTextSize(35 * 18f, 411f - 12f, 18f)
        assertTrue(ultraLongGrid < 18f * MIN_PAGE_SCALE)
        assertTrue((35 * 18f) * (ultraLongGrid / 18f) <= 411f - 12f + 1e-3f)
    }

    /** #821: fitSlot float-epsilon rounding regression (102 px word in 70.800003 px room must not trigger ellipsis). */
    @Test
    fun fitSlotDoesNotEllipsizeOnFloatRoundingEpsilon() {
        val (label, size) = fitSlot("abcdefghij", 70.800003f, 18f, 11f) { 102f }
        assertEquals("abcdefghij", label)
        assertFalse(label.contains('…'))
        assertEquals(18f * 70.800003f / 102f, size, 1e-4f)
    }

    /** #821: narrow 144 dp floating Japanese keyboard compacts fixed controls so candidates never disappear. */
    @Test
    fun narrow144DpFloatingJapaneseKeepsCandidatesVisible() {
        val dp = 1.2f
        val barWidth = 144f
        val chipPref = 78.5f * dp // 94.2 dp
        val buttonPref = 45f * dp // 54.0 dp
        val compactMin = 46f
        val cjkChar = 18f * dp
        val cellPad = 16f * dp
        val compactPad = 12f * dp

        // Typing Japanese on 144 dp (chip + expand button): without compaction 94.2 + 54.0 = 148.2 > 144 -> 0 candidates!
        val typingControls = fitBarControls(barWidth, chipPref = chipPref, menuPref = 0f, expandPref = buttonPref, minStrip = compactMin)
        val typingAvailable = barWidth - typingControls.chipWidth
        assertTrue(typingControls.chipWidth > 0f && typingControls.expandWidth > 0f)
        assertEquals(compactMin, typingAvailable - typingControls.expandWidth, 1e-3f)

        val candidates = listOf("明日", "あした", "あす", "今日")
        val layout = layoutCandidatePages(
            textWidths = candidates.map { it.length * cjkChar },
            minWidths = listOf(122f, 58f, 58f, 58f),
            available = typingAvailable,
            button = typingControls.expandWidth,
            expanded = false,
            compactMin = compactMin,
            cellPad = cellPad,
            compactPad = compactPad,
        )
        assertTrue("candidates must stay visible on 144 dp floating Japanese bar", layout.cells.isNotEmpty())
        assertTrue(layout.firstPageCount >= 1)
        assertEquals(compactMin, layout.pageWidth, 1e-3f)
        for (cell in layout.cells) {
            assertTrue(cell.left >= cell.page * layout.pageWidth - 1e-4f)
            assertTrue(cell.right <= (cell.page + 1) * layout.pageWidth + 1e-4f)
        }

        // Idle Japanese on 144 dp (chip + menu + expand): still preserves compactMin candidate strip
        val idleControls = fitBarControls(barWidth, chipPref = chipPref, menuPref = buttonPref, expandPref = buttonPref, minStrip = compactMin)
        assertEquals(compactMin, barWidth - idleControls.chipWidth - idleControls.menuWidth - idleControls.expandWidth, 1e-3f)
    }

    /** #821: SLOTS narrow room guard prevents negative/zero room from breaking fitSlot. */
    @Test
    fun fitSlotSafeWithMinimalPositiveRoom() {
        val measure = { s: String -> s.length * 10f }
        val (label, size) = fitSlot("authentication", maxOf(1f, -10f), 18f, 11f, measure)
        assertTrue(label.isNotEmpty())
        assertTrue(size in 11f..18f)
    }

    /** #821: interrupting an in-flight page snap and releasing/cancelling without dragging still snaps to a whole page. */
    @Test
    fun interruptedSnapResumesOnNonDragReleaseOrCancel() {
        val page = 357f
        val maxScroll = 2 * page
        val minFling = 150f

        // Exact page boundaries do not need snapping
        assertFalse(needsPageSnap(0f, page, maxScroll))
        assertFalse(needsPageSnap(page, page, maxScroll))
        assertFalse(needsPageSnap(maxScroll, page, maxScroll))
        assertFalse(needsPageSnap(140f, 0f, maxScroll))
        assertFalse(needsPageSnap(140f, page, 0f))

        // Interrupted mid-snap between page 0 and page 1: non-drag release/cancel (velocity = 0) snaps cleanly
        assertTrue(needsPageSnap(140f, page, maxScroll))
        assertEquals(0f, snapPageTarget(140f, 0f, minFling, page, maxScroll), 1e-4f)

        assertTrue(needsPageSnap(200f, page, maxScroll))
        assertEquals(page, snapPageTarget(200f, 0f, minFling, page, maxScroll), 1e-4f)

        // Interrupted mid-snap between page 1 and page 2
        assertTrue(needsPageSnap(page + 220f, page, maxScroll))
        assertEquals(2 * page, snapPageTarget(page + 220f, 0f, minFling, page, maxScroll), 1e-4f)
    }

    /** #821: candidate 0's pink chip hugs its natural/text width instead of stretching across a full-viewport cell. */
    @Test
    fun candidateZeroPinkChipHugsContentOnStretchedPage() {
        val dp = 1.2f
        val chipWidth = 78.5f * dp
        val expandButton = 45f * dp
        val available = 411f - chipWidth // 316.8 dp
        val cjkChar = 18f * dp // 21.6 dp
        val cellPad = 16f * dp // 19.2 dp
        val compactPad = 12f * dp // 14.4 dp

        // Japanese short-first "明日" (2 chars, wideWidth=122) + 12-char sentence fits BOTH on 1 page at ~0.95x!
        val fitBoth = layoutCandidatePages(
            textWidths = listOf(2 * cjkChar, 12 * cjkChar),
            minWidths = listOf(122f, 58f),
            available = available,
            button = expandButton,
            expanded = false,
            compactMin = 46f,
            cellPad = cellPad,
            compactPad = compactPad,
        )
        assertFalse(fitBoth.showExpand)
        assertEquals(1, fitBoth.pageCount)
        assertEquals(2, fitBoth.firstPageCount)
        assertTrue(fitBoth.cells[0].scale >= MIN_PAGE_SCALE)

        // Japanese short-first "明日" + 16-char sentence (too long to share page 0 even at 0.78x -> wraps to page 1):
        // Page 0 stretches "明日" across 262.8 dp, yet pink chip still hugs natural 122 dp (110 dp chip), NOT 250.8 dp!
        val wrapLong = layoutCandidatePages(
            textWidths = listOf(2 * cjkChar, 16 * cjkChar),
            minWidths = listOf(122f, 58f),
            available = available,
            button = expandButton,
            expanded = false,
            compactMin = 46f,
            cellPad = cellPad,
            compactPad = compactPad,
        )
        assertTrue(wrapLong.showExpand)
        assertEquals(2, wrapLong.pageCount)
        assertEquals(1, wrapLong.firstPageCount)
        val cell0 = wrapLong.cells[0]
        assertEquals(available - expandButton, cell0.right - cell0.left, 1e-4f) // stretched to full 262.8 dp

        val half = candidateChipHalfWidth(cell0.right - cell0.left, 122f, 2 * cjkChar, dp)
        val fullChipWidth = 2 * half
        assertEquals(110f, fullChipWidth, 1e-3f) // hugs 122 dp natural cell (122 - 10*dp), NOT bloated to 250.8 dp
        assertTrue("chip must stay far narrower than stretched cell", fullChipWidth < (cell0.right - cell0.left) * 0.5f)

        // Compressed candidate 0 still keeps comfortable pink padding around text and stays inside its cell
        val compactHalf = candidateChipHalfWidth(55.44f, 122f, 41.04f, dp)
        assertTrue(2 * compactHalf >= 41.04f + 6 * dp - 1e-2f)
        assertTrue(2 * compactHalf <= 55.44f - 4 * dp + 1e-2f)
    }

    /** #821: English SLOTS redistributes spare sibling room on 360 dp so long words render without ellipsis. */
    @Test
    fun englishSlotsRedistributeSiblingRoomToAvoidEllipsis() {
        val dp = 1.2f
        val baseSize = 18f * dp // 21.6 dp
        val minSize = 11f * dp // 13.2 dp
        val slotPad = 26f * dp // 31.2 dp
        val available = 360f - 45f * dp // 306 dp on narrow 360 dp phone
        val measure = { s: String -> s.sumOf { (NUNITO_18[it] ?: 9.5f).toDouble() }.toFloat() * dp }

        // "internationalization" alongside "the" and "in" on 360 dp: zero ellipsis!
        val words = listOf("the", "internationalization", "in")
        val measured = words.map(measure)
        val fullNeeds = measured.map { it + slotPad }
        val minNeeds = measured.map { it * (minSize / baseSize) + slotPad }
        val bounds = layoutEnglishSlots(fullNeeds, minNeeds, available)

        assertEquals(0f, bounds[0].first, 1e-4f)
        assertEquals(bounds[0].second, bounds[1].first, 1e-4f)
        assertEquals(bounds[1].second, bounds[2].first, 1e-4f)
        assertEquals(available, bounds[2].second, 1e-4f)
        assertTrue("middle slot should borrow sibling spare room", bounds[1].second - bounds[1].first > available / 3f + 50f)

        words.forEachIndexed { s, word ->
            val slotW = bounds[s].second - bounds[s].first
            val room = maxOf(1f, slotW - slotPad)
            val (fitted, size) = fitSlot(word, room, baseSize, minSize, measure)
            assertFalse("'$word' should not be ellipsized on 360 dp (got '$fitted')", fitted.contains('…'))
            assertEquals(word, fitted)
            assertTrue("size $size should stay in [$minSize, $baseSize]", size in (minSize - 1e-3f)..(baseSize + 1e-3f))
            assertTrue("rendered text must fit inside slot room", measure(fitted) * (size / baseSize) <= room + 1e-3f)
        }

        // Medium siblings ("quick", "internationalization", "brown"): Stage 2 keeps all 3 uncut on 360 dp!
        val mediumWords = listOf("quick", "internationalization", "brown")
        val medMeasured = mediumWords.map(measure)
        val medBounds = layoutEnglishSlots(
            medMeasured.map { it + slotPad },
            medMeasured.map { it * (minSize / baseSize) + slotPad },
            available,
        )
        mediumWords.forEachIndexed { s, word ->
            val room = maxOf(1f, (medBounds[s].second - medBounds[s].first) - slotPad)
            val (fitted, size) = fitSlot(word, room, baseSize, minSize, measure)
            assertFalse("'$word' should fit uncut with medium siblings (got '$fitted')", fitted.contains('…'))
            assertTrue(size >= minSize - 1e-3f)
        }

        // Normal short English words keep exact equal 1/3 slots
        val shortWords = listOf("the", "and", "in")
        val shortMeasured = shortWords.map(measure)
        val shortBounds = layoutEnglishSlots(
            shortMeasured.map { it + slotPad },
            shortMeasured.map { it * (minSize / baseSize) + slotPad },
            available,
        )
        for (s in 0..2) {
            assertEquals(available / 3f, shortBounds[s].second - shortBounds[s].first, 1e-3f)
        }

        // Single long word in middle slot stays centered by borrowing equally from empty left/right slots
        val loneMeasured = measure("internationalization")
        val loneBounds = layoutEnglishSlots(
            listOf(0f, loneMeasured + slotPad, 0f),
            listOf(0f, loneMeasured * (minSize / baseSize) + slotPad, 0f),
            available,
        )
        assertEquals(available / 2f, (loneBounds[1].first + loneBounds[1].second) / 2f, 1e-3f)
        assertEquals(loneMeasured + slotPad, loneBounds[1].second - loneBounds[1].first, 1e-3f)
    }
}

/** Nunito ExtraBold's advances at 18 dp, from the font file, for the letters the tests use */
private val NUNITO_18 = mapOf('"' to 8.66f, 'a' to 10.03f, 'b' to 10.62f, 'c' to 8.60f, 'd' to 10.98f, 'e' to 9.88f,
    'h' to 10.71f, 'i' to 4.82f, 'k' to 9.76f, 'l' to 5.04f, 'n' to 10.71f, 'o' to 10.60f, 'q' to 10.98f, 'r' to 7.42f,
    's' to 8.86f, 't' to 7.27f, 'u' to 10.62f, 'w' to 15.10f, 'z' to 8.92f, '…' to 14.04f)
