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
        val barDp = 1.2f
        for (count in listOf(0, 1, 3)) {
            val layout = layoutCandidatePages(
                textWidths = List(count) { 21.6f },
                minWidths = List(count) { 58f },
                available = available,
                button = button,
                expanded = false,
                compactMin = 46f,
                cellPad = 16f * barDp,
                compactPad = 12f * barDp,
            )
            assertFalse("count=$count should not show expand", layout.showExpand)
            assertEquals(available, candidateViewport(available, layout.showExpand, button), 1e-4f)
        }
        // No candidates on a bar whose controls exceed its width still does not show expand
        val emptyNeg = layoutCandidatePages(emptyList(), emptyList(), available = -10f, button = button, expanded = false,
            compactMin = 46f, cellPad = 16f * barDp, compactPad = 12f * barDp)
        assertFalse(emptyNeg.showExpand)
    }

    /** #429: when candidates overflow the bar, the expand arrow shows and the viewport reserves room for it. */
    @Test
    fun expandShownWhenCandidatesOverflow() {
        val barDp = 1.2f
        val layout = layoutCandidatePages(
            textWidths = List(10) { 64.8f },
            minWidths = List(10) { 58f },
            available = available,
            button = button,
            expanded = false,
            compactMin = 46f,
            cellPad = 16f * barDp,
            compactPad = 12f * barDp,
        )
        assertTrue(layout.showExpand)
        assertEquals(available - button, candidateViewport(available, layout.showExpand, button), 1e-4f)
    }

    /** #429: while expanded, the collapse arrow stays shown even if all candidates fit, so the user can close it. */
    @Test
    fun collapseStaysShownWhileExpandedEvenWhenCandidatesFit() {
        val barDp = 1.2f
        for (count in listOf(0, 1, 3)) {
            val layout = layoutCandidatePages(
                textWidths = List(count) { 21.6f },
                minWidths = List(count) { 58f },
                available = available,
                button = button,
                expanded = true,
                compactMin = 46f,
                cellPad = 16f * barDp,
                compactPad = 12f * barDp,
            )
            assertTrue("count=$count while expanded should show collapse", layout.showExpand)
            assertEquals(available - button, candidateViewport(available, layout.showExpand, button), 1e-4f)
        }
    }

    /** #491: a candidate cut off by the expand arrow isn't shown, so the expanded view starts with it. */
    @Test
    fun cutCandidateGoesToTheExpandedView() {
        val viewport = candidateViewport(available, true, button)
        assertEquals(2, wholeCandidates(listOf(58f, 116f, viewport + 20f, viewport + 78f), viewport))
        assertEquals(1, wholeCandidates(listOf(viewport, viewport + 58f), viewport))
    }

    /** #828: English SLOTS hides expand while fitting in 3-slot Tier 1 and shows expand when paged or expanded. */
    @Test
    fun englishSlotsExpandOnlyWhenPagedOrExpanded() {
        val dp = 1.2f
        val avail = 411f - 45f * dp
        val shortWidths = listOf("the", "and", "for").map { measureEnglish(it, dp) }
        val shortLayout = layoutEnglishCandidates(shortWidths, false, avail, 45f * dp, false, 26f * dp, 12f * dp, 58f, 46f, 16f * dp, 12f * dp)
        assertFalse(shortLayout.paged)
        assertFalse(shortLayout.showExpand)

        val shortExpanded = layoutEnglishCandidates(shortWidths, false, avail, 45f * dp, true, 26f * dp, 12f * dp, 58f, 46f, 16f * dp, 12f * dp)
        assertTrue(shortExpanded.paged)
        assertTrue(shortExpanded.showExpand)

        val longWidths = listOf("acknowledgement", "unfortunately", "recommendation").map { measureEnglish(it, dp) }
        val longLayout = layoutEnglishCandidates(longWidths, false, avail, 45f * dp, false, 26f * dp, 12f * dp, 58f, 46f, 16f * dp, 12f * dp)
        assertTrue(longLayout.paged)
        assertTrue(longLayout.showExpand)
    }

    /** #828: everyday short/medium English triples stay in classic 3-slot mode on 360 dp and 411 dp with zero ellipsis. */
    @Test
    fun englishEverydayWordsStayInClassicThreeSlots() {
        val dp = 1.2f
        val menuButton = 45f * dp
        val slotPad = 26f * dp
        val compactSlotPad = 12f * dp
        val cellPad = 16f * dp
        val compactPad = 12f * dp

        for (bar in listOf(360f, 411f)) {
            val avail = bar - menuButton

            // Short everyday words: exact equal thirds at full 1.0x with roomy normal slot padding
            val shortWords = listOf("the", "and", "for")
            val shortWidths = shortWords.map { measureEnglish(it, dp) }
            val shortLayout = layoutEnglishCandidates(
                textWidths = shortWidths,
                corrected = false,
                available = avail,
                button = menuButton,
                expanded = false,
                slotPad = slotPad,
                compactSlotPad = compactSlotPad,
                cellMin = 58f,
                compactMin = 46f,
                cellPad = cellPad,
                compactPad = compactPad,
            )
            assertFalse("short words at $bar dp must stay in 3-slot mode", shortLayout.paged)
            assertFalse(shortLayout.showExpand)
            assertEquals(1, shortLayout.pageCount)
            assertEquals(listOf(1, 0, 2), shortLayout.cells.map { it.index }) // center = #0
            for (cell in shortLayout.cells) {
                assertEquals(1f, cell.scale, 1e-4f)
                assertFalse(cell.compact)
                assertEquals(avail / 3f, cell.right - cell.left, 1e-3f)
                assertTrue(shortWidths[cell.index] <= (cell.right - cell.left) - slotPad + 1e-2f)
            }

            // Medium everyday words: still stay in classic 3-slot mode at >= 0.78x with zero clipping
            val medWords = listOf("tomorrow", "together", "tonight")
            val medWidths = medWords.map { measureEnglish(it, dp) }
            val medLayout = layoutEnglishCandidates(
                textWidths = medWidths,
                corrected = false,
                available = avail,
                button = menuButton,
                expanded = false,
                slotPad = slotPad,
                compactSlotPad = compactSlotPad,
                cellMin = 58f,
                compactMin = 46f,
                cellPad = cellPad,
                compactPad = compactPad,
            )
            assertFalse("medium words at $bar dp must stay in 3-slot mode", medLayout.paged)
            assertFalse(medLayout.showExpand)
            assertEquals(listOf(1, 0, 2), medLayout.cells.map { it.index })
            for (cell in medLayout.cells) {
                assertTrue("scale ${cell.scale} must stay >= $MIN_PAGE_SCALE", cell.scale >= MIN_PAGE_SCALE - 1e-4f)
                assertTrue(PAGE_SCALE_STEPS.any { kotlin.math.abs(it - cell.scale) < 1e-4f })
                val pad = if (cell.compact) compactSlotPad else slotPad
                assertTrue(medWidths[cell.index] * cell.scale <= (cell.right - cell.left) - pad + 1e-2f)
            }
        }
    }

    /** #828: long 3-word English sets switch cleanly to whole-candidate horizontal paging with zero ellipsis and zero clipping. */
    @Test
    fun englishLongWordsFallBackToWholeCandidatePagingWithoutEllipsis() {
        val dp = 1.2f
        val menuButton = 45f * dp
        val slotPad = 26f * dp
        val compactSlotPad = 12f * dp
        val cellPad = 16f * dp
        val compactPad = 12f * dp

        val cases = listOf(
            Triple("three long words", listOf("acknowledgement", "unfortunately", "recommendation"), false),
            Triple("three infra words", listOf("internationalization", "implementation", "infrastructure"), false),
            Triple("corrected long literal", listOf("authentication", "\"authdntication\"", "authentications"), true),
        )

        for (bar in listOf(360f, 411f)) {
            val avail = bar - menuButton
            val expectedViewport = avail - menuButton
            for ((name, labels, corrected) in cases) {
                val widths = labels.map { measureEnglish(it, dp) }
                val layout = layoutEnglishCandidates(
                    textWidths = widths,
                    corrected = corrected,
                    available = avail,
                    button = menuButton,
                    expanded = false,
                    slotPad = slotPad,
                    compactSlotPad = compactSlotPad,
                    cellMin = 58f,
                    compactMin = 46f,
                    cellPad = cellPad,
                    compactPad = compactPad,
                )
                assertTrue("$name at $bar dp must switch to paged fallback", layout.paged)
                assertTrue("$name at $bar dp must show expand chevron", layout.showExpand)
                assertEquals(expectedViewport, layout.pageWidth, 1e-3f)
                assertTrue("$name at $bar dp should span >= 2 pages", layout.pageCount >= 2)
                assertEquals(labels.size, layout.cells.size)
                // Priority order [0, 1, 2]: candidate 0 (pink chip) is first on page 0
                assertEquals(listOf(0, 1, 2), layout.cells.map { it.index })
                assertEquals(0, layout.cells[0].page)
                assertEquals(0f, layout.cells[0].left, 1e-4f)

                for (cell in layout.cells) {
                    val pageStart = cell.page * layout.pageWidth
                    val pageEnd = (cell.page + 1) * layout.pageWidth
                    assertTrue("$name cell ${cell.index} left out of page", cell.left >= pageStart - 1e-4f)
                    assertTrue("$name cell ${cell.index} right clips page", cell.right <= pageEnd + 1e-4f)
                    assertTrue("$name cell ${cell.index} scale ${cell.scale} below readability floor", cell.scale >= MIN_PAGE_SCALE - 1e-4f)
                    val pad = if (cell.compact) compactPad else cellPad
                    assertTrue(
                        "$name cell ${cell.index} ('${labels[cell.index]}') must fit whole with zero clipping",
                        widths[cell.index] * cell.scale <= (cell.right - cell.left) - pad + 1e-2f,
                    )
                }

                // Expanded mode keeps paged layout with collapse chevron and page 0 aligns with wholeCandidates
                val expandedLayout = layoutEnglishCandidates(
                    textWidths = widths,
                    corrected = corrected,
                    available = avail,
                    button = menuButton,
                    expanded = true,
                    slotPad = slotPad,
                    compactSlotPad = compactSlotPad,
                    cellMin = 58f,
                    compactMin = 46f,
                    cellPad = cellPad,
                    compactPad = compactPad,
                )
                assertTrue(expandedLayout.paged)
                assertTrue(expandedLayout.showExpand)
                val shown = wholeCandidates(expandedLayout.cells.map { it.right }, expandedLayout.pageWidth)
                assertEquals(expandedLayout.cells.count { it.page == 0 }, shown)
                assertTrue("page 0 must show >= 1 candidate while expanded", shown in 1 until labels.size)
            }
        }
    }

    /** #828: single ultra-long English word fits whole across the bar with zero ellipsis and zero clipping. */
    @Test
    fun englishSingleUltraLongWordFitsWholeWithoutEllipsis() {
        val dp = 1.2f
        val menuButton = 45f * dp
        val slotPad = 26f * dp
        val compactSlotPad = 12f * dp
        val cellPad = 16f * dp
        val compactPad = 12f * dp

        for (bar in listOf(360f, 411f)) {
            val avail = bar - menuButton
            for (word in listOf("supercalifragilisticexpialidocious", "supercalifragilisticexpialidocious_extra_long")) {
                val w = measureEnglish(word, dp)
                val layout = layoutEnglishCandidates(
                    textWidths = listOf(w),
                    corrected = false,
                    available = avail,
                    button = menuButton,
                    expanded = false,
                    slotPad = slotPad,
                    compactSlotPad = compactSlotPad,
                    cellMin = 58f,
                    compactMin = 46f,
                    cellPad = cellPad,
                    compactPad = compactPad,
                )
                assertFalse("single word must not show expand button", layout.showExpand)
                assertEquals(1, layout.pageCount)
                assertEquals(1, layout.cells.size)
                val cell = layout.cells.single()
                assertEquals(0, cell.index)
                assertTrue(cell.left >= -1e-4f && cell.right <= avail + 1e-4f)
                val pad = if (layout.paged) (if (cell.compact) compactPad else cellPad)
                    else (if (cell.compact) compactSlotPad else slotPad)
                assertTrue(
                    "'$word' at $bar dp must fit whole with zero clipping",
                    w * cell.scale <= (cell.right - cell.left) - pad + 1e-2f,
                )
            }
        }
    }

    /** #828: narrow 144 dp floating English bar keeps candidates visible and legible with zero ellipsis. */
    @Test
    fun narrow144DpFloatingEnglishKeepsCandidatesVisibleWithoutEllipsis() {
        val dp = 1.2f
        val barWidth = 144f
        val buttonPref = 45f * dp
        val compactMin = 46f
        val controls = fitBarControls(barWidth, chipPref = 0f, menuPref = buttonPref, expandPref = buttonPref, minStrip = compactMin)
        val avail = barWidth - controls.menuWidth
        assertEquals(compactMin, avail - controls.expandWidth, 1e-3f)

        val words = listOf("acknowledgement", "unfortunately", "recommendation")
        val widths = words.map { measureEnglish(it, dp) }
        val layout = layoutEnglishCandidates(
            textWidths = widths,
            corrected = false,
            available = avail,
            button = controls.expandWidth,
            expanded = false,
            slotPad = 26f * dp,
            compactSlotPad = 12f * dp,
            cellMin = 58f,
            compactMin = compactMin,
            cellPad = 16f * dp,
            compactPad = 12f * dp,
        )
        assertTrue(layout.paged)
        assertTrue(layout.showExpand)
        assertEquals(compactMin, layout.pageWidth, 1e-3f)
        assertEquals(3, layout.cells.size)
        for (cell in layout.cells) {
            val pageStart = cell.page * layout.pageWidth
            val pageEnd = (cell.page + 1) * layout.pageWidth
            assertTrue(cell.left >= pageStart - 1e-4f && cell.right <= pageEnd + 1e-4f)
            val pad = if (cell.compact) 12f * dp else 16f * dp
            assertTrue(widths[cell.index] * cell.scale <= (cell.right - cell.left) - pad + 1e-2f)
        }
    }

    /** #828: quick clipboard chip alongside English next-words avoids ellipsis and clipping on both narrow and wide bars. */
    @Test
    fun quickClipboardChipWithEnglishNextWordsHasZeroEllipsisOrClipping() {
        val dp = 1.2f
        val menuButton = 45f * dp
        val words = listOf("the", "to", "and")
        val widths = words.map { measureEnglish(it, dp) }

        // Long clipboard chip on 360 dp leaves ~126 dp: cleanly falls back to paging with zero clipping
        val narrowAvail = 360f - menuButton - 180f // 126 dp
        val narrowLayout = layoutEnglishCandidates(
            textWidths = widths,
            corrected = false,
            available = narrowAvail,
            button = menuButton,
            expanded = false,
            slotPad = 26f * dp,
            compactSlotPad = 12f * dp,
            cellMin = 58f,
            compactMin = 46f,
            cellPad = 16f * dp,
            compactPad = 12f * dp,
        )
        assertTrue(narrowLayout.paged)
        assertTrue(narrowLayout.showExpand)
        assertEquals(narrowAvail - menuButton, narrowLayout.pageWidth, 1e-3f)
        for (cell in narrowLayout.cells) {
            assertTrue(cell.left >= cell.page * narrowLayout.pageWidth - 1e-4f)
            assertTrue(cell.right <= (cell.page + 1) * narrowLayout.pageWidth + 1e-4f)
            val pad = if (cell.compact) 12f * dp else 16f * dp
            assertTrue(widths[cell.index] * cell.scale <= (cell.right - cell.left) - pad + 1e-2f)
        }

        // Short clipboard chip on 411 dp leaves ~280 dp: stays in classic 3-slot mode at full 1.0x
        val wideAvail = 411f - menuButton - 77f // 280 dp
        val wideLayout = layoutEnglishCandidates(
            textWidths = widths,
            corrected = false,
            available = wideAvail,
            button = menuButton,
            expanded = false,
            slotPad = 26f * dp,
            compactSlotPad = 12f * dp,
            cellMin = 58f,
            compactMin = 46f,
            cellPad = 16f * dp,
            compactPad = 12f * dp,
        )
        assertFalse(wideLayout.paged)
        assertFalse(wideLayout.showExpand)
        assertEquals(listOf(1, 0, 2), wideLayout.cells.map { it.index })
        assertTrue(wideLayout.cells.all { it.scale == 1f })
    }

    /** #828: English Style.SLOTS consistently caps both Tier 1 and Tier 2 to the top 3 candidates even when engine returns up to 18. */
    @Test
    fun englishMoreThanThreeCandidatesStayCappedToTopThree() {
        val dp = 1.2f
        val menuButton = 45f * dp
        val slotPad = 26f * dp
        val compactSlotPad = 12f * dp
        val cellPad = 16f * dp
        val compactPad = 12f * dp

        // 6 short words (like 3 top words + emoji + tail): Tier 1 keeps strictly indices [1, 0, 2]
        val manyShort = listOf("the", "and", "for", "that", "with", "this")
        val shortWidths = manyShort.map { measureEnglish(it, dp) }
        for (bar in listOf(360f, 411f)) {
            val avail = bar - menuButton
            val layout = layoutEnglishCandidates(shortWidths, false, avail, menuButton, false, slotPad, compactSlotPad, 58f, 46f, cellPad, compactPad)
            assertFalse("6 short words at $bar dp must stay in Tier 1 3-slot mode", layout.paged)
            assertEquals(MAX_ENGLISH_SLOTS, layout.cells.size)
            assertEquals(listOf(1, 0, 2), layout.cells.map { it.index })
            assertTrue(layout.cells.all { it.scale == 1f })
        }

        // 18 long words (engine kMaxResults = 18): Tier 2 paging and expanded mode both expose ONLY top 3 [0, 1, 2]
        val manyLong = listOf(
            "acknowledgement", "unfortunately", "recommendation",
            "internationalization", "implementation", "infrastructure",
            "authentication", "authentications", "configuration",
            "representation", "characterization", "responsibility",
            "communication", "understanding", "accomplishment",
            "administration", "transformation", "recommendation",
        )
        val longWidths = manyLong.map { measureEnglish(it, dp) }
        for (bar in listOf(360f, 411f)) {
            val avail = bar - menuButton
            val layout = layoutEnglishCandidates(longWidths, false, avail, menuButton, false, slotPad, compactSlotPad, 58f, 46f, cellPad, compactPad)
            assertTrue("18 long words at $bar dp must use Tier 2 paging", layout.paged)
            assertTrue(layout.showExpand)
            assertEquals("Tier 2 must stay capped to top 3", MAX_ENGLISH_SLOTS, layout.cells.size)
            assertEquals(listOf(0, 1, 2), layout.cells.map { it.index })
            for (cell in layout.cells) {
                assertTrue(cell.scale >= MIN_PAGE_SCALE - 1e-4f)
                val pad = if (cell.compact) compactPad else cellPad
                assertTrue(longWidths[cell.index] * cell.scale <= (cell.right - cell.left) - pad + 1e-2f)
            }

            val expanded = layoutEnglishCandidates(longWidths, false, avail, menuButton, true, slotPad, compactSlotPad, 58f, 46f, cellPad, compactPad)
            assertEquals(MAX_ENGLISH_SLOTS, expanded.cells.size)
            assertEquals(listOf(0, 1, 2), expanded.cells.map { it.index })
            val shown = wholeCandidates(expanded.cells.map { it.right }, expanded.pageWidth)
            assertTrue("expanded grid remainder must stay within top 3", shown in 1 until MAX_ENGLISH_SLOTS)
        }
    }

    /** #828: narrow 144 dp floating keyboard with text or image clipboard chip preserves >=46 dp viewport and never overlaps controls. */
    @Test
    fun narrow144DpFloatingWithClipboardChipPreservesViewportAndNeverOverlaps() {
        val dp = 1.2f
        val barWidth = 144f
        val buttonPref = 45f * dp // 54 dp
        val compactMin = 46f
        val imageClipPref = 76f * dp // 91.2 dp
        val imageClipMin = 68f * dp // 81.6 dp
        val textClipPref = 48f + 52f * dp // 110.4 dp (width/3 + 52*dp)
        val textClipMin = 52f * dp + 1.5f * 14f * dp // 87.6 dp

        // 1. 144 dp with multiple candidates (expand chevron reserved) + image OR text clipboard chip:
        //    clip hides cleanly so menu + expand never overlap and candidate strip keeps full 46 dp viewport!
        val multiControls = fitBarControls(barWidth, chipPref = 0f, menuPref = buttonPref, expandPref = buttonPref, minStrip = compactMin)
        val imgClipMulti = fitClipChipWidth(barWidth, multiControls, imageClipPref, imageClipMin, compactMin)
        val txtClipMulti = fitClipChipWidth(barWidth, multiControls, textClipPref, textClipMin, compactMin)
        assertEquals("image clip must hide on 144 dp when candidates need expand chevron", 0f, imgClipMulti, 1e-4f)
        assertEquals("text clip must hide on 144 dp when candidates need expand chevron", 0f, txtClipMulti, 1e-4f)
        assertTrue(multiControls.menuWidth + imgClipMulti + multiControls.expandWidth <= barWidth - compactMin + 1e-3f)
        val multiAvail = barWidth - multiControls.menuWidth - imgClipMulti
        val multiLayout = layoutEnglishCandidates(
            textWidths = listOf("the", "to", "and").map { measureEnglish(it, dp) },
            corrected = false,
            available = multiAvail,
            button = multiControls.expandWidth,
            expanded = false,
            slotPad = 26f * dp,
            compactSlotPad = 12f * dp,
            cellMin = 58f,
            compactMin = compactMin,
            cellPad = 16f * dp,
            compactPad = 12f * dp,
        )
        assertTrue(multiLayout.cells.isNotEmpty())
        assertEquals(compactMin, multiLayout.pageWidth, 1e-3f)
        assertTrue("menu + clip must stay strictly left of expand button", multiControls.menuWidth + imgClipMulti <= barWidth - multiControls.expandWidth - compactMin + 1e-3f)

        // 2. 144 dp with 1 candidate (no expand chevron reserved) + image OR text clipboard chip:
        //    menu stays full 54 dp, clip hides cleanly, single candidate gets full 90 dp (>= 46 dp)!
        val singleControls = fitBarControls(barWidth, chipPref = 0f, menuPref = buttonPref, expandPref = 0f, minStrip = compactMin)
        assertEquals(buttonPref, singleControls.menuWidth, 1e-4f)
        assertEquals(0f, fitClipChipWidth(barWidth, singleControls, imageClipPref, imageClipMin, compactMin), 1e-4f)
        assertEquals(0f, fitClipChipWidth(barWidth, singleControls, textClipPref, textClipMin, compactMin), 1e-4f)

        // 3. 144 dp with 0 candidates (idle bar, no expand chevron, minStrip = 0):
        //    clip chip fits right beside the full 54 dp menu without overflowing 144 dp!
        val emptyControls = fitBarControls(barWidth, chipPref = 0f, menuPref = buttonPref, expandPref = 0f, minStrip = 0f)
        val emptyImgW = fitClipChipWidth(barWidth, emptyControls, imageClipPref, imageClipMin, minStrip = 0f)
        val emptyTxtW = fitClipChipWidth(barWidth, emptyControls, textClipPref, textClipMin, minStrip = 0f)
        assertEquals(90f, emptyImgW, 1e-3f)
        assertEquals(90f, emptyTxtW, 1e-3f)
        assertTrue(emptyControls.menuWidth + emptyImgW <= barWidth + 1e-3f)
        assertTrue(emptyControls.menuWidth + emptyTxtW <= barWidth + 1e-3f)

        // 4. Intermediate 260 dp floating bar with candidates + text/image clip:
        //    text clip compacts to fit (leaving >= 46 dp strip + 54 dp menu + 54 dp expand); image clip fits full 91.2 dp!
        val midWidth = 260f
        val midControls = fitBarControls(midWidth, chipPref = 0f, menuPref = buttonPref, expandPref = buttonPref, minStrip = compactMin)
        val midImgW = fitClipChipWidth(midWidth, midControls, imageClipPref, imageClipMin, compactMin)
        val midTxtW = fitClipChipWidth(midWidth, midControls, 140f, textClipMin, compactMin)
        assertEquals(imageClipPref, midImgW, 1e-3f)
        assertEquals(260f - 54f - 54f - 46f, midTxtW, 1e-3f) // compacted from 140 dp -> 106 dp
        assertTrue(midControls.menuWidth + midTxtW + midControls.expandWidth <= midWidth - compactMin + 1e-3f)

        // 5. Standard 360 dp phone bar: both text and image clips keep their full preferred widths
        val phoneControls = fitBarControls(360f, chipPref = 0f, menuPref = buttonPref, expandPref = buttonPref, minStrip = compactMin)
        assertEquals(imageClipPref, fitClipChipWidth(360f, phoneControls, imageClipPref, imageClipMin, compactMin), 1e-3f)
        assertEquals(182.4f, fitClipChipWidth(360f, phoneControls, 182.4f, textClipMin, compactMin), 1e-3f)
    }

    /** #828: clip label truncation never overflows on wide leading glyphs, never splits surrogate pairs, and returns "" if "…" cannot fit. */
    @Test
    fun truncateClipLabelHandlesNarrowBudgetWideGlyphAndEmojiSurrogates() {
        val measure: (String) -> Float = { s ->
            var w = 0f
            var i = 0
            while (i < s.length) {
                val cp = s.codePointAt(i)
                val step = Character.charCount(cp)
                w += when {
                    cp == '…'.code -> 14f
                    cp == 'W'.code -> 20f
                    step == 2 -> 20f // surrogate-pair emoji
                    else -> 10f
                }
                i += step
            }
            w
        }
        val breakCount: (String, Float) -> Int = { s, max ->
            var w = 0f
            var count = 0
            for (i in s.indices) {
                val cw = when {
                    s[i] == 'W' -> 20f
                    Character.isHighSurrogate(s[i]) || Character.isLowSurrogate(s[i]) -> 10f
                    else -> 10f
                }
                if (w + cw > max + 1e-4f) break
                w += cw
                count = i + 1
            }
            count
        }

        // Budget smaller than "…" (14f): returns "" so caller hides chip defensively
        assertEquals("", truncateClipLabel("World", 10f, measure, breakCount))

        // Narrow budget (25f): "…" is 14f, remaining 11f cannot fit wide "W" (20f) -> returns "…" instead of overflowing "W…"
        assertEquals("…", truncateClipLabel("World", 25f, measure, breakCount))

        // Leading surrogate-pair emoji ("😀hello"): breakCount lands at n=1 (high surrogate) -> backs off to "…", no unpaired surrogate!
        val emojiOnly = truncateClipLabel("😀hello", 25f, measure, breakCount)
        assertEquals("…", emojiOnly)
        assertFalse(emojiOnly.any { Character.isSurrogate(it) })

        // Mid-string surrogate-pair emoji ("a😀hello"): budget 35f -> 21f after "…" -> breakCount lands at n=2 ('a' + high surrogate) -> backs off to "a…"
        val afterAscii = truncateClipLabel("a😀hello", 35f, measure, breakCount)
        assertEquals("a…", afterAscii)
        assertFalse(afterAscii.any { Character.isSurrogate(it) })

        // Sufficient room keeps whole emoji intact ("a😀…")
        assertEquals("a😀…", truncateClipLabel("a😀hello", 45f, measure, breakCount))

        // Short text that already fits stays untouched
        assertEquals("hi", truncateClipLabel("  hi  ", 40f, measure, breakCount))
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
            val gridRoom = w - 16f
            val gridBase = 18f
            val longGridText = 30 * gridBase // 540 > w
            val gridFitted = fitCellTextSize(longGridText, gridRoom, gridBase)
            assertTrue("grid text at width $w must fit in $gridRoom", longGridText * (gridFitted / gridBase) <= gridRoom + 1e-3f)
        }

        // CandidateGrid full-size spanning on 411 dp (6 cols of 68.5 dp, textSize = 18 dp, pad = 16 dp):
        // multi-character candidates span extra columns at full 1.0x instead of shrinking into 1 column,
        // falling back to continuous shrink only when wider than the full row.
        val grid411 = candidateGridColumns(411, density = 1f)
        assertEquals(6, grid411.columns)
        // 3-char phrase (54 dp + 16 pad = 70 > 68.5) spans 2 cols at full 1.0x instead of crushing into 1 col
        assertEquals(2, candidateGridSpan(3 * 18f, grid411.colWidth, grid411.columns, pad = 16f))
        assertEquals(18f, fitQuantizedTextSize(3 * 18f, 2 * grid411.colWidth - 16f, 18f), 1e-4f)
        // 4-char and 6-char phrases (72 dp, 108 dp + 16 pad <= 137) fit in 2 cols at full 1.0x
        assertEquals(2, candidateGridSpan(4 * 18f, grid411.colWidth, grid411.columns, pad = 16f))
        assertEquals(2, candidateGridSpan(6 * 18f, grid411.colWidth, grid411.columns, pad = 16f))
        // 7-char and 8-char phrases (126 dp, 144 dp + 16 pad > 137) span 3 cols at full 1.0x
        assertEquals(3, candidateGridSpan(7 * 18f, grid411.colWidth, grid411.columns, pad = 16f))
        assertEquals(3, candidateGridSpan(8 * 18f, grid411.colWidth, grid411.columns, pad = 16f))
        // Ultra-long 35-char full-row phrase falls back to continuous shrink below 0.78x with zero clipping
        val ultraLongGrid = fitQuantizedTextSize(35 * 18f, 411f - 16f, 18f)
        assertTrue(ultraLongGrid < 18f * MIN_PAGE_SCALE)
        assertTrue((35 * 18f) * (ultraLongGrid / 18f) <= 411f - 16f + 1e-3f)
    }

    /** #864: CandidateGrid aligns columns across mixed zh/ja/en lengths and enforces readability floor + ellipsis on extreme lengths. */
    @Test
    fun candidateGridAlignmentSpanningAndReadabilityFloor() {
        fun linearMeasure(s: String, size: Float): Float {
            var w = 0f
            for (ch in s) {
                w += if (ch.code > 0x2E80) size else size * 0.55f
            }
            return w
        }

        // Mixed Chinese 2-char and 1-char candidates on 411 dp (6 cols of 68.5 dp): every 1-char and 2-char item fits in 1 col,
        // and columns align identically across rows.
        val zhLabels = listOf("测试", "测时", "策试", "册谥", "测", "策", "侧", "册", "厕", "笧", "恻", "测试项目")
        val zhCells = layoutCandidateGrid(zhLabels, width = 411, density = 1f, rowHeight = 40f, pad = 16f, baseTextSize = 18f, measureAt = ::linearMeasure)
        assertEquals(zhLabels.size, zhCells.size)
        for (i in 0 until 6) {
            assertEquals(0, zhCells[i].row)
            assertEquals(1, zhCells[i].span)
            assertEquals(i, zhCells[i].col)
        }
        // Row 1 items col 0..4 align exactly with row 0 cols 0..4; partial row 1 omits trailing divider after its last cell.
        for (c in 0 until 5) {
            assertEquals(zhCells[c].left, zhCells[6 + c].left, 1e-4f)
            assertEquals(zhCells[c].right, zhCells[6 + c].right, 1e-4f)
            assertEquals(c < 4, zhCells[6 + c].showRightDivider)
        }
        for (c in 0 until 6) {
            assertEquals(c < 5, zhCells[c].showRightDivider)
        }
        // 4-char phrase ("测试项目") spans 2 columns cleanly on row 2 without squeezing into 1 column, and has no trailing divider.
        val phrase = zhCells.last()
        assertEquals(2, phrase.span)
        assertEquals(2, phrase.row)
        assertEquals(0, phrase.col)
        assertEquals(18f, phrase.textSize, 1e-4f)
        assertFalse(phrase.ellipsized)
        assertFalse(phrase.showRightDivider)

        // Extreme-length Japanese sentence on narrow 144 dp floating keyboard: shrinks to MIN_GRID_TEXT_SIZE_DP (10 dp),
        // then ellipsizes with "…" so it stays readable and fits strictly within width - pad while preserving full label.
        val extremeJa = "これは非常に長い日本語の変換候補テキストで狭いフローティングキーボードでも読める必要があります"
        val narrowCells = layoutCandidateGrid(listOf("今日", extremeJa), width = 144, density = 1f, rowHeight = 40f, pad = 16f, baseTextSize = 18f, measureAt = ::linearMeasure)
        assertEquals(2, narrowCells.size)
        assertFalse(narrowCells[0].showRightDivider) // single cell before wrapped full-row cell has no trailing divider
        val longCell = narrowCells[1]
        assertEquals(2, longCell.span) // full row (2 cols on 144 dp)
        assertEquals(MIN_GRID_TEXT_SIZE_DP, longCell.textSize, 1e-4f)
        assertTrue(longCell.ellipsized)
        assertEquals(extremeJa, longCell.label) // untouched for TalkBack & commit
        assertTrue(longCell.drawnLabel.endsWith("…"))
        assertTrue(linearMeasure(longCell.drawnLabel, longCell.textSize) <= 144f - 16f + 1e-3f)

        // English mixed short + very long word on 360 dp (5 cols of 72 dp): short words fit in 1 col,
        // long words span multiple columns, and super-long words never drop below MIN_GRID_TEXT_SIZE_DP.
        val enLabels = listOf("the", "test", "testing", "internationalization", "supercalifragilisticexpialidocioussupercalifragilisticexpialidocious")
        val enCells = layoutCandidateGrid(enLabels, width = 360, density = 1f, rowHeight = 40f, pad = 16f, baseTextSize = 18f, measureAt = ::linearMeasure)
        assertEquals(1, enCells[0].span)
        assertEquals(1, enCells[1].span)
        assertTrue(enCells[3].span >= 3)
        assertEquals(5, enCells[4].span)
        assertTrue(enCells[4].textSize >= MIN_GRID_TEXT_SIZE_DP - 1e-4f)
        assertTrue(enCells[4].ellipsized)
        assertTrue(linearMeasure(enCells[4].drawnLabel, enCells[4].textSize) <= 360f - 16f + 1e-3f)

        // Grapheme-safe ellipsis (#864): never splits combining marks, regional-indicator flags, or ZWJ emoji,
        // trims dangling hyphen/space before "…", and returns "" if even "…" exceeds available room.
        val fixedClusterMeasure: (String) -> Float = { s ->
            val b = graphemeBoundaries(s)
            (b.size - 1) * 10f
        }
        assertEquals("", ellipsizeTextToWidth("hello", room = 5f, measure = fixedClusterMeasure))
        assertEquals("café…", ellipsizeTextToWidth("cafe\u0301-world", room = 50f, measure = fixedClusterMeasure).replace("e\u0301", "é"))
        assertEquals("cafe\u0301…", ellipsizeTextToWidth("cafe\u0301-world", room = 60f, measure = fixedClusterMeasure))
        val flag = "\uD83C\uDDEF\uD83C\uDDF5" // 🇯🇵
        val flagUs = "\uD83C\uDDFA\uD83C\uDDF8" // 🇺🇸
        val zwjFamily = "\uD83D\uDC68\u200D\uD83D\uDC69\u200D\uD83D\uDC67\u200D\uD83D\uDC66" // 👨‍👩‍👧‍👦
        assertEquals("${flag}…", ellipsizeTextToWidth("${flag}${flagUs}${zwjFamily}ok", room = 20f, measure = fixedClusterMeasure))
        assertEquals("${flag}${flagUs}…", ellipsizeTextToWidth("${flag}${flagUs}${zwjFamily}ok", room = 30f, measure = fixedClusterMeasure))
        assertEquals("${flag}${flagUs}${zwjFamily}…", ellipsizeTextToWidth("${flag}${flagUs}${zwjFamily}ok", room = 40f, measure = fixedClusterMeasure))
    }

    /** #821, #828: English layout safely handles degenerate/zero available room without crashing or negative widths. */
    @Test
    fun englishLayoutSafeWithMinimalOrEmptyInput() {
        val dp = 1.2f
        val empty = layoutEnglishCandidates(emptyList(), false, 306f, 54f, false, 26f * dp, 12f * dp, 58f, 46f, 16f * dp, 12f * dp)
        assertFalse(empty.paged)
        assertFalse(empty.showExpand)
        assertTrue(empty.cells.isEmpty())

        val emptyExpanded = layoutEnglishCandidates(emptyList(), false, 306f, 54f, true, 26f * dp, 12f * dp, 58f, 46f, 16f * dp, 12f * dp)
        assertTrue(emptyExpanded.paged)
        assertTrue(emptyExpanded.showExpand)
        assertTrue(emptyExpanded.cells.isEmpty())

        val degenerate = layoutEnglishCandidates(listOf(120f), false, 0f, 54f, false, 26f * dp, 12f * dp, 58f, 46f, 16f * dp, 12f * dp)
        assertTrue(degenerate.cells.isEmpty())
        assertEquals(0f, degenerate.pageWidth, 1e-4f)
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

    /** #821: fitCellTextSize stays safe with minimal positive room. */
    @Test
    fun fitCellTextSizeSafeWithMinimalPositiveRoom() {
        val size = fitCellTextSize(140f, maxOf(1f, -10f), 18f)
        assertTrue(size in 1f..18f)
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

    /** #821, #828: English 3-slot mode redistributes spare sibling room cleanly without ellipsis or sub-0.78x squinting. */
    @Test
    fun englishSlotsRedistributeSiblingRoomToAvoidEllipsis() {
        val dp = 1.2f
        val slotPad = 26f * dp // 31.2 dp
        val compactSlotPad = 12f * dp // 14.4 dp (matches COMPACT_CELL_PAD_DP so Tier 1/2 have zero gap)
        val menuButton = 45f * dp
        val available360 = 360f - menuButton // 306 dp on narrow 360 dp phone
        val available411 = 411f - menuButton // 357 dp on standard 411 dp phone

        // "internationalization" alongside "the" and "in" on 360 dp: fits in classic 3-slot mode at 0.88x by borrowing sibling slack!
        // Note: order = [1, 0, 2], so index 0 ("internationalization") sits in the center slot.
        val words = listOf("internationalization", "the", "in")
        val widths = words.map { measureEnglish(it, dp) }
        val layout360 = layoutEnglishCandidates(
            textWidths = widths,
            corrected = false,
            available = available360,
            button = menuButton,
            expanded = false,
            slotPad = slotPad,
            compactSlotPad = compactSlotPad,
            cellMin = 58f,
            compactMin = 46f,
            cellPad = 16f * dp,
            compactPad = 12f * dp,
        )
        assertFalse("1 long + 2 short should fit in classic 3-slot mode on 360 dp", layout360.paged)
        assertEquals(listOf(1, 0, 2), layout360.cells.map { it.index })
        assertEquals(0f, layout360.cells[0].left, 1e-4f)
        assertEquals(layout360.cells[0].right, layout360.cells[1].left, 1e-4f)
        assertEquals(layout360.cells[1].right, layout360.cells[2].left, 1e-4f)
        assertEquals(available360, layout360.cells[2].right, 1e-4f)
        val centerCell = layout360.cells[1]
        assertTrue("middle slot should borrow sibling spare room", centerCell.right - centerCell.left > available360 / 3f + 50f)
        assertTrue(centerCell.scale >= MIN_PAGE_SCALE - 1e-4f)
        for (cell in layout360.cells) {
            val pad = if (cell.compact) compactSlotPad else slotPad
            assertTrue(widths[cell.index] * cell.scale <= (cell.right - cell.left) - pad + 1e-2f)
        }

        // Medium siblings ("internationalization", "quick", "brown"): fits in classic 3-slot mode on BOTH 360 dp (0.78x) and 411 dp (0.88x)!
        val medWords = listOf("internationalization", "quick", "brown")
        val medWidths = medWords.map { measureEnglish(it, dp) }
        for (avail in listOf(available360, available411)) {
            val medLayout = layoutEnglishCandidates(medWidths, false, avail, menuButton, false, slotPad, compactSlotPad, 58f, 46f, 16f * dp, 12f * dp)
            assertFalse("medium siblings should fit 3-slot mode on avail=$avail", medLayout.paged)
            assertTrue(medLayout.cells.all { it.scale >= MIN_PAGE_SCALE - 1e-4f })
        }

        // Slightly longer siblings ("internationalization", "through", "because"): fits 3-slot on 411 dp, switches cleanly to multi-page Tier 2 on 360 dp!
        val borderWords = listOf("internationalization", "through", "because")
        val borderWidths = borderWords.map { measureEnglish(it, dp) }
        val border411 = layoutEnglishCandidates(borderWidths, false, available411, menuButton, false, slotPad, compactSlotPad, 58f, 46f, 16f * dp, 12f * dp)
        assertFalse("borderline siblings fit 3-slot mode on 411 dp", border411.paged)
        val border360 = layoutEnglishCandidates(borderWidths, false, available360, menuButton, false, slotPad, compactSlotPad, 58f, 46f, 16f * dp, 12f * dp)
        assertTrue("borderline siblings exceeding 0.78x on 360 dp switch cleanly to multi-page Tier 2", border360.paged)
        assertTrue(border360.showExpand)
        assertTrue(border360.pageCount >= 2)
        assertTrue(border360.cells.all { it.scale >= MIN_PAGE_SCALE - 1e-4f })

        // Single long word in middle slot stays centered by borrowing equally from empty left/right slots
        val loneMeasured = measureEnglish("internationalization", dp)
        val loneLayout = layoutEnglishCandidates(listOf(loneMeasured), false, available360, menuButton, false, slotPad, compactSlotPad, 58f, 46f, 16f * dp, 12f * dp)
        assertFalse(loneLayout.paged)
        val loneCell = loneLayout.cells.single()
        assertEquals(available360 / 2f, (loneCell.left + loneCell.right) / 2f, 1e-3f)
        assertEquals(loneMeasured + slotPad, loneCell.right - loneCell.left, 1e-3f)
    }

    @Test fun incrementalPagerMatchesFullLayoutAndMinimizesMeasurements() {
        val widths = List(128) { i ->
            when {
                i == 0 -> 140f
                i % 17 == 0 -> 420f // ultra-long candidate wider than viewport
                i % 5 == 0 -> 120f
                else -> 44f + (i % 4) * 18f
            }
        }
        val minWidths = List(128) { i -> if (i == 0) 122f else 58f }
        val available = 360f
        val button = 54f
        val cellPad = 19.2f

        val full = layoutCandidatePages(
            textWidths = widths,
            minWidths = minWidths,
            available = available,
            button = button,
            expanded = false,
            compactMin = 58f,
            cellPad = cellPad,
            compactPad = cellPad,
            minScale = 1f,
        )

        var measureCalls = 0
        val pager = IncrementalCandidatePager(
            count = 32,
            hasMore = true,
            measureText = { i -> measureCalls++; widths[i] },
            minWidthAt = { i -> minWidths[i] },
            available = available,
            button = button,
            expanded = false,
            compactMin = 58f,
            cellPad = cellPad,
            compactPad = cellPad,
            minScale = 1f,
        )
        assertEquals(full.showExpand, pager.showExpand)
        assertEquals(full.pageWidth, pager.pageWidth, 1e-4f)

        // Initial collapsed typing only packs 2 pages, measuring a small fraction of 128 candidates.
        val packed = ArrayList<CandidateCell>()
        packed += pager.packUpTo(2)
        assertTrue("expected <= 20 measureText calls for initial 2 pages, got $measureCalls", measureCalls <= 20)
        assertTrue("extent must allow scrolling to next page while unpacked candidates remain", pager.extent >= 3 * pager.pageWidth - 1e-3f)

        // Simulate native lazily delivering the remaining candidates (32 -> 128) before hitting the 32 boundary.
        pager.extend(128, newHasMore = false)
        var target = 3
        while (!pager.done) {
            packed += pager.packUpTo(target)
            target += 2
        }
        assertEquals(full.pageCount, pager.packedPages)
        assertEquals(full.extent, pager.extent, 1e-3f)
        assertEquals(full.cells.size, packed.size)
        for (i in full.cells.indices) {
            val expected = full.cells[i]
            val actual = packed[i]
            assertEquals("index mismatch at $i", expected.index, actual.index)
            assertEquals("page mismatch at $i", expected.page, actual.page)
            assertEquals("left mismatch at $i", expected.left, actual.left, 1e-3f)
            assertEquals("right mismatch at $i", expected.right, actual.right, 1e-3f)
            assertEquals("scale mismatch at $i", expected.scale, actual.scale, 1e-4f)
            assertEquals("compact mismatch at $i", expected.compact, actual.compact)
        }
    }

    @Test fun incrementalPagerAt32BoundaryHasNoEmptyPageAndPreservesScrollOnExtension() {
        val widths = List(128) { i -> 54f + (i % 5) * 14f }
        val minWidths = List(128) { 58f }
        val available = 360f
        val button = 54f
        val cellPad = 19.2f

        // User scrolls all the way to the 32-candidate boundary before the 128-candidate extension arrives.
        val pager = IncrementalCandidatePager(
            count = 32,
            hasMore = true,
            measureText = { i -> widths[i] },
            minWidthAt = { i -> minWidths[i] },
            available = available,
            button = button,
            expanded = false,
            compactMin = 58f,
            cellPad = cellPad,
            compactPad = cellPad,
            minScale = 1f,
        )
        while (!pager.done) pager.packUpTo(pager.packedPages + 2)
        assertEquals(32, pager.packedCount)

        // While waiting at the 32-candidate boundary, extent must NOT advertise an unpopulated trailing page.
        val boundaryPages = pager.packedPages
        assertEquals(boundaryPages * pager.pageWidth, pager.extent, 1e-3f)
        val boundaryScroll = (boundaryPages - 1) * pager.pageWidth

        // Once the 128-candidate prefix extension arrives, repacking with keepScroll=true keeps the user on
        // the boundary page (never snaps back to 0) and repacks the provisional final page cleanly to match full layout.
        val repacked = IncrementalCandidatePager(
            count = 128,
            hasMore = false,
            measureText = { i -> widths[i] },
            minWidthAt = { i -> minWidths[i] },
            available = available,
            button = button,
            expanded = false,
            compactMin = 58f,
            cellPad = cellPad,
            compactPad = cellPad,
            minScale = 1f,
        )
        val targetPages = ((boundaryScroll / repacked.pageWidth).toInt() + 2).coerceAtLeast(2)
        val cells = ArrayList<CandidateCell>()
        cells += repacked.packUpTo(targetPages)
        val maxScroll = (repacked.extent - repacked.pageWidth).coerceAtLeast(0f)
        val keptScroll = snapPageTarget(boundaryScroll, 0f, Float.MAX_VALUE, repacked.pageWidth, maxScroll)
        assertEquals("scroll must stay on the boundary page after late extension", boundaryScroll, keptScroll, 1e-3f)

        while (!repacked.done) cells += repacked.packUpTo(repacked.packedPages + 2)
        val full = layoutCandidatePages(widths, minWidths, available, button, false, 58f, cellPad, cellPad, 1f)
        assertEquals(full.cells, cells)
    }

    @Test fun lazyExpansionTrackerRetriesAfterSupersededAndFailedRequests() {
        val tracker = LazyExpansionTracker(triggerMargin = 8)
        assertTrue(tracker.onList(1))
        assertFalse(tracker.onList(1))

        // Before approaching the 32-candidate boundary, no request fires.
        assertFalse(tracker.shouldRequest(expanded = false, hasMore = true, packedCount = 12, loadedCount = 32))

        // Near the boundary (packedCount >= 24), fires once for generation 1.
        assertTrue(tracker.shouldRequest(expanded = false, hasMore = true, packedCount = 24, loadedCount = 32))
        assertFalse(tracker.shouldRequest(expanded = false, hasMore = true, packedCount = 28, loadedCount = 32))

        // LM refresh delivers generation 2 with the same first 32 candidates while already at the boundary:
        // replacement request MUST fire instead of stalling.
        assertTrue(tracker.onList(2))
        assertTrue(tracker.shouldRequest(expanded = false, hasMore = true, packedCount = 28, loadedCount = 32))
        assertFalse(tracker.shouldRequest(expanded = false, hasMore = true, packedCount = 30, loadedCount = 32))

        // Stale failure for generation 1 must not reset generation 2's in-flight request.
        tracker.resetRequest(1)
        assertFalse(tracker.shouldRequest(expanded = false, hasMore = true, packedCount = 30, loadedCount = 32))

        // Failed/null response for generation 2 resets it so the next scroll retries cleanly.
        tracker.resetRequest(2)
        assertTrue(tracker.shouldRequest(expanded = false, hasMore = true, packedCount = 32, loadedCount = 32))

        // Never fires when expanded or when hasMore is false.
        tracker.resetRequest(2)
        assertFalse(tracker.shouldRequest(expanded = true, hasMore = true, packedCount = 32, loadedCount = 32))
        assertFalse(tracker.shouldRequest(expanded = false, hasMore = false, packedCount = 32, loadedCount = 32))
    }

    @Test fun retainExpandedCandidatesPreventsShrinkOnMatchingLmRefresh() {
        val full128 = List(128) { "词$it" }
        val prefix32 = Array(32) { "词$it" }

        // Matching preedit + matching 32-candidate prefix + hasMore: retain all 128 while refreshing full list.
        assertTrue(shouldRetainExpandedCandidates(full128, prefix32, "ni hao", "ni hao", nextHasMore = true))

        // Different preedit (new keystroke), changed prefix (LM re-ranked top 32), or no more candidates: do not retain.
        assertFalse(shouldRetainExpandedCandidates(full128, prefix32, "ni hao", "ni haom", nextHasMore = true))
        val reranked32 = prefix32.copyOf().apply { this[0] = "你好" }
        assertFalse(shouldRetainExpandedCandidates(full128, reranked32, "ni hao", "ni hao", nextHasMore = true))
        assertFalse(shouldRetainExpandedCandidates(full128, prefix32, "ni hao", "ni hao", nextHasMore = false))
        assertFalse(shouldRetainExpandedCandidates(full128.take(32), prefix32, "ni hao", "ni hao", nextHasMore = true))
    }
}

private fun measureEnglish(word: String, dp: Float): Float =
    word.sumOf { (NUNITO_18[it] ?: 10.0f).toDouble() }.toFloat() * dp

/** Nunito ExtraBold's advances at 18 dp, from sebtype_nunito_extrabold.ttf, for the letters the tests use */
private val NUNITO_18 = mapOf(
    'a' to 10.03f, 'b' to 10.98f, 'c' to 8.60f, 'd' to 10.98f, 'e' to 9.88f, 'f' to 6.88f, 'g' to 11.07f,
    'h' to 10.71f, 'i' to 4.82f, 'j' to 4.91f, 'k' to 10.04f, 'l' to 5.99f, 'm' to 16.00f, 'n' to 10.71f,
    'o' to 10.60f, 'p' to 10.98f, 'q' to 10.98f, 'r' to 7.42f, 's' to 8.86f, 't' to 7.27f, 'u' to 10.62f,
    'v' to 9.61f, 'w' to 15.50f, 'x' to 10.06f, 'y' to 9.59f, 'z' to 8.64f, '"' to 8.66f, '_' to 9.00f, '…' to 14.04f,
)
