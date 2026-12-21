package dev.sebb.sebtype

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF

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
    private var candidates = emptyList<String>()
    private var from = 0
    private var quoted = -1
    /** Precomputed text size per grid item (indexed by `tag - from`) so [drawItem] avoids measureText (#821) */
    private var textSizes = FloatArray(0)

    /** [from]: the first one not in the bar; [quoted]: index drawn in quotes (English literal word when corrected) */
    fun show(candidates: List<String>, from: Int, quoted: Int = -1) {
        if (this.candidates == candidates && this.from == from && this.quoted == quoted &&
            (items.isNotEmpty() || from >= candidates.size)) return
        val keepScroll = this.from == from && this.quoted == quoted &&
            this.candidates.isNotEmpty() && candidates.size > this.candidates.size &&
            isPrefixMatch(this.candidates, candidates)
        this.candidates = candidates
        this.from = from
        this.quoted = quoted
        rebuild(keepScroll)
    }

    private fun isPrefixMatch(prefix: List<String>, full: List<String>): Boolean {
        for (i in 0 until prefix.size) if (prefix[i] != full[i]) return false
        return true
    }

    /** Realigns [from] when the candidate bar resizes while expanded (#821). */
    fun setFrom(from: Int) {
        if (this.from == from) return
        this.from = from
        rebuild(keepScroll = false)
    }

    override fun onDraw(canvas: Canvas) {
        canvas.drawColor(Picnic.CREAM)
        super.onDraw(canvas)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = rebuild(keepScroll = false)

    private fun rebuild(keepScroll: Boolean = false) {
        if (width == 0) return
        val (columns, col) = candidateGridColumns(width, density)
        val rowH = 40 * density
        val count = (candidates.size - from).coerceAtLeast(0)
        val out = ArrayList<Item>(count)
        val sizes = FloatArray(count)
        var c = 0
        var y = 0f
        val pad = 16 * density
        // A long candidate spans as many columns as needed at full 1.0x size; only a phrase wider than the
        // entire row shrinks to fit without clipping.
        for (i in from until candidates.size) {
            val label = if (i == quoted) "\"${candidates[i]}\"" else candidates[i]
            val measured = text.measureText(label)
            val span = candidateGridSpan(measured, col, columns, pad)
            if (c + span > columns) { c = 0; y += rowH }
            val left = c * col
            val right = if (c + span == columns) width.toFloat() else (c + span) * col
            val room = maxOf(1f, right - left - pad)
            var size = fitQuantizedTextSize(measured, room, text.textSize)
            if (size < text.textSize) {
                fittedText.textSize = size
                val w = fittedText.measureText(label)
                if (w > room && w > 0f) size = maxOf(1f, size * (room / w))
            }
            sizes[i - from] = size
            out += Item(RectF(left, y, right, y + rowH), label, "android.widget.TextView", tag = i)
            c += span
        }
        textSizes = sizes
        setItems(out, if (out.isEmpty()) 0f else y + rowH, keepScroll = keepScroll)
    }

    override fun onTap(item: Item) {
        val index = item.tag as? Int ?: return
        candidates.getOrNull(index)?.let { onPick(index, it) }
    }

    override fun drawItem(canvas: Canvas, item: Item) {
        val r = item.rect
        if (r.right < width - density) canvas.drawRect(r.right - density, r.centerY() - 12.5f * density, r.right, r.centerY() + 12.5f * density, line)
        val index = item.tag as? Int
        val size = if (index != null) textSizes.getOrNull(index - from) ?: text.textSize else text.textSize
        val paint = if (size < text.textSize) fittedText.apply { textSize = size } else text
        canvas.drawText(item.label, r.centerX(), r.centerY() + paint.textSize * 0.35f, paint)
    }
}

internal data class GridColumnMetrics(val columns: Int, val colWidth: Float)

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
    return kotlin.math.ceil((measuredWidth.coerceAtLeast(0f) * minScale + pad) / colWidth).toInt().coerceIn(1, columns)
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
