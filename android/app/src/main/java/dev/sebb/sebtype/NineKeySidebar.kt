package dev.sebb.sebtype

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Shader

/**
 * The vertical scrollable sidebar on the left of SebType's 9-key (T9 / 九宫格) layout (#739).
 *
 * In English 9-key it offers quick punctuation (`,`, `.`, `?`, `!`, `'`, `"`, `-`, `:`, `;`, `(`, `)`, `@`, `/`).
 * Designed as a reusable vertical list so Stage 2 (Chinese 9-key Pinyin) can drop matching Pinyin syllable
 * prefixes into the exact same slot with optional [selected] highlight for a locked syllable.
 */
@SuppressLint("ViewConstructor")
class NineKeySidebar(context: Context, private val onSelect: (Int, String, Boolean) -> Unit) : ItemsView(context, vertical = true) {
    private val density = resources.displayMetrics.density
    private val px = Picnic.pixel(context).toFloat()
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Picnic.fonts(context).first
        textAlign = Paint.Align.CENTER
        color = Picnic.INK
    }
    private val selectedFrame = PixelFrame(Picnic.BERRY, Picnic.BERRY_HIGH, Picnic.BERRY_LOW, shadow = false)
    private val divider = Paint().apply { color = Picnic.PINK_LOW }
    private val fadePaint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val chevronPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Picnic.MUTED
        alpha = 185
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
        strokeWidth = 1.6f * density
    }
    private val chevronPath = Path()
    private var fadeHeight = 0f

    private var entries = emptyList<String>()
    private var selectedIndex = -1
    private var syllableMode = false

    companion object {
        /** Quick punctuation shown in English 9-key mode (four visible at a time, scrollable for more). */
        val ENGLISH_PUNCTUATION = listOf(",", ".", "?", "!", "'", "\"", "-", ":", ";", "(", ")", "@", "/")
        /** Quick Chinese punctuation shown in Chinese 9-key mode when idle (#739). */
        val CHINESE_PUNCTUATION = listOf("，", "。", "？", "！", "、", "：", "；", "…", "“", "”", "（", "）", "—", "～")
        private const val VISIBLE_ROWS = 4
    }

    /** Updates the sidebar entries, whether they are syllable prefixes, and optional highlighted index (-1: none). */
    fun show(entries: List<String>, selected: Int = -1, syllableMode: Boolean = false) {
        if (entries == this.entries && selected == this.selectedIndex && syllableMode == this.syllableMode) return
        val keepScroll = entries == this.entries && syllableMode == this.syllableMode
        this.entries = entries
        this.selectedIndex = selected
        this.syllableMode = syllableMode
        rebuild(keepScroll)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = rebuild(keepScroll = false)

    private fun rebuild(keepScroll: Boolean) {
        if (width <= 0 || height <= 0 || entries.isEmpty()) {
            setItems(emptyList(), 0f)
            return
        }
        val inset = 2 * px
        val innerH = (height - 5 * px).coerceAtLeast(1f)
        val rowH = innerH / VISIBLE_ROWS
        val out = entries.mapIndexed { i, label ->
            val top = inset + i * rowH
            Item(
                RectF(inset, top, width - 3 * px, top + rowH),
                label,
                "android.widget.Button",
                checked = if (selectedIndex >= 0) i == selectedIndex else null,
                tag = i,
            )
        }
        setItems(out, inset + entries.size * rowH, keepScroll)
    }

    override fun origin() = 0f

    override fun viewport() = (height - 5 * px).coerceAtLeast(0f)

    override fun clipScrolling(canvas: Canvas) {
        canvas.clipRect(2 * px, 2 * px, width - 3 * px, height - 3 * px)
    }

    override fun onDraw(canvas: Canvas) {
        if (width <= 0 || height <= 0) return
        PixelFrame.PINK.draw(canvas, 0f, 0f, width.toFloat(), height.toFloat(), px)
        super.onDraw(canvas)
        // Subtle bottom scroll fade + muted chevron whenever more items exist below the visible 4 rows.
        if (maxScroll() - scroll > px) {
            val innerLeft = 2 * px
            val innerRight = width - 3 * px
            val innerBottom = height - 3 * px
            val fadeH = minOf(20 * density, (innerBottom - 2 * px) * 0.35f)
            if (fadeH > 1f) {
                if (fadeHeight != fadeH) {
                    fadeHeight = fadeH
                    fadePaint.shader = LinearGradient(
                        0f, innerBottom - fadeH, 0f, innerBottom,
                        intArrayOf(0x00FDE0E6, 0xCCFDE0E6.toInt(), 0xF5FDE0E6.toInt()),
                        floatArrayOf(0f, 0.65f, 1f),
                        Shader.TileMode.CLAMP,
                    )
                }
                canvas.drawRect(innerLeft, innerBottom - fadeH, innerRight, innerBottom, fadePaint)
                val cx = (innerLeft + innerRight) / 2f
                val cy = innerBottom - 4.5f * density
                val halfW = 4.2f * density
                val halfH = 2.0f * density
                chevronPath.reset()
                chevronPath.moveTo(cx - halfW, cy - halfH)
                chevronPath.lineTo(cx, cy + halfH)
                chevronPath.lineTo(cx + halfW, cy - halfH)
                canvas.drawPath(chevronPath, chevronPaint)
            }
        }
    }

    override fun onTap(item: Item) {
        val index = item.tag as? Int ?: return
        entries.getOrNull(index)?.let { onSelect(index, it, syllableMode) }
    }

    override fun drawItem(canvas: Canvas, item: Item) {
        val index = item.tag as? Int ?: return
        val r = item.rect
        val selected = index == selectedIndex
        if (selected) {
            selectedFrame.draw(canvas, r.left + px, r.top + px, r.right - px, r.bottom - px, px)
        }
        if (index > 0 && !selected && index - 1 != selectedIndex) {
            val inset = 6 * density
            canvas.drawRect(r.left + inset, r.top, r.right - inset, r.top + maxOf(1f, density), divider)
        }
        val label = item.label
        val baseSp = when {
            label.length == 1 && label[0] in ",.?!'\"-:;()@/" -> 22f
            label.length == 1 && label[0] in "，。？！、：；…“”（）—～" -> 20f
            else -> 16f
        }
        text.textSize = baseSp * density
        val room = (r.width() - 8 * density).coerceAtLeast(1f)
        val w = text.measureText(label)
        if (w > room) text.textSize *= room / w
        text.color = if (selected) Picnic.WHITE else Picnic.INK
        canvas.drawText(label, r.centerX(), r.centerY() + text.textSize * 0.35f, text)
    }
}

/**
 * Multi-tap literal character cycler for 9-key ABC fallback mode (#739): repeated taps on the same digit key
 * within [TIMEOUT_MS] replace the previous literal character with the next one in its cycle (`a -> b -> c -> 2`).
 */
class NineKeyMultiTap(private val timeoutMs: Long = TIMEOUT_MS) {
    companion object {
        const val TIMEOUT_MS = 750L

        fun cycleFor(digit: Char): String = when (digit) {
            '2' -> "abc2"
            '3' -> "def3"
            '4' -> "ghi4"
            '5' -> "jkl5"
            '6' -> "mno6"
            '7' -> "pqrs7"
            '8' -> "tuv8"
            '9' -> "wxyz9"
            else -> ""
        }
    }

    data class Step(val text: String, val replacePrevious: Boolean)

    private var lastDigit: Char = 0.toChar()
    private var lastIndex: Int = 0
    private var lastAtMs: Long = 0L
    private var lastUpper: Boolean = false
    private var lastIncludeDigit: Boolean = true
    private var lastTarget: Any? = null

    fun tap(digit: Char, upper: Boolean, nowMs: Long, includeDigit: Boolean = true, target: Any? = null): Step? {
        val same = digit == lastDigit && target === lastTarget && nowMs - lastAtMs <= timeoutMs
        val useDigit = if (same) lastIncludeDigit else includeDigit
        val full = cycleFor(digit)
        val chars = if (useDigit) full else full.filter { it.isLetter() }
        if (chars.isEmpty()) return null
        val index = if (same) (lastIndex + 1) % chars.length else 0
        val useUpper = if (same) lastUpper else upper
        lastDigit = digit
        lastIndex = index
        lastAtMs = nowMs
        lastUpper = useUpper
        lastIncludeDigit = useDigit
        lastTarget = target
        val ch = chars[index]
        val out = if (useUpper && ch.isLetter()) ch.uppercaseChar().toString() else ch.toString()
        return Step(out, replacePrevious = same)
    }

    fun reset() {
        lastDigit = 0.toChar()
        lastIndex = 0
        lastAtMs = 0L
        lastUpper = false
        lastIncludeDigit = true
        lastTarget = null
    }
}
