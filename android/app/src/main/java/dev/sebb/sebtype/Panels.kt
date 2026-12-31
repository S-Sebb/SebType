package dev.sebb.sebtype

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import java.text.BreakIterator

/**
 * The candidates after those the bar shows (up to 128 in all), in place of the keys, scrolling down; a tap
 * picks one. As today's keyboard: a cream panel, columns 58 dp wide with lines between them.
 */
@SuppressLint("ViewConstructor")
class CandidateGrid(context: Context, private val onPick: (Int, String) -> Unit) : ItemsView(context, vertical = true) {
    private val density = resources.displayMetrics.density
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Picnic.fonts(context).first
        textSize = 18 * density
        color = Picnic.INK
        textAlign = Paint.Align.CENTER
    }
    /** Scratch paint for shrinking an overlong candidate to fit its row without clipping (#821) */
    private val fittedText = Paint(text)
    private val line = Paint().apply { color = Picnic.OUTLINE }
    private val hints = CandidateHints(text, density)
    private var details = CandidateDetails(emptyList(), BooleanArray(0))
    private var drawnHints = emptyArray<CandidateHint?>()
    private var candidates = emptyList<String>()
    private var from = 0
    private var quoted = -1
    /** Precomputed text size per grid item (indexed by `tag - from`) so [drawItem] avoids measureText (#821) */
    private var textSizes = FloatArray(0)
    /** Precomputed drawn label per grid item (ellipsized only when overflowing at the readability floor, #864) */
    private var drawnLabels = emptyArray<String>()
    /** Whether each grid item has a right neighbor on the same row and should draw a divider (#864) */
    private var showRightDividers = BooleanArray(0)
    private val fontMetrics = Paint.FontMetrics()

    /** [from]: the first one not in the bar; [quoted]: index drawn in quotes (English literal word when corrected) */
    fun show(candidates: List<String>, from: Int, quoted: Int = -1,
             comments: List<String> = emptyList(), learned: BooleanArray = BooleanArray(0)) {
        val next = CandidateDetails(comments, learned)
        val start = from.coerceAtLeast(0)
        val same = this.candidates == candidates
        if (same && details.matchesPrefix(next, candidates.size) && this.from == start && this.quoted == quoted &&
            (items.isNotEmpty() || start >= candidates.size)) return
        val keepScroll = this.from == start && this.quoted == quoted &&
            (same || (this.candidates.isNotEmpty() && candidates.size > this.candidates.size &&
                isPrefixMatch(this.candidates, candidates)))
        details = next
        this.candidates = candidates
        this.from = start
        this.quoted = quoted
        rebuild(keepScroll)
    }

    private fun isPrefixMatch(prefix: List<String>, full: List<String>): Boolean {
        for (i in 0 until prefix.size) if (prefix[i] != full[i]) return false
        return true
    }

    /** Realigns [from] when the candidate bar resizes while expanded (#821). */
    fun setFrom(from: Int) {
        val start = from.coerceAtLeast(0)
        if (this.from == start) return
        this.from = start
        rebuild(keepScroll = false)
    }

    override fun onDraw(canvas: Canvas) {
        canvas.drawColor(Picnic.CREAM)
        super.onDraw(canvas)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = rebuild(keepScroll = false)

    private fun rebuild(keepScroll: Boolean = false) {
        if (width == 0) return
        val rowH = 40 * density
        val pad = 16 * density
        val minSize = MIN_GRID_TEXT_SIZE_DP * density
        val start = from.coerceAtLeast(0)
        val count = (candidates.size - start).coerceAtLeast(0)
        val labels = ArrayList<String>(count)
        for (i in start until candidates.size) {
            labels += if (i == quoted) "\"${candidates[i]}\"" else candidates[i]
        }
        val laidOut = layoutCandidateGrid(
            labels = labels,
            width = width,
            density = density,
            rowHeight = rowH,
            pad = pad,
            baseTextSize = text.textSize,
            minTextSize = minSize,
            measureAt = { s, size ->
                if (size == text.textSize) text.measureText(s)
                else {
                    fittedText.textSize = size
                    fittedText.measureText(s)
                }
            },
        )
        val out = ArrayList<Item>(laidOut.size)
        val sizes = FloatArray(laidOut.size)
        val drawn = Array(laidOut.size) { "" }
        val dividers = BooleanArray(laidOut.size)
        var maxBottom = 0f
        for (idx in laidOut.indices) {
            val cell = laidOut[idx]
            sizes[idx] = cell.textSize
            drawn[idx] = cell.drawnLabel
            dividers[idx] = cell.showRightDivider
            maxBottom = maxOf(maxBottom, cell.bottom)
            // Keep full untruncated label on Item for TalkBack and accessibility; drawItem uses drawnLabels.
            out += Item(RectF(cell.left, cell.top, cell.right, cell.bottom), cell.label, "android.widget.TextView", tag = start + idx)
        }
        val reserveHintBand = details.hasAnyInRange(start, candidates.size)
        drawnHints = Array(laidOut.size) { i ->
            val cell = laidOut[i]
            hints.layout(details, start + i, cell.right - cell.left, reserveHintBand)
        }
        textSizes = sizes
        drawnLabels = drawn
        showRightDividers = dividers
        setItems(out, maxBottom, keepScroll = keepScroll)
    }

    override fun onTap(item: Item) {
        val index = item.tag as? Int ?: return
        candidates.getOrNull(index)?.let { onPick(index, it) }
    }

    override fun drawItem(canvas: Canvas, item: Item) {
        val r = item.rect
        val index = item.tag as? Int
        val local = if (index != null) index - from else -1
        if (showRightDividers.getOrNull(local) == true) {
            canvas.drawRect(r.right - density, r.centerY() - 12.5f * density, r.right, r.centerY() + 12.5f * density, line)
        }
        val size = textSizes.getOrNull(local) ?: text.textSize
        val label = drawnLabels.getOrNull(local) ?: item.label
        val paint = if (size < text.textSize) fittedText.apply { textSize = size } else text
        paint.getFontMetrics(fontMetrics)
        val baseline = r.centerY() - (fontMetrics.ascent + fontMetrics.descent) * 0.5f
        val hint = drawnHints.getOrNull(local)
        canvas.drawText(label, r.centerX(), baseline + (hint?.labelOffset ?: 0f), paint)
        if (hint != null) hints.draw(canvas, hint, r.centerX(), r.centerY())
    }
}

/** Minimum readable font size (dp) in [CandidateGrid] before falling back to graceful ellipsis (#864). */
internal const val MIN_GRID_TEXT_SIZE_DP = 10f

internal data class GridColumnMetrics(val columns: Int, val colWidth: Float)

internal data class CandidateGridCell(
    val label: String,
    val drawnLabel: String,
    val row: Int,
    val col: Int,
    val span: Int,
    val left: Float,
    val top: Float,
    val right: Float,
    val bottom: Float,
    val textSize: Float,
    val ellipsized: Boolean,
    val showRightDivider: Boolean,
)

/** Full-width column count and exact column width for [CandidateGrid], leaving no right-hand dead margin (#821). */
internal fun candidateGridColumns(width: Int, density: Float): GridColumnMetrics {
    val columns = maxOf(1, (width / (64 * density)).toInt())
    return GridColumnMetrics(columns, width.toFloat() / columns)
}

/**
 * Column span for a candidate of width [measuredWidth] inside a [CandidateGrid] with [columns] of width [colWidth]:
 * picks the smallest span `k in 1..columns` where the candidate fits inside `k * colWidth - pad` at scale >= [minScale]
 * (default `1.0f` so multi-character candidates span extra columns at full font size instead of shrinking).
 */
internal fun candidateGridSpan(
    measuredWidth: Float,
    colWidth: Float,
    columns: Int,
    pad: Float,
    minScale: Float = 1f,
): Int {
    if (columns <= 1 || colWidth <= 0f) return 1
    return kotlin.math.ceil(((measuredWidth.coerceAtLeast(0f) * minScale + pad) / colWidth) - 1e-4f).toInt().coerceIn(1, columns)
}

private fun isRegionalIndicator(cp: Int) = cp in 0x1F1E6..0x1F1FF
private fun isSkinToneModifier(cp: Int) = cp in 0x1F3FB..0x1F3FF
private fun isCombiningOrExtend(cp: Int): Boolean {
    if (cp == 0xFE0E || cp == 0xFE0F || cp == 0x20E3 || isSkinToneModifier(cp)) return true
    return when (Character.getType(cp)) {
        Character.NON_SPACING_MARK.toInt(),
        Character.ENCLOSING_MARK.toInt(),
        Character.COMBINING_SPACING_MARK.toInt() -> true
        else -> false
    }
}

/**
 * Extended grapheme cluster boundary indices in `[0, text.length]` using [BreakIterator.getCharacterInstance]
 * plus ZWJ / regional-indicator flag / variation-selector / skin-tone merging so JVM and Android never split
 * combining marks, flags, or ZWJ emoji sequences (#864).
 */
internal fun graphemeBoundaries(text: String): IntArray {
    if (text.isEmpty()) return intArrayOf(0)
    val bi = BreakIterator.getCharacterInstance()
    bi.setText(text)
    val raw = ArrayList<Int>(text.length + 1)
    var pos = bi.first()
    while (pos != BreakIterator.DONE) {
        raw.add(pos)
        pos = bi.next()
    }
    if (raw.isEmpty() || raw.last() != text.length) raw.add(text.length)

    val merged = ArrayList<Int>(raw.size)
    merged.add(0)
    for (k in 1 until raw.size) {
        val boundary = raw[k]
        if (boundary >= text.length) {
            merged.add(text.length)
            break
        }
        val prevCp = text.codePointBefore(boundary)
        val nextCp = text.codePointAt(boundary)
        var join = prevCp == 0x200D || nextCp == 0x200D || isCombiningOrExtend(nextCp)
        if (!join && isRegionalIndicator(prevCp) && isRegionalIndicator(nextCp)) {
            var riCount = 0
            var idx = boundary
            while (idx > 0 && isRegionalIndicator(text.codePointBefore(idx))) {
                riCount += 1
                idx -= Character.charCount(text.codePointBefore(idx))
            }
            if (riCount % 2 == 1) join = true
        }
        if (!join) merged.add(boundary)
    }
    if (merged.last() != text.length) merged.add(text.length)
    return merged.toIntArray()
}

/**
 * Ellipsizes [text] with a trailing `…` at extended grapheme cluster boundaries so [measure] fits within [room]
 * pixels. Returns `""` if even `"…"` exceeds [room], and trims dangling trailing space/hyphen before `…` (#864).
 */
internal fun ellipsizeTextToWidth(text: String, room: Float, measure: (String) -> Float): String {
    if (text.isEmpty() || room <= 0f) return ""
    if (measure(text) <= room + 1e-3f) return text
    val ellipsis = "…"
    if (measure(ellipsis) > room + 1e-3f) return ""
    val bounds = graphemeBoundaries(text)
    var lo = 0
    var hi = bounds.lastIndex
    while (lo < hi) {
        val mid = (lo + hi + 1) ushr 1
        val candidate = text.substring(0, bounds[mid]) + ellipsis
        if (measure(candidate) <= room + 1e-3f) lo = mid else hi = mid - 1
    }
    var end = bounds[lo]
    while (end > 0) {
        val ch = text[end - 1]
        if (ch == ' ' || ch == '\t' || ch == '-' || ch == '\u2010' || ch == '\u2013' || ch == '\u2014') {
            end -= 1
        } else {
            break
        }
    }
    return text.substring(0, end) + ellipsis
}

/**
 * Pure layout for [CandidateGrid]: places [labels] on a uniform base-column grid with multi-column spanning for
 * longer items, shrinking full-row overflow down to [minTextSize] and gracefully ellipsizing only if an extreme
 * candidate still exceeds [width] - [pad] at [minTextSize] (#821, #864).
 */
internal fun layoutCandidateGrid(
    labels: List<String>,
    width: Int,
    density: Float,
    rowHeight: Float,
    pad: Float,
    baseTextSize: Float,
    minTextSize: Float = MIN_GRID_TEXT_SIZE_DP * density,
    measureAt: (String, Float) -> Float,
): List<CandidateGridCell> {
    if (width <= 0 || labels.isEmpty()) return emptyList()
    val (columns, col) = candidateGridColumns(width, density)
    val floorSize = minTextSize.coerceIn(1f, baseTextSize)
    val out = ArrayList<CandidateGridCell>(labels.size)
    var c = 0
    var row = 0
    var y = 0f
    for (label in labels) {
        val measured = measureAt(label, baseTextSize)
        val span = candidateGridSpan(measured, col, columns, pad)
        if (c > 0 && c + span > columns) {
            c = 0
            row += 1
            y += rowHeight
        }
        val left = c * col
        val right = if (c + span == columns) width.toFloat() else (c + span) * col
        val room = maxOf(1f, right - left - pad)
        var size = fitQuantizedTextSize(measured, room, baseTextSize)
        if (size < baseTextSize) {
            val w = measureAt(label, size)
            if (w > room && w > 0f) size = maxOf(1f, size * (room / w))
        }
        var drawn = label
        var ellipsized = false
        if (size < floorSize) {
            size = floorSize
            val atFloor = measureAt(label, size)
            if (atFloor > room + 1e-3f) {
                drawn = ellipsizeTextToWidth(label, room) { s -> measureAt(s, size) }
                ellipsized = true
            }
        }
        out += CandidateGridCell(label, drawn, row, c, span, left, y, right, y + rowHeight, size, ellipsized, showRightDivider = false)
        c += span
    }
    // Draw a vertical divider only between two cells on the same row, never trailing after the last cell (#864).
    for (i in 0 until out.size - 1) {
        if (out[i].row == out[i + 1].row) {
            out[i] = out[i].copy(showRightDivider = true)
        }
    }
    return out
}

/** The bar and the keys sit on the picnic cloth. */
class ClothPanel(context: Context) : android.widget.LinearLayout(context) {
    private val cloth = Picnic.cloth(context)

    init {
        orientation = VERTICAL
        setWillNotDraw(false)
    }

    override fun onDraw(canvas: Canvas) = canvas.drawPaint(cloth)
}

/**
 * 中文's pinyin as it is typed, floating over the app just above the bar in a grey box (as today's keyboard
 * shows it): Rime's composition never goes into the field. Its space is kept while empty, so the keys don't
 * move.
 */
class PreeditStrip(context: Context) : android.view.View(context) {
    private val density = resources.displayMetrics.density
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textSize = 16 * density
        color = android.graphics.Color.BLACK
    }
    private val box = Paint().apply { color = Picnic.PREEDIT }
    var preedit = ""
        set(value) {
            if (field == value) return
            field = value
            contentDescription = value
            invalidate()
        }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) =
        setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), (24 * density).toInt())

    override fun onDraw(canvas: Canvas) {
        if (preedit.isEmpty()) return
        canvas.drawRect(0f, 0f, text.measureText(preedit) + 8 * density, height.toFloat(), box)
        canvas.drawText(preedit, 3 * density, height / 2f + text.textSize * 0.35f, text)
    }
}
