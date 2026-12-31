package dev.sebb.sebtype

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.os.Trace
import dev.sebb.sebtype.Icons.Icon
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * The bar over the keys, as today's keyboard draws it. From the left: 日本語's あ|ア chip (#38), the action
 * bar's button (SebType's pig in a cream circle, pink while the action bar is open; hidden while 中文 or 日本語
 * is typed), then the candidates; incognito shows no badge here (#698). 中文 and 日本語 put them in cells at
 * least 58 dp wide (日本語's first 122 dp) with lines between them, scrolling sideways, the first on a pink chip
 * (#28), and the chevron at the right end opens all of them. English uses three balanced slots when all words fit
 * legibly without truncation (first candidate in the middle on the chip; a typed word space would correct on the
 * right, in quotes) and falls back to whole-candidate paging otherwise so English candidates never ellipsize (#828).
 * While 中文 sets itself up, or after its setup
 * failed, a notice takes the candidates' place; with nothing typed, the text or image just copied is offered
 * (#53 B8). Over a panel (All Actions, emoji, …) it shows ← and the panel's title instead, and All Actions'
 * button, or the emoji and clipboard panels' search (#281). Every size below is in the bar's dp, [BAR_SCALE]
 * times the screen's (#697).
 */
@SuppressLint("ViewConstructor")
class CandidateBar(context: Context, private val texts: Texts, private val listener: Listener) : ItemsView(context, vertical = false) {
    interface Listener {
        fun onCandidate(index: Int, text: String)
        fun onMenu()
        fun onChip()
        fun onExpand()
        fun onNotice()
        fun onClip()
        fun onHeaderButton()
        fun onSearch()
        fun onMoreCandidates() {}
    }

    /**
     * Over a panel: its title, and the button at the right end (Edit actions), if any. [search] labels the
     * search at the right end: a pill with it written (emoji, as today's) or ([pill] false) a magnifier.
     */
    data class Header(val title: String, val button: String?, val search: String? = null, val pill: Boolean = false)

    enum class Style { CELLS, WIDE_FIRST, SLOTS }

    companion object {
        /** The bar's height in its own dp; on screen it is [BAR_SCALE] times that */
        const val HEIGHT_DP = 40
        /** The bar's height on screen, in pixels */
        fun height(density: Float) = (HEIGHT_DP * BAR_SCALE * density).toInt()
    }

    /** One dp of the bar: the screen's dp, scaled up so candidates are easy to read */
    private val dp = resources.displayMetrics.density * BAR_SCALE
    private val px = Picnic.pixel(context).toFloat()
    private val barHeight = height(resources.displayMetrics.density)
    private val button = 45 * dp
    private val chipWidth = 78.5f * dp
    // The cells' minimum widths stay in the screen's dp: they grow with the bigger text, not by themselves,
    // so the bar still shows as many candidates (#697).
    private val cellWidth = 58 * resources.displayMetrics.density
    private val wideWidth = 122 * resources.displayMetrics.density
    private val compactCellWidth = COMPACT_CELL_MIN_DP * resources.displayMetrics.density
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Picnic.fonts(context).first
        textSize = 18 * dp
        color = Picnic.INK
    }
    /** An English slot's word, shrunk to fit (#454) */
    private val slotText = Paint(text)
    private val small = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Picnic.fonts(context).first
        textSize = 14 * dp
        color = Picnic.MUTED
    }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
    // The launcher's pig, a 108 dp canvas with the subject centred inside a 32 dp radius (art/make-icon.py),
    // drawn at half that size so the pig's radius becomes 16 dp. Shrunk that far, plain bilinear sampling
    // would make its pixel art shimmer; mipmaps keep it smooth.
    private val pig = BitmapFactory.decodeResource(resources, R.mipmap.ic_launcher_pig, BitmapFactory.Options().apply { inScaled = false })
        .apply { setHasMipMap(true) }
    private val pigPaint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val pigRect = RectF()
    private val stroke = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeWidth = 1.5f * dp }
    private val title = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = 17 * dp; color = Picnic.INK }
    /** The header's title and button, their text shrunk to fit a narrow keyboard (floating, resized, #283) */
    private val fitted = Paint(title)
    /** The header title's room, between ← and the header's button */
    private var titleSize = 0f
    private var buttonSize = 0f
    private var buttonTextWidth = 0f
    private val hints = CandidateHints(text, dp)
    private var details = CandidateDetails(emptyList(), BooleanArray(0))
    /** Uniform hint-band reservation across the bar so labels and learned dots stay vertically aligned. */
    private var reserveHintBand = false
    private val kana = Paint(Paint.ANTI_ALIAS_FLAG).apply { textSize = 17 * dp; textAlign = Paint.Align.CENTER }

    private var candidates = emptyList<String>()
    private var hasMore = false
    private var chip: String? = null
    private var notice: String? = null
    private var header: Header? = null
    private var clip: Clipboard.Quick? = null
    private var typing = false
    private var style = Style.CELLS
    private var corrected = false
    private var barOpen = false
    var expanded = false
        private set
    /** Where the scrolling candidates start: after the fixed controls on the left */
    private var start = 0f
    /** Whether the expand/collapse button is shown at the right end of the bar (#429) */
    private var showExpand = false
    /** True while [Style.SLOTS] has fallen back to whole-candidate paging because 3 slots cannot fit legibly (#828) */
    private var slotsPaged = false
    /** Effective width of the expand/collapse button (compacted on narrow floating keyboards, #821) */
    private var expandWidth = button
    /** Notifies the host when the number of whole candidates shown in the bar changes while expanded (#821) */
    var onShownCountChanged: ((Int) -> Unit)? = null
    private var lastExpandedShown = -1
    /** A new list waits for its first draw, which android/perf/keys.sql times as key → candidates (#559) */
    private var newList = false
    /** Precomputed text metrics per candidate index so [drawItem] never calls measureText on scroll frames (#821) */
    private var drawn = emptyArray<DrawnCandidate?>()
    /** Lazy incremental page packer for collapsed CJK/9-key candidate strips so we only measure visible pages + 1 ahead. */
    private var pager: IncrementalCandidatePager? = null
    /** Backing list of items for O(1) lazy page appends while scrolling. */
    private var barItems: ArrayList<Item>? = null
    /** Tracks per-generation lazy expansion requests so superseded/failed fetches retry cleanly. */
    private val expansion = LazyExpansionTracker()
    /** Precomputed quick-clipboard text label fitted inside its chip width so [drawItem] never calls breakText (#828) */
    private var clipText: String? = null

    private class DrawnCandidate(
        val label: String,
        val textSize: Float,
        val textWidth: Float,
        val naturalWidth: Float,
        val hint: CandidateHint?,
    )

    private object Role {
        const val CANDIDATE = "android.widget.TextView"
        const val BUTTON = "android.widget.Button"
    }

    private enum class Kind { MENU, CHIP, NOTICE, EXPAND, CLIP, HEADER_BUTTON, SEARCH }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) =
        setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), barHeight)

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = rebuild(false)

    /** Clears a pending lazy-expansion request for [gen] so a failed or superseded fetch can retry. */
    fun resetMoreRequest(gen: Int) {
        expansion.resetRequest(gen)
    }

    /**
     * [typing]: a word or composition is being typed; otherwise the candidates are next words.
     * [corrected]: English's first candidate is what a space commits instead of the word typed, the second.
     * [hasMore]: whether native holds additional candidates beyond [candidates] to fetch lazily on scroll/expand.
     * [listGen]: monotonically increasing generation of the backing native state so superseded requests re-fire.
     */
    fun show(candidates: List<String>, typing: Boolean, style: Style, corrected: Boolean, barOpen: Boolean, chip: String?,
             notice: String?, header: Header?, expanded: Boolean, clip: Clipboard.Quick?,
             hasMore: Boolean = false, listGen: Int = 0,
             comments: List<String> = emptyList(), learned: BooleanArray = BooleanArray(0)) {
        val next = CandidateDetails(comments, learned)
        val sameDetails = candidates.size >= this.candidates.size && details.matchesPrefix(next, this.candidates.size)
        details = next
        val same = candidates == this.candidates
        val sameMeta = typing == this.typing && style == this.style && corrected == this.corrected && barOpen == this.barOpen &&
            chip == this.chip && notice == this.notice && header == this.header &&
            expanded == this.expanded && clip == this.clip
        val genChanged = expansion.onList(listGen)
        if (same && sameDetails && sameMeta && hasMore == this.hasMore) {
            if (genChanged) maybeRequestMore()
            return
        }

        // Prefix extension path: native delivered the remaining candidates (e.g. 32 -> 128) for the same list.
        val isPrefixExtension = !same && sameDetails && sameMeta && !expanded && header == null && notice == null &&
            style != Style.SLOTS && candidates.size > this.candidates.size &&
            this.candidates.isNotEmpty() && isPrefixMatch(this.candidates, candidates)
        if (isPrefixExtension) {
            val nextReserve = next.hasAny(candidates.size)
            val activePager = pager
            if (nextReserve == reserveHintBand && activePager != null && activePager.packedCount < this.candidates.size) {
                // Fast in-place continuation: already-packed pages did not touch the 32-candidate boundary
                // and hint-band reservation did not change.
                this.candidates = candidates
                this.hasMore = hasMore
                val extendedDrawn = arrayOfNulls<DrawnCandidate>(candidates.size)
                System.arraycopy(drawn, 0, extendedDrawn, 0, minOf(drawn.size, extendedDrawn.size))
                drawn = extendedDrawn
                activePager.extend(candidates.size, hasMore)
                packForScroll(scroll)
                invalidate()
                return
            }
            // User already packed up to the 32-candidate boundary, or the extension introduced the first
            // hint/learned dot: rebuild uniformly while preserving the current scroll position.
            this.candidates = candidates
            this.hasMore = hasMore
            rebuild(keepScroll = true)
            return
        }

        this.typing = typing
        this.style = style
        this.corrected = corrected
        this.barOpen = barOpen
        this.candidates = candidates
        this.hasMore = hasMore
        this.chip = chip
        this.notice = notice
        this.header = header
        this.expanded = expanded
        this.clip = clip
        if (!same) newList = true
        rebuild(keepScroll = same)
    }

    private fun isPrefixMatch(prefix: List<String>, full: List<String>): Boolean {
        for (i in 0 until prefix.size) if (prefix[i] != full[i]) return false
        return true
    }

    override fun onDraw(canvas: Canvas) {
        if (!newList) return super.onDraw(canvas)
        newList = false
        // An explicit section: the release build's minifier renames the views the framework's own slices name.
        Trace.beginSection("SebType candidates")
        try {
            super.onDraw(canvas)
        } finally {
            Trace.endSection()
        }
    }

    private fun rebuild(keepScroll: Boolean) {
        if (width == 0) return
        val h = height.toFloat()
        val out = ArrayList<Item>()
        pager = null
        barItems = null
        var x = 0f
        val header = header
        if (header != null) {
            out += Item(RectF(x, 0f, x + button, h), texts[R.string.back], Role.BUTTON, fixed = true, tag = Kind.MENU)
            var end = width.toFloat()
            header.button?.let {
                val w = minOf(title.measureText(it) + 32 * dp, width - button - 8 * dp)
                out += Item(RectF(width - w - 8 * dp, 0f, width.toFloat(), h), it, Role.BUTTON, fixed = true, tag = Kind.HEADER_BUTTON)
                buttonSize = fit(it, w - 24 * dp)
                buttonTextWidth = fitted.measureText(it)
                end = width - w - 8 * dp
            }
            header.search?.let {
                val w = if (header.pill) 128 * dp else button
                out += Item(RectF(width - w - 4 * dp, 0f, width - 4 * dp, h), it, Role.BUTTON, fixed = true, tag = Kind.SEARCH)
                end = minOf(end, width - w - 4 * dp)
            }
            titleSize = fit(header.title, end - button - 6 * dp - 8 * dp)
            showExpand = false
            slotsPaged = false
            drawn = emptyArray()
            clipText = null
            start = width.toFloat()
            setItems(out, 0f)
            return
        }
        val slots = style == Style.SLOTS
        val visibleCount = if (slots) minOf(candidates.size, MAX_ENGLISH_SLOTS) else candidates.size
        val minStrip = if (notice == null && visibleCount > 0) compactCellWidth else 0f
        val controls = fitBarControls(
            barWidth = width.toFloat(),
            chipPref = if (chip != null) chipWidth else 0f,
            menuPref = if (!typing || slots) button else 0f,
            expandPref = if (notice == null && (visibleCount > 1 || expanded)) button else 0f,
            minStrip = minStrip,
        )
        expandWidth = controls.expandWidth
        chip?.let {
            out += Item(RectF(x, 0f, x + controls.chipWidth, h), it, Role.BUTTON, fixed = true, tag = Kind.CHIP)
            x += controls.chipWidth
        }
        if (!typing || slots) {
            out += Item(RectF(x, 0f, x + controls.menuWidth, h), texts[if (barOpen) R.string.close_menu else R.string.open_menu],
                Role.BUTTON, fixed = true, tag = Kind.MENU)
            x += controls.menuWidth
        }
        start = x
        var extent = 0f
        val notice = notice
        val clip = clip
        if (notice != null) {
            showExpand = false
            slotsPaged = false
            drawn = emptyArray()
            clipText = null
            out += Item(RectF(0f, 0f, (width - start).coerceAtLeast(0f), h), notice, Role.CANDIDATE, tag = Kind.NOTICE)
        } else {
            // The copied text or image on a chip, before any next words; clamped or hidden on narrow floating
            // bars so fixed controls never overlap and candidates keep at least compactCellWidth (#828).
            var fittedClipText: String? = null
            if (clip != null) {
                val rawText = clip.text
                val prefW = if (rawText != null) {
                    small.measureText(clipLabel(rawText, width / 3f)) + 52 * dp
                } else {
                    76 * dp
                }
                val minClipW = if (rawText != null) minOf(prefW, 52 * dp + 1.5f * small.textSize) else 68 * dp
                val clipW = fitClipChipWidth(
                    barWidth = width.toFloat(),
                    controls = controls,
                    clipPref = prefW,
                    minClipWidth = minClipW,
                    minStrip = minStrip,
                )
                if (clipW > 0f) {
                    if (rawText != null) {
                        val label = clipLabel(rawText, minOf(width / 3f, (clipW - 52 * dp).coerceAtLeast(0f)))
                        if (label.isNotEmpty()) {
                            fittedClipText = label
                            val actualW = minOf(clipW, small.measureText(label) + 52 * dp)
                            out += Item(RectF(x, 0f, x + actualW, h), texts[R.string.quick_clip], Role.BUTTON, fixed = true, tag = Kind.CLIP)
                            x += actualW
                            start = x
                        }
                    } else {
                        out += Item(RectF(x, 0f, x + clipW, h), texts[R.string.quick_clip_image], Role.BUTTON, fixed = true, tag = Kind.CLIP)
                        x += clipW
                        start = x
                    }
                }
            }
            clipText = fittedClipText
            val available = (width - start).coerceAtLeast(0f)
            val precomputed = arrayOfNulls<DrawnCandidate>(visibleCount)
            reserveHintBand = details.hasAny(candidates.size)
            val cellPad = 2 * CELL_PAD_DP * dp
            val compactPad = 2 * COMPACT_CELL_PAD_DP * dp
            if (slots) {
                val slotPad = 2 * SLOT_PAD_DP * dp
                val compactSlotPad = 2 * COMPACT_SLOT_PAD_DP * dp
                val labels = List(visibleCount) { i ->
                    if (corrected && i == 1) "\"${candidates[i]}\"" else candidates[i]
                }
                val measured = List(visibleCount) { text.measureText(labels[it]) }
                val layout = layoutEnglishCandidates(
                    textWidths = measured,
                    corrected = corrected,
                    available = available,
                    button = expandWidth,
                    expanded = expanded,
                    slotPad = slotPad,
                    compactSlotPad = compactSlotPad,
                    cellMin = cellWidth,
                    compactMin = compactCellWidth,
                    cellPad = cellPad,
                    compactPad = compactPad,
                )
                slotsPaged = layout.paged
                showExpand = layout.showExpand
                extent = layout.extent
                val cells = if (expanded && layout.paged) layout.cells.filter { it.page == 0 } else layout.cells
                for (cell in cells) {
                    val label = labels[cell.index]
                    val cellW = cell.right - cell.left
                    val pad = if (layout.paged) (if (cell.compact) compactPad else cellPad)
                        else (if (cell.compact) compactSlotPad else slotPad)
                    val room = maxOf(1f, cellW - pad)
                    val baseW = measured[cell.index]
                    val naturalW = if (layout.paged) maxOf(cellWidth, baseW + cellPad) else baseW + slotPad
                    precomputed[cell.index] = precomputeCandidate(
                        label, baseW, naturalW, room, cell.scale, hints.layout(details, cell.index, cellW, reserveHintBand),
                    )
                    out += Item(RectF(cell.left, 0f, cell.right, h), label, Role.CANDIDATE, tag = cell.index)
                }
            } else {
                slotsPaged = false
                // Lazily measure and pack only the pages needed for the current scroll position (+ 1 page ahead),
                // or page 0 only while expanded, instead of measuring all 128 CJK candidates on every keystroke.
                val inc = IncrementalCandidatePager(
                    count = candidates.size,
                    hasMore = hasMore,
                    measureText = { i -> text.measureText(candidates[i]) },
                    minWidthAt = { i -> if (i == 0 && style == Style.WIDE_FIRST) wideWidth else cellWidth },
                    available = available,
                    button = expandWidth,
                    expanded = expanded,
                    compactMin = cellWidth,
                    cellPad = cellPad,
                    compactPad = cellPad,
                    minScale = 1f,
                )
                showExpand = inc.showExpand
                val targetPages = if (expanded) {
                    1
                } else if (keepScroll && scroll > 0f && inc.pageWidth > 0f) {
                    ((scroll / inc.pageWidth).toInt() + 2).coerceAtLeast(2)
                } else {
                    2
                }
                val initialCells = inc.packUpTo(targetPages)
                extent = inc.extent
                appendPackedCells(inc, initialCells, precomputed, out, h, cellPad, compactPad)
                if (!expanded) {
                    pager = inc
                    barItems = out
                }
            }
            drawn = precomputed
            if (showExpand)
                out += Item(RectF(width - expandWidth, 0f, width.toFloat(), h),
                    texts[if (expanded) R.string.fewer_candidates else R.string.more_candidates],
                    Role.BUTTON, fixed = true, tag = Kind.EXPAND)
            maybeRequestMore()
        }
        // Scrolling items are placed from 0; the view draws them after the controls. While expanded the bar
        // stays at page 0, so the expanded view goes on right after what it shows (#491, #821).
        setItems(out, if (expanded) 0f else extent, keepScroll)
        if (expanded) {
            val shown = shownCount()
            if (shown != lastExpandedShown) {
                lastExpandedShown = shown
                onShownCountChanged?.invoke(shown)
            }
        } else {
            lastExpandedShown = -1
        }
    }

    private fun appendPackedCells(
        inc: IncrementalCandidatePager,
        cells: List<CandidateCell>,
        precomputed: Array<DrawnCandidate?>,
        out: ArrayList<Item>,
        h: Float,
        cellPad: Float,
        compactPad: Float,
    ) {
        for (i in 0 until cells.size) {
            val cell = cells[i]
            val c = candidates[cell.index]
            val cellW = cell.right - cell.left
            val pad = if (cell.compact) compactPad else cellPad
            val room = maxOf(1f, cellW - pad)
            val baseW = inc.measuredWidth(cell.index)
            val minW = if (cell.index == 0 && style == Style.WIDE_FIRST) wideWidth else cellWidth
            val naturalW = maxOf(minW, baseW + cellPad)
            precomputed[cell.index] = precomputeCandidate(
                c, baseW, naturalW, room, cell.scale, hints.layout(details, cell.index, cellW, reserveHintBand),
            )
            out += Item(RectF(cell.left, 0f, cell.right, h), c, Role.CANDIDATE, tag = cell.index)
        }
    }

    private fun maybeRequestMore() {
        val inc = pager ?: return
        if (expansion.shouldRequest(expanded, hasMore, inc.packedCount, candidates.size)) {
            listener.onMoreCandidates()
        }
    }

    private fun packForScroll(currentScroll: Float) {
        val inc = pager ?: return
        val out = barItems ?: return
        val vp = inc.pageWidth
        if (vp <= 0f) return
        val neededPages = ((currentScroll / vp).toInt() + 2).coerceAtLeast(2)
        if (inc.packedPages < neededPages && !inc.done) {
            val newlyPacked = inc.packUpTo(neededPages)
            if (newlyPacked.isNotEmpty()) {
                val cellPad = 2 * CELL_PAD_DP * dp
                val compactPad = 2 * COMPACT_CELL_PAD_DP * dp
                appendPackedCells(inc, newlyPacked, drawn, out, height.toFloat(), cellPad, compactPad)
            }
            updateItemsInPlace(out, inc.extent)
        } else {
            // Even if no new page was packed right now, extent may have updated after extend().
            updateItemsInPlace(out, inc.extent)
        }
        maybeRequestMore()
    }

    override fun onScrollChanged(scroll: Float) {
        if (!expanded && pager != null) packForScroll(scroll)
    }

    /** How many candidates the bar shows whole: the expanded view goes on after them */
    fun shownCount() = wholeCandidates(items.filter { it.tag is Int }.map { it.rect.right }, viewport())

    override fun viewport() = candidateViewport((width - start).coerceAtLeast(0f), showExpand, expandWidth).coerceAtLeast(0f)

    override fun pageWidth() =
        if (header == null && notice == null && (style != Style.SLOTS || slotsPaged) && !expanded) viewport() else 0f

    override fun origin() = start

    override fun clipScrolling(canvas: Canvas) {
        canvas.clipRect(start, 0f, start + viewport(), height.toFloat())
    }

    override fun onTap(item: Item) {
        when (val tag = item.tag) {
            is Int -> candidates.getOrNull(tag)?.let { listener.onCandidate(tag, it) }
            Kind.MENU -> listener.onMenu()
            Kind.CHIP -> listener.onChip()
            Kind.EXPAND -> listener.onExpand()
            Kind.NOTICE -> listener.onNotice()
            Kind.CLIP -> listener.onClip()
            Kind.HEADER_BUTTON -> listener.onHeaderButton()
            Kind.SEARCH -> listener.onSearch()
        }
    }

    override fun drawItem(canvas: Canvas, item: Item) {
        val r = item.rect
        val cy = r.centerY()
        when (val tag = item.tag) {
            is Int -> {
                // Draw using metrics precomputed in rebuild() so scroll/draw frames never call measureText (#821).
                val d = drawn.getOrNull(tag) ?: return
                val slots = style == Style.SLOTS && !slotsPaged
                slotText.textSize = d.textSize
                val w = d.textWidth
                val half = if (slots) {
                    val slotInset = minOf(5 * dp, maxOf(2 * dp, r.width() / 2 - (w / 2 + 3 * dp)))
                    minOf(maxOf(0f, r.width() / 2 - slotInset), maxOf(24 * dp, w / 2 + (SLOT_PAD_DP - 5) * dp))
                } else candidateChipHalfWidth(r.width(), d.naturalWidth, w, dp)
                val offset = d.hint?.labelOffset ?: 0f
                if (tag == 0) {
                    val inset = if (offset < 0f) 8 * dp else 7 * dp
                    PixelFrame.CHIP.draw(canvas, r.centerX() - half, r.top + inset + offset,
                        r.centerX() + half, r.bottom - inset + offset, px)
                }
                // A thin line between candidates; English's slots have one before the middle and the right one,
                // and paged modes omit a leading line on the first candidate of each page.
                val page = pageWidth()
                val atPageStart = page > 0f && abs(r.left - (r.left / page).roundToInt() * page) < 0.5f
                val line = if (slots) r.left > 0.5f else tag != 0 && !atPageStart
                if (line) fill.apply { color = Picnic.OUTLINE }.let { canvas.drawRect(r.left, cy - 12.5f * dp, r.left + dp, cy + 12.5f * dp, it) }
                canvas.drawText(d.label, r.centerX() - w / 2, cy + offset + d.textSize * 0.35f, slotText)
                d.hint?.let { hints.draw(canvas, it, r.centerX(), cy) }
            }
            Kind.NOTICE -> canvas.drawText(item.label, r.left + 8 * dp, cy + small.textSize * 0.35f, small)
            // Over a panel: ← and its title, as today's action panel
            Kind.MENU -> if (header != null) {
                Icons.draw(canvas, Icon.PREVIOUS, r.centerX(), cy, 22 * dp, Picnic.INK)
                // Too small to read beside the button, the title goes: ← and the button say enough.
                val name = header?.title.orEmpty()
                fitted.textSize = titleSize
                if (titleSize >= MIN_TITLE_DP * dp) canvas.drawText(name, r.right + 6 * dp, cy + fitted.textSize * 0.35f, fitted)
            } else {
                val cx = r.centerX()
                val radius = minOf(PIG_RADIUS_DP * dp, r.width() * 0.45f)
                canvas.drawCircle(cx, cy, radius, fill.apply { color = if (barOpen) Picnic.PINK else Picnic.CREAM })
                val half = 54 * radius / 32
                pigRect.set(cx - half, cy - half, cx + half, cy + half)
                canvas.drawBitmap(pig, null, pigRect, pigPaint)
            }
            // An outlined pill, as today's Edit actions
            Kind.HEADER_BUTTON -> {
                val half = 16 * dp
                stroke.color = Picnic.OUTLINE
                canvas.drawRoundRect(r.left, cy - half, r.right - 8 * dp, cy + half, half, half, stroke)
                fitted.textSize = buttonSize
                canvas.drawText(item.label, (r.left + r.right - 8 * dp) / 2 - buttonTextWidth / 2, cy + fitted.textSize * 0.35f, fitted)
            }
            Kind.CLIP -> {
                val half = 14 * dp
                fill.color = Picnic.CREAM
                canvas.drawRoundRect(r.left + 6 * dp, cy - half, r.right - 6 * dp, cy + half, half, half, fill)
                Icons.draw(canvas, Icon.CLIPBOARD, r.left + 22 * dp, cy, 16 * dp, Picnic.INK)
                val label = clipText
                if (label != null) canvas.drawText(label, r.left + 36 * dp, cy + small.textSize * 0.35f, small)
                else Icons.draw(canvas, Icon.IMAGE, r.left + 48 * dp, cy, 18 * dp, Picnic.INK)
            }
            // Today's search: a cream pill with the magnifier and "Search" (emoji), or the magnifier alone
            Kind.SEARCH -> if (header?.pill == true) {
                val half = 18 * dp
                fill.color = Picnic.CREAM
                canvas.drawRoundRect(r.left, cy - half, r.right, cy + half, half, half, fill)
                Icons.draw(canvas, Icon.SEARCH, r.left + 20 * dp, cy, 20 * dp, Picnic.INK)
                canvas.drawText(item.label, r.left + 36 * dp, cy + small.textSize * 0.35f, small)
            } else Icons.draw(canvas, Icon.SEARCH, r.centerX(), cy, 22 * dp, Picnic.INK)
            // ^ opens all the candidates, v closes them again
            Kind.EXPAND -> Icons.draw(canvas, if (expanded) Icon.EXPAND else Icon.COLLAPSE, r.centerX(), cy, minOf(18 * dp, r.width() * 0.65f), Picnic.INK)
            // A pill: あ and ア side by side, the one in use on berry
            Kind.CHIP -> {
                val pad = minOf(8 * dp, r.width() * 0.12f)
                val l = r.left + pad
                val w = (r.width() - pad).coerceAtLeast(1f)
                val half = 13 * dp
                val hiragana = item.label == "あ"
                fill.color = Picnic.CREAM
                canvas.drawRoundRect(l, cy - half, l + w, cy + half, half, half, fill)
                fill.color = Picnic.BERRY
                canvas.save()
                canvas.clipRect(if (hiragana) l else l + w / 2, cy - half, if (hiragana) l + w / 2 else l + w, cy + half)
                canvas.drawRoundRect(l, cy - half, l + w, cy + half, half, half, fill)
                canvas.restore()
                kana.textSize = minOf(17 * dp, w * 0.38f)
                kana.color = if (hiragana) Picnic.WHITE else Picnic.FADED
                canvas.drawText("あ", l + w * 0.25f, cy + kana.textSize * 0.35f, kana)
                kana.color = if (!hiragana) Picnic.WHITE else Picnic.FADED
                canvas.drawText("ア", l + w * 0.75f, cy + kana.textSize * 0.35f, kana)
            }
        }
    }

    /** The copied text on one line, cut to [maxWidth] (at most a third of the bar) */
    private fun clipLabel(text: String, maxWidth: Float = width / 3f): String =
        truncateClipLabel(text, maxWidth, { small.measureText(it) }, { s, max -> small.breakText(s, true, max, null) })

    /** Precomputes a candidate's non-ellipsized text size and width inside [room], guarding against hinting overrun. */
    private fun precomputeCandidate(label: String, baseW: Float, naturalW: Float, room: Float, scale: Float, hint: CandidateHint?): DrawnCandidate {
        var size = maxOf(1f, text.textSize * scale)
        var fittedW = baseW
        if (size < text.textSize || baseW > room) {
            if (baseW > 0f && size >= text.textSize) size = fitCellTextSize(baseW, room, text.textSize)
            slotText.textSize = size
            fittedW = slotText.measureText(label)
            if (fittedW > room && fittedW > 0f) {
                size = maxOf(1f, size * (room / fittedW))
                slotText.textSize = size
                fittedW = slotText.measureText(label)
            }
        }
        return DrawnCandidate(label, size, fittedW, naturalW, hint)
    }

    /** [fitted] at the title's size, or smaller so [s] fits [room]; its text size */
    private fun fit(s: String, room: Float): Float {
        fitted.textSize = title.textSize
        val w = fitted.measureText(s)
        if (w > room) fitted.textSize *= maxOf(room, 0f) / w
        return fitted.textSize
    }
}

/** The bar's scale over its sizes in dp: 40 dp tall, drawn 48 dp (#697) */
private const val BAR_SCALE = 1.2f

/** The header's title, shrunk to fit, is drawn while at least this big */
private const val MIN_TITLE_DP = 11f

/** The action bar button's pig reaches this far from its centre: to the edge of its 16 dp circle */
private const val PIG_RADIUS_DP = 16f

/** An English slot's room on each side of its word: the chip's 5 dp inset and its padding around the word */
private const val SLOT_PAD_DP = 13f

/** Horizontal padding on each side of a non-slot candidate's text inside its cell, in bar dp */
private const val CELL_PAD_DP = 8f

/** Tighter horizontal padding on each side when compacting a page to fit more candidates, in bar dp */
private const val COMPACT_CELL_PAD_DP = 6f

/** Tighter horizontal padding on each side of an English slot (matches [COMPACT_CELL_PAD_DP] so Tier 1/2 have no gap, #828) */
private const val COMPACT_SLOT_PAD_DP = COMPACT_CELL_PAD_DP

/** Minimum cell width (in screen dp) when compressing excess min-width slack to fit more candidates */
private const val COMPACT_CELL_MIN_DP = 46f

/** Discrete readability scale steps tried before wrapping a candidate to the next page or grid column (#821) */
internal val PAGE_SCALE_STEPS = floatArrayOf(1f, 0.88f, 0.78f)

/** Readability floor when gently shrinking a page, English slot bar, or grid cell before wrapping (#821, #828) */
internal const val MIN_PAGE_SCALE = 0.78f

/** Maximum number of English candidates shown in [CandidateBar.Style.SLOTS] across Tier 1, Tier 2, and expanded grid (#828) */
internal const val MAX_ENGLISH_SLOTS = 3

/** The scrolling candidates' viewport width: full room after controls, minus the expand button when shown. */
internal fun candidateViewport(available: Float, showExpand: Boolean, button: Float) =
    available - (if (showExpand) button else 0f)

/** How many candidates, their right edges [rights] from the viewport's start, fit [viewport] whole (#491). */
internal fun wholeCandidates(rights: List<Float>, viewport: Float) = rights.count { it <= viewport }

/** A candidate placed on a whole-candidate page, in scrolling content coordinates starting at 0 (#821). */
internal data class CandidateCell(
    val index: Int,
    val left: Float,
    val right: Float,
    val page: Int,
    val scale: Float = 1f,
    val compact: Boolean = false,
)

/** Whole-candidate paged layout for [CandidateBar]'s [CandidateBar.Style.CELLS] and [CandidateBar.Style.WIDE_FIRST] modes. */
internal data class CandidateLayout(
    val cells: List<CandidateCell>,
    val pageCount: Int,
    val firstPageCount: Int,
    val pageWidth: Float,
    val extent: Float,
    val showExpand: Boolean,
)

private class PageFit(
    val scale: Float,
    val widths: FloatArray,
    val compact: Boolean,
)

/**
 * Effective widths for the candidate bar's fixed controls (kana chip, menu button, expand chevron) on narrow
 * floating keyboards (down to 144 dp) so the candidate strip always retains at least [minStrip] width (#821).
 */
internal data class BarControlWidths(
    val chipWidth: Float,
    val menuWidth: Float,
    val expandWidth: Float,
)

internal fun fitBarControls(
    barWidth: Float,
    chipPref: Float,
    menuPref: Float,
    expandPref: Float,
    minStrip: Float,
): BarControlWidths {
    val totalPref = chipPref + menuPref + expandPref
    val maxControls = (barWidth - minStrip).coerceAtLeast(0f)
    if (totalPref <= maxControls || totalPref <= 0f) {
        return BarControlWidths(chipPref, menuPref, expandPref)
    }
    val scale = maxControls / totalPref
    return BarControlWidths(chipPref * scale, menuPref * scale, expandPref * scale)
}

/**
 * Effective width for the quick clipboard chip (0f to hide it when there isn't enough room) so fixed controls
 * ([controls]) and the clipboard chip never overlap and candidates retain at least [minStrip] width (#828).
 */
internal fun fitClipChipWidth(
    barWidth: Float,
    controls: BarControlWidths,
    clipPref: Float,
    minClipWidth: Float,
    minStrip: Float,
): Float {
    if (clipPref <= 0f) return 0f
    val maxClip = (barWidth - controls.chipWidth - controls.menuWidth - controls.expandWidth - minStrip).coerceAtLeast(0f)
    val minNeeded = minOf(clipPref, minClipWidth.coerceAtLeast(0f))
    if (maxClip < minNeeded - 1e-3f) return 0f
    return minOf(clipPref, maxClip)
}

/**
 * Truncates clipboard preview [text] to a single line within [maxWidth] using [measure] and [breakCount],
 * guarding against surrogate-pair splitting and narrow budgets where even "…" does not fit (#828).
 */
internal fun truncateClipLabel(
    text: String,
    maxWidth: Float,
    measure: (String) -> Float,
    breakCount: (String, Float) -> Int,
): String {
    val line = text.trim().replace(Regex("\\s+"), " ")
    val limit = maxWidth.coerceAtLeast(0f)
    if (measure(line) <= limit) return line
    val ell = measure("…")
    if (ell > limit) return ""
    var n = breakCount(line, (limit - ell).coerceAtLeast(0f)).coerceIn(0, line.length)
    if (n > 0 && n < line.length && Character.isHighSurrogate(line[n - 1])) n--
    return if (n <= 0) "…" else line.take(n) + "…"
}

/**
 * Packs candidates with full-size text widths [textWidths] and minimum widths [minWidths] into whole-candidate
 * horizontal pages so no candidate ever straddles the right edge or a page boundary (#821).
 *
 * Shrink-before-wrapping: before pushing a candidate onto the next page, tries to fit it on the current page by
 * 1. compressing excess minimum-width and padding slack down to [compactMin] / [compactPad] at `scale = 1.0`, then
 * 2. stepping the page's uniform text size cleanly through [PAGE_SCALE_STEPS] (`1.0f`, `0.88f`, `0.78f`).
 *
 * Only a lone ultra-long candidate wider than the viewport shrinks continuously below [minScale]. Every non-final
 * page fills `[page * pageWidth, (page + 1) * pageWidth]` flush; the final (or single uncompressed) page keeps
 * natural widths.
 */
internal fun layoutCandidatePages(
    textWidths: List<Float>,
    minWidths: List<Float>,
    available: Float,
    button: Float,
    expanded: Boolean,
    compactMin: Float,
    cellPad: Float,
    compactPad: Float,
    minScale: Float = MIN_PAGE_SCALE,
): CandidateLayout {
    require(textWidths.size == minWidths.size)
    if (textWidths.isEmpty()) {
        val showExpand = expanded
        val viewport = candidateViewport(available, showExpand, button).coerceAtLeast(0f)
        return CandidateLayout(emptyList(), 0, 0, viewport, 0f, showExpand)
    }

    val natural = FloatArray(textWidths.size) { i ->
        maxOf(minWidths[i].coerceAtLeast(0f), textWidths[i].coerceAtLeast(0f) + cellPad)
    }

    fun fitSlice(startIdx: Int, endExclusive: Int, vp: Float): PageFit? {
        val count = endExclusive - startIdx
        var natSum = 0f
        for (i in startIdx until endExclusive) natSum += natural[i]
        if (natSum <= vp) {
            return PageFit(1f, FloatArray(count) { natural[startIdx + it] }, compact = false)
        }
        val comp = FloatArray(count) { j ->
            maxOf(compactMin, textWidths[startIdx + j].coerceAtLeast(0f) + compactPad)
        }
        var compSum = 0f
        for (w in comp) compSum += w
        if (compSum <= vp) {
            val excess = natSum - compSum
            val t = if (excess > 0f) ((vp - compSum) / excess).coerceIn(0f, 1f) else 0f
            val widths = FloatArray(count) { j -> comp[j] + t * (natural[startIdx + j] - comp[j]) }
            return PageFit(1f, widths, compact = true)
        }
        for (step in PAGE_SCALE_STEPS) {
            if (step >= 1f || step < minScale - 1e-4f) continue
            var sum = 0f
            for (i in startIdx until endExclusive) {
                sum += maxOf(compactMin, textWidths[i].coerceAtLeast(0f) * step + compactPad)
            }
            if (sum <= vp) {
                val widths = FloatArray(count) { j ->
                    maxOf(compactMin, textWidths[startIdx + j].coerceAtLeast(0f) * step + compactPad)
                }
                return PageFit(step, widths, compact = true)
            }
        }
        return null
    }

    val showExpand = when {
        expanded -> true
        textWidths.size <= 1 -> false
        available <= 0f -> true
        else -> fitSlice(0, textWidths.size, available) == null
    }
    val viewport = candidateViewport(available, showExpand, button).coerceAtLeast(0f)
    if (viewport <= 0f) return CandidateLayout(emptyList(), 0, 0, 0f, 0f, showExpand)

    // Greedily pack maximal whole-candidate slices that fit within viewport at scale >= minScale.
    val pageRanges = ArrayList<IntRange>()
    var start = 0
    while (start < textWidths.size) {
        var end = start + 1
        while (end < textWidths.size && fitSlice(start, end + 1, viewport) != null) {
            end++
        }
        pageRanges += start until end
        start = end
    }

    val cells = ArrayList<CandidateCell>(textWidths.size)
    var singlePageExtent = 0f
    pageRanges.forEachIndexed { pageIndex, range ->
        val pageStart = pageIndex * viewport
        val pageEnd = (pageIndex + 1) * viewport
        val isLast = pageIndex == pageRanges.lastIndex
        val count = range.last - range.first + 1
        val fit = fitSlice(range.first, range.last + 1, viewport)
        val scale: Float
        val compact: Boolean
        val widths: FloatArray
        if (fit == null) {
            // Single ultra-long candidate wider than viewport even at minScale: cap to viewport and shrink to fit.
            val tw = textWidths[range.first].coerceAtLeast(0f)
            val room = maxOf(1f, viewport - compactPad)
            scale = if (tw > 0f) minOf(1f, room / tw) else 1f
            compact = true
            widths = floatArrayOf(viewport)
        } else {
            scale = fit.scale
            compact = fit.compact
            widths = fit.widths
        }
        var used = 0f
        for (w in widths) used += w
        val stretch = !isLast || compact
        val extra = if (stretch) (viewport - used).coerceAtLeast(0f) / count else 0f
        var x = pageStart
        for (j in 0 until count) {
            val index = range.first + j
            val right = if (stretch && j == count - 1) pageEnd else minOf(pageEnd, x + widths[j] + extra)
            cells += CandidateCell(index, x, right, pageIndex, scale, compact)
            x = right
        }
        if (pageRanges.size == 1) singlePageExtent = x
    }

    val extent = if (pageRanges.size > 1) pageRanges.size * viewport else singlePageExtent
    return CandidateLayout(
        cells = cells,
        pageCount = pageRanges.size,
        firstPageCount = pageRanges.first().last - pageRanges.first().first + 1,
        pageWidth = viewport,
        extent = extent,
        showExpand = showExpand,
    )
}

/**
 * Lazy, incremental equivalent of [layoutCandidatePages]: measures candidate text widths on demand and packs
 * whole-candidate pages only up to the requested page window so collapsed typing only measures visible pages + 1
 * ahead instead of all 128 candidates. Produces bit-identical [CandidateCell] bounds, scales, and compact flags.
 */
internal class IncrementalCandidatePager(
    private var count: Int,
    private var hasMore: Boolean,
    private val measureText: (Int) -> Float,
    private val minWidthAt: (Int) -> Float,
    available: Float,
    button: Float,
    expanded: Boolean,
    private val compactMin: Float,
    private val cellPad: Float,
    private val compactPad: Float,
    private val minScale: Float = MIN_PAGE_SCALE,
) {
    private var measured = FloatArray(count) { Float.NaN }
    private var natural = FloatArray(count) { Float.NaN }
    private var nextStart = 0
    private var singlePageExtent = 0f

    val showExpand: Boolean
    val pageWidth: Float
    var packedPages: Int = 0
        private set
    val packedCount: Int get() = nextStart
    val done: Boolean get() = nextStart >= count

    val extent: Float
        get() = when {
            packedPages == 0 -> 0f
            // Never advertise an unpopulated trailing page while waiting for native expansion:
            // only reserve the next page slot when unpacked candidates are already loaded locally.
            nextStart < count -> (packedPages + 1) * pageWidth
            packedPages == 1 && !hasMore -> singlePageExtent
            else -> packedPages * pageWidth
        }

    init {
        showExpand = when {
            expanded -> true
            hasMore -> true
            count <= 1 -> false
            available <= 0f -> true
            else -> !allFitSinglePage(available)
        }
        pageWidth = candidateViewport(available, showExpand, button).coerceAtLeast(0f)
    }

    fun measuredWidth(index: Int): Float {
        val cached = measured[index]
        if (!cached.isNaN()) return cached
        val w = measureText(index).coerceAtLeast(0f)
        measured[index] = w
        natural[index] = maxOf(minWidthAt(index).coerceAtLeast(0f), w + cellPad)
        return w
    }

    private fun naturalWidth(index: Int): Float {
        measuredWidth(index)
        return natural[index]
    }

    private fun allFitSinglePage(vp: Float): Boolean {
        // Early-exit as soon as the lowest possible scale exceeds vp so large lists only measure ~6-8 candidates.
        var minPossible = 0f
        for (i in 0 until count) {
            val w = measuredWidth(i)
            minPossible += maxOf(compactMin, w * minScale + compactPad)
            if (minPossible > vp) return false
        }
        return fitSlice(0, count, vp) != null
    }

    private fun fitSlice(startIdx: Int, endExclusive: Int, vp: Float): PageFit? {
        val sliceCount = endExclusive - startIdx
        var natSum = 0f
        for (i in startIdx until endExclusive) natSum += naturalWidth(i)
        if (natSum <= vp) {
            return PageFit(1f, FloatArray(sliceCount) { natural[startIdx + it] }, compact = false)
        }
        val comp = FloatArray(sliceCount) { j ->
            maxOf(compactMin, measuredWidth(startIdx + j) + compactPad)
        }
        var compSum = 0f
        for (w in comp) compSum += w
        if (compSum <= vp) {
            val excess = natSum - compSum
            val t = if (excess > 0f) ((vp - compSum) / excess).coerceIn(0f, 1f) else 0f
            val widths = FloatArray(sliceCount) { j -> comp[j] + t * (natural[startIdx + j] - comp[j]) }
            return PageFit(1f, widths, compact = true)
        }
        for (step in PAGE_SCALE_STEPS) {
            if (step >= 1f || step < minScale - 1e-4f) continue
            var sum = 0f
            for (i in startIdx until endExclusive) {
                sum += maxOf(compactMin, measuredWidth(i) * step + compactPad)
            }
            if (sum <= vp) {
                val widths = FloatArray(sliceCount) { j ->
                    maxOf(compactMin, measuredWidth(startIdx + j) * step + compactPad)
                }
                return PageFit(step, widths, compact = true)
            }
        }
        return null
    }

    fun extend(newCount: Int, newHasMore: Boolean) {
        if (newCount > measured.size) {
            val oldSize = measured.size
            measured = measured.copyOf(newCount)
            natural = natural.copyOf(newCount)
            for (i in oldSize until newCount) {
                measured[i] = Float.NaN
                natural[i] = Float.NaN
            }
        }
        count = newCount
        hasMore = newHasMore
    }

    fun packUpTo(targetPages: Int): List<CandidateCell> {
        if (pageWidth <= 0f || nextStart >= count || packedPages >= targetPages) return emptyList()
        val out = ArrayList<CandidateCell>()
        while (packedPages < targetPages && nextStart < count) {
            val start = nextStart
            var end = start + 1
            while (end < count && fitSlice(start, end + 1, pageWidth) != null) {
                end++
            }
            val pageIndex = packedPages
            val pageStart = pageIndex * pageWidth
            val pageEnd = (pageIndex + 1) * pageWidth
            val isLast = end == count && !hasMore
            val sliceCount = end - start
            val fit = fitSlice(start, end, pageWidth)
            val scale: Float
            val compact: Boolean
            val widths: FloatArray
            if (fit == null) {
                val tw = measuredWidth(start)
                val room = maxOf(1f, pageWidth - compactPad)
                scale = if (tw > 0f) minOf(1f, room / tw) else 1f
                compact = true
                widths = floatArrayOf(pageWidth)
            } else {
                scale = fit.scale
                compact = fit.compact
                widths = fit.widths
            }
            var used = 0f
            for (w in widths) used += w
            val stretch = !isLast || compact
            val extra = if (stretch) (pageWidth - used).coerceAtLeast(0f) / sliceCount else 0f
            var x = pageStart
            for (j in 0 until sliceCount) {
                val index = start + j
                val right = if (stretch && j == sliceCount - 1) pageEnd else minOf(pageEnd, x + widths[j] + extra)
                out += CandidateCell(index, x, right, pageIndex, scale, compact)
                x = right
            }
            if (pageIndex == 0 && isLast) singlePageExtent = x
            nextStart = end
            packedPages++
        }
        return out
    }
}

/**
 * Tracks per-generation lazy candidate expansion requests so an LM refresh that keeps the same initial
 * 32-candidate prefix (or a failed/null expansion response) cleanly re-triggers loading instead of stalling.
 */
internal class LazyExpansionTracker(private val triggerMargin: Int = 8) {
    var listGen: Int = -1
        private set
    private var requestedGen: Int = -1

    /** Updates the active native-state generation; returns true if it changed. */
    fun onList(gen: Int): Boolean {
        if (gen == listGen) return false
        listGen = gen
        return true
    }

    /** Clears an in-flight request marker for [gen] after a null/superseded response so scrolling can retry. */
    fun resetRequest(gen: Int) {
        if (requestedGen == gen) requestedGen = -1
    }

    /** Returns true at most once per [listGen] when [packedCount] reaches within [triggerMargin] of [loadedCount]. */
    fun shouldRequest(expanded: Boolean, hasMore: Boolean, packedCount: Int, loadedCount: Int): Boolean {
        if (expanded || !hasMore || requestedGen == listGen) return false
        if (packedCount < loadedCount - triggerMargin) return false
        requestedGen = listGen
        return true
    }
}

/**
 * Text size for a candidate whose natural width at [baseSize] is [measuredWidth] inside [room] pixels:
 * keeps [baseSize] when it already fits, otherwise scales down proportionally so text is never clipped (#821).
 */
internal fun fitCellTextSize(measuredWidth: Float, room: Float, baseSize: Float): Float {
    if (measuredWidth <= 0f || measuredWidth <= room) return baseSize
    return maxOf(1f, baseSize * maxOf(1f, room) / measuredWidth)
}

/**
 * Quantized text size for a grid cell: picks the largest discrete step in [PAGE_SCALE_STEPS] (`1.0`, `0.88`, `0.78`)
 * that fits inside [room], falling back to continuous [fitCellTextSize] only when even `0.78x` overflows (#821).
 */
internal fun fitQuantizedTextSize(measuredWidth: Float, room: Float, baseSize: Float): Float {
    if (measuredWidth <= 0f) return baseSize
    for (step in PAGE_SCALE_STEPS) {
        if (measuredWidth * step <= room + 1e-3f) return baseSize * step
    }
    return fitCellTextSize(measuredWidth, room, baseSize)
}

/**
 * Half-width of candidate 0's pink chip in `CELLS` / `WIDE_FIRST` modes: hugs the candidate's natural/text width
 * instead of stretching across a full-viewport cell when page slack is large, while keeping clean pink padding
 * inside compact cells (#821).
 */
internal fun candidateChipHalfWidth(cellWidth: Float, naturalWidth: Float, textWidth: Float, dp: Float): Float {
    val inset = minOf(5 * dp, maxOf(2 * dp, cellWidth / 2f - (textWidth / 2f + 3 * dp)))
    val maxHalf = maxOf(0f, cellWidth / 2f - inset)
    val hugHalf = maxOf(naturalWidth / 2f - 5 * dp, textWidth / 2f + 8 * dp)
    return minOf(maxHalf, hugHalf)
}

/**
 * Places the three English candidate slots across `[0, available]` (#821).
 *
 * Keeps equal thirds when every word fits at full size; when any word needs more than `available / 3`,
 * borrows unused room from shorter sibling slots (leaving each at least its natural [fullNeeds] width) before
 * shrinking. If a slot would still fall below its minimum readable width [minNeeds] while all three fit
 * together at or above [minNeeds], allocates from [minNeeds] plus proportional slack so no word is ellipsized.
 */
internal fun layoutEnglishSlots(
    fullNeeds: List<Float>,
    minNeeds: List<Float>,
    available: Float,
): List<Pair<Float, Float>> {
    require(fullNeeds.size == 3 && minNeeds.size == 3)
    if (available <= 0f) return List(3) { 0f to 0f }
    val equal = available / 3f
    val widths = MutableList(3) { equal }

    if (fullNeeds.any { it > equal }) {
        val deficits = FloatArray(3) { (fullNeeds[it] - equal).coerceAtLeast(0f) }
        val spares = FloatArray(3) { (equal - fullNeeds[it]).coerceAtLeast(0f) }
        val totalDeficit = deficits.sum()
        val totalSpare = spares.sum()
        if (totalSpare > 0f && totalDeficit > 0f) {
            if (totalSpare >= totalDeficit) {
                val ratio = totalDeficit / totalSpare
                for (s in 0..2) widths[s] = equal + deficits[s] - spares[s] * ratio
            } else {
                val ratio = totalSpare / totalDeficit
                for (s in 0..2) widths[s] = equal - spares[s] + deficits[s] * ratio
            }
        }
        val totalMin = minNeeds.sum()
        if (widths.indices.any { widths[it] < minNeeds[it] - 1e-3f } && totalMin <= available) {
            val slack = (available - totalMin).coerceAtLeast(0f)
            val wants = FloatArray(3) { (fullNeeds[it] - minNeeds[it]).coerceAtLeast(0f) }
            val totalWant = wants.sum()
            for (s in 0..2) {
                widths[s] = minNeeds[s] + if (totalWant > 0f) slack * (wants[s] / totalWant) else slack / 3f
            }
        }
    }

    var x = 0f
    return List(3) { s ->
        val right = if (s == 2) available else minOf(available, x + widths[s])
        val pair = x to right
        x = right
        pair
    }
}

/**
 * Two-tier layout for English candidates (`Style.SLOTS`) that eliminates mid-word ellipsis (`…`) completely (#828):
 * - Tier 1 (`paged = false`): classic balanced 3-slot bar (`[1, 0, 2]`, or `[2, 0, 1]` when [corrected]) whenever every
 *   present candidate fits whole at or above [MIN_PAGE_SCALE].
 * - Tier 2 (`paged = true`): whole-candidate horizontal paging in priority order `[0, 1, 2, ...]`, with continuous
 *   full-bar shrink for any lone ultra-long word wider than the bar.
 */
internal data class EnglishCandidateLayout(
    val paged: Boolean,
    val cells: List<CandidateCell>,
    val pageCount: Int,
    val pageWidth: Float,
    val extent: Float,
    val showExpand: Boolean,
)

/**
 * Places English candidates (strictly capped to the top [MAX_ENGLISH_SLOTS] = 3) with zero mid-word truncation (#828):
 * 1. When not [expanded], tries fitting the top candidates in classic slot order using [layoutEnglishSlots]:
 *    first at `1.0x` with [slotPad], then at `1.0x` with [compactSlotPad], then discrete steps in [PAGE_SCALE_STEPS]
 *    (`0.88x`, `0.78x`) with [compactSlotPad], keeping every present slot at least [compactMin] wide.
 * 2. Whenever 3-across would overflow or drop below [minScale] (or while [expanded]), falls back seamlessly to
 *    [layoutCandidatePages] in priority order `[0, 1, 2]`.
 */
internal fun layoutEnglishCandidates(
    textWidths: List<Float>,
    corrected: Boolean,
    available: Float,
    button: Float,
    expanded: Boolean,
    slotPad: Float,
    compactSlotPad: Float,
    cellMin: Float,
    compactMin: Float,
    cellPad: Float,
    compactPad: Float,
    minScale: Float = MIN_PAGE_SCALE,
): EnglishCandidateLayout {
    val topWidths = if (textWidths.size > MAX_ENGLISH_SLOTS) textWidths.subList(0, MAX_ENGLISH_SLOTS) else textWidths
    if (topWidths.isEmpty()) {
        val showExpand = expanded
        val viewport = candidateViewport(available, showExpand, button).coerceAtLeast(0f)
        return EnglishCandidateLayout(
            paged = expanded,
            cells = emptyList(),
            pageCount = 0,
            pageWidth = viewport,
            extent = if (expanded) 0f else available.coerceAtLeast(0f),
            showExpand = showExpand,
        )
    }

    if (!expanded && available > 0f) {
        val order = if (corrected) intArrayOf(2, 0, 1) else intArrayOf(1, 0, 2)
        val slotWidths = FloatArray(3) { s -> topWidths.getOrNull(order[s])?.coerceAtLeast(0f) ?: -1f }

        fun trySlots(scale: Float, pad: Float, compact: Boolean): EnglishCandidateLayout? {
            val needs = List(3) { s ->
                val w = slotWidths[s]
                if (w < 0f) 0f else maxOf(compactMin, w * scale + pad)
            }
            if (needs.sum() > available + 1e-3f) return null
            val bounds = layoutEnglishSlots(needs, needs, available)
            val cells = ArrayList<CandidateCell>(3)
            for (s in 0..2) {
                val w = slotWidths[s]
                if (w < 0f) continue
                val (l, r) = bounds[s]
                if (r - l < needs[s] - 1e-2f) return null
                cells += CandidateCell(order[s], l, r, page = 0, scale = scale, compact = compact)
            }
            return EnglishCandidateLayout(
                paged = false,
                cells = cells,
                pageCount = 1,
                pageWidth = available,
                extent = available,
                showExpand = false,
            )
        }

        trySlots(1f, slotPad, compact = false)?.let { return it }
        trySlots(1f, compactSlotPad, compact = true)?.let { return it }
        for (step in PAGE_SCALE_STEPS) {
            if (step >= 1f || step < minScale - 1e-4f) continue
            trySlots(step, compactSlotPad, compact = true)?.let { return it }
        }
    }

    val paged = layoutCandidatePages(
        textWidths = topWidths,
        minWidths = List(topWidths.size) { cellMin },
        available = available,
        button = button,
        expanded = expanded,
        compactMin = compactMin,
        cellPad = cellPad,
        compactPad = compactPad,
        minScale = minScale,
    )
    return EnglishCandidateLayout(
        paged = true,
        cells = paged.cells,
        pageCount = paged.pageCount,
        pageWidth = paged.pageWidth,
        extent = paged.extent,
        showExpand = paged.showExpand,
    )
}
