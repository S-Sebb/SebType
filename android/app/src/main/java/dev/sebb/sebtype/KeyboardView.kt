package dev.sebb.sebtype

import android.annotation.SuppressLint
import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Region
import android.graphics.RenderNode
import android.media.AudioManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.Message
import android.os.Process
import android.os.SystemClock
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.Vibrator
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.view.View
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityManager
import androidx.core.view.ViewCompat
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat
import androidx.customview.widget.ExploreByTouchHelper
import dev.sebb.sebtype.Icons.Icon
import dev.sebb.sebtype.Layout.Code
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * The keys: one View drawn on a Canvas. It lays out a [Layout] page (with the number row over it when
 * asked), draws it in the Picnic look and turns touches into keys: a tap types on release, a long press
 * opens the key's choices, Delete repeats while held, a second finger types the first key at once, a finger
 * slid onto another letter types that one. Every
 * key is a virtual view with a text label for TalkBack and the emulator checks (uiautomator).
 */
@SuppressLint("ViewConstructor")
class KeyboardView(context: Context, private val popups: PopupLayer, private val listener: Listener) : View(context) {
    interface Listener {
        /** A key: its text (Shift applied) for a text key, where it was tapped (-1, -1: not tapped), and whether it came from a long-press popup ([alternate]). */
        fun onKey(code: Code, text: String, x: Int, y: Int, alternate: Boolean = false)
        /** A long press on 🌐 with quick switch off, or its list's Other keyboards…: the system's keyboard picker */
        fun onPickKeyboard()
        /** The held 🌐's list: language [lang] picked, by its id, as the list showed it */
        fun onPickLanguage(lang: Int)
        /** The languages on now, id to name, and the current one's index: what the held 🌐's list shows when it opens */
        fun languagesOn(): Pair<List<Pair<Int, String>>, Int>
        /** The letter keys moved: five ints a key (its letter, x, y, width, height), for English's corrections */
        fun onLayout(width: Int, height: Int, keys: IntArray)
        /** The space bar swiped sideways: the cursor moves [by] characters (#53 B11) */
        fun onCursor(by: Int)
        /** Delete swiped left: [words] words before the cursor selected, deleted when [done] (#53 B11) */
        fun onDeleteWords(words: Int, done: Boolean)
    }

    enum class Shift { OFF, ON, LOCKED }

    private val density = resources.displayMetrics.density
    private val px = Picnic.pixel(context).toFloat()
    /** Rows are as far apart as Gboard's (#161) and today's keyboard, times the height the user set */
    private var rowHeight = ROW * density
    /** The keyboard's height, 1 as today's default */
    var heightScale = 1f
        set(value) {
            if (field == value) return
            field = value
            rowHeight = ROW * density * value
            invalidateKeyCache()
            requestLayout()
        }
    /** Split mode: the keys in two halves, at the sides, with a gap between them */
    var split = false
        set(value) {
            if (field == value) return
            field = value
            layoutCells()
            invalidate()
            invalidateA11y()
        }
    /** A buzz on each key press (the system's own touch feedback setting also applies) */
    var haptics = true
    /** A click on each key press */
    var sounds = false
    private val audio = context.getSystemService(AudioManager::class.java)
    private val sidePadding = SIDE_PADDING_DP * density
    /** Space between the bar and the first row */
    private val topPadding = TOP_PADDING_DP * density

    private var page: Layout? = null
    private var numberRow: Layout? = null
    /** The rows every page fills, see [pageRowHeight] */
    private var fillRows = 0f
    var shift = Shift.OFF
        private set
    /** The space bar's label: the language's name */
    var spaceLabel = ""
        set(value) {
            if (field == value) return
            field = value
            updateSpaceLabelSizes()
            invalidateKeyCache()
            invalidate()
        }
    /** $, or ¥ in 中文 and 日本語 */
    private var currency = "$"
    /**
     * The open 🌐 list's languages and marked row (#526), read when it opens: settings changed while the keyboard
     * showed are in it, and a refresh while it is open doesn't move its rows
     */
    private var listShown = emptyList<Pair<Int, String>>()
    private var listMarked = -1
    /** 🌐 held shows the languages on; off, it opens the system's keyboard picker as before */
    var quickSwitch = true
        set(value) {
            if (field == value) return
            field = value
            invalidateA11y() // the globe's long-press label
        }
    var enter = FieldKind.Enter.NEWLINE
        set(value) {
            if (field == value) return
            field = value
            invalidateKeyCache()
            invalidate()
            invalidateA11y()
        }
    /** Whether 9-key multi-tap literal (ABC) mode is active instead of predictive T9 (#739). */
    var t9MultiTap = false
        set(value) {
            if (field == value) return
            field = value
            invalidateKeyCache()
            invalidate()
            invalidateA11y()
        }
    /** Whether a non-text field forces ABC mode so the T9/ABC toggle is locked (#739). */
    var t9ModeLocked = false
        set(value) {
            if (field == value) return
            field = value
            invalidateKeyCache()
            invalidate()
            invalidateA11y()
        }
    /** Whether the current engine has an active composition (switches Chinese 9-key 1 分词 & 重输 labels, #739). */
    var composing = false
        set(value) {
            if (field == value) return
            field = value
            invalidateKeyCache()
            invalidate()
            invalidateA11y()
        }
    private val modeAccent = Paint().apply { color = Picnic.BERRY }
    /** Reports the pixel rectangle of a 9-key page's left sidebar slot (empty when not on a 9-key page). */
    var onSidebarBounds: ((Rect) -> Unit)? = null

    private class Cell(
        val key: Layout.Key,
        val box: Box,
        val faceLeft: Float,
        val faceTop: Float,
        val faceRight: Float,
        val faceBottom: Float,
        val iconSize: Float,
        val lines: Array<String>?,
        val shownLower: String,
        val shownUpper: String,
        val labelSizeLower: Float,
        val labelSizeUpper: Float,
        val subShownLower: String?,
        val subShownUpper: String?,
        val subDigitSize: Float,
        val subSizeLower: Float,
        val subSizeUpper: Float,
        val t9ModeSizeT9: Float,
        val t9ModeSizeAbc: Float,
        val t9SwapSizeT9: Float,
        val t9SwapSizeAbc: Float,
        var spaceTextSize: Float,
    ) {
        val rect = RectF(box.left, box.top, box.right, box.bottom)
        val clipLeft = faceLeft.roundToInt()
        val clipTop = faceTop.roundToInt()
        val clipRight = faceRight.roundToInt()
        val clipBottom = faceBottom.roundToInt()
    }
    private var cells = emptyList<Cell>()
    private var keys = emptyList<Layout.Key>()
    private var boxes = emptyList<Box>()
    /** The keys' text sizes' share of today's: [keyTextScale] of the keys as laid out */
    private var textScale = 1f
    /** The key frames' pixel: today's, smaller with the text on keys smaller than any docked keyboard's */
    private var keyPx = px
    /** The letters' text sizes in px by label, one for the whole keyboard: [letterSizes] */
    private var letters = emptyMap<String, Float>()

    /** Cached static unpressed keyboard layer: RenderNode (API 29+ hw-accel) or Bitmap fallback. */
    private var keyCacheNode: Any? = null
    private var keyNodeW = 0
    private var keyNodeH = 0
    private var keyNodeDirty = true
    private var keyCacheBitmap: Bitmap? = null
    private var keyCacheCanvas: Canvas? = null
    private var keyBitmapDirty = true
    /** Reusable deduplicated list of currently pressed cells for zero-allocation [onDraw]. */
    private val pressedCells = ArrayList<Cell>(4)

    private val fonts = Picnic.fonts(context)
    private val label = Paint(Paint.ANTI_ALIAS_FLAG).apply { textAlign = Paint.Align.CENTER; typeface = fonts.first }
    private val listText = Paint(Paint.ANTI_ALIAS_FLAG).apply { typeface = fonts.second }
    private val hint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textAlign = Paint.Align.RIGHT; typeface = fonts.first; color = Picnic.MUTED; textSize = HINT_DP * density
    }
    private val subDigit = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textAlign = Paint.Align.CENTER; typeface = fonts.first; color = Picnic.MUTED
    }

    private val a11y = Accessibility()
    private val a11yManager = context.getSystemService(AccessibilityManager::class.java)
    private var a11yInvalidatePending = false
    private val a11yInvalidate = Runnable {
        a11yInvalidatePending = false
        a11y.invalidateRoot()
    }

    private companion object {
        /** A key's vibration, as short as a tap */
        const val VIBRATE_MS = 12L
        /** A row's height in dp at the default height */
        const val ROW = 59.3f
        /** Space swipe: key widths per character the cursor moves */
        const val CURSOR_STEP = 0.4f
        /** Coalesce non-TalkBack accessibility subtree invalidations to avoid per-key Binder IPCs. */
        const val A11Y_THROTTLE_MS = 100L
        const val MSG_VIBRATE = 1
        const val MSG_SOUND = 2
    }

    init {
        ViewCompat.setAccessibilityDelegate(this, a11y)
        id = R.id.keyboard
    }

    private fun invalidateA11y() {
        val mgr = a11yManager
        if (mgr == null || !mgr.isEnabled) return
        if (a11yInvalidatePending) return
        a11yInvalidatePending = true
        postDelayed(a11yInvalidate, if (mgr.isTouchExplorationEnabled) 0L else A11Y_THROTTLE_MS)
    }

    private fun invalidateKeyCache() {
        keyNodeDirty = true
        keyBitmapDirty = true
    }

    private fun clearKeyCache() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            (keyCacheNode as? RenderNode)?.discardDisplayList()
            keyCacheNode = null
        }
        keyNodeW = 0
        keyNodeH = 0
        keyNodeDirty = true
        keyCacheBitmap?.recycle()
        keyCacheBitmap = null
        keyCacheCanvas = null
        keyBitmapDirty = true
    }

    fun trimKeyCache() {
        clearKeyCache()
        invalidate()
    }

    fun release() {
        clearKeyCache()
        removeCallbacks(a11yInvalidate)
        a11yInvalidatePending = false
        quitFeedbackThread()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        release()
    }

    override fun onConfigurationChanged(newConfig: Configuration?) {
        super.onConfigurationChanged(newConfig)
        invalidateKeyCache()
    }

    fun setPage(page: Layout, numberRow: Layout?, currency: String, fillRows: Float) {
        if (this.page === page && this.numberRow === numberRow && this.currency == currency && this.fillRows == fillRows) return
        val before = tallRows
        this.page = page
        this.numberRow = numberRow
        this.currency = currency
        this.fillRows = fillRows
        cancelTouches()
        invalidateKeyCache()
        if (tallRows != before) requestLayout() else layoutCells()
        invalidate()
        invalidateA11y()
    }

    /**
     * The user's Shift when the last key was typed: true turned on (or locked), false turned off (the field's
     * capital cancelled, #479), null left as the field set it
     */
    var typedWithUserShift: Boolean? = null
        private set
    private var userShift: Boolean? = null

    fun setShift(shift: Shift) {
        userShift = null
        if (this.shift == shift) return
        this.shift = shift
        invalidateKeyCache()
        invalidate()
        invalidateA11y()
    }

    private val shownRows get() = numberRow?.rows.orEmpty() + page?.rows.orEmpty()
    /** The keyboard's height in rows */
    private val tallRows get() = maxOf(rowsHeight(shownRows), fillRows)
    /** This page's rows' height in px, stretched to [fillRows] */
    private val pageRowHeight get() = pageRowHeight(shownRows, fillRows, rowHeight)

    /** The keys' height in px at [scale] (a [heightScale]), and the scale that gives them [height] px */
    fun heightAt(scale: Float) = topPadding + tallRows * ROW * density * scale
    fun scaleFor(height: Float) = (height - topPadding) / (tallRows * ROW * density)
    /** The height scale at which four rows are [dp] dp: today's floating keyboard sets its height as four rows' */
    fun scaleForFourRows(dp: Float) = dp / (4 * ROW)

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), ceil(keysHeight(shownRows, pageRowHeight, density)).toInt())
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) = layoutCells()

    private fun fitTextSize(paint: Paint, text: String, baseSize: Float, room: Float): Float {
        paint.textSize = baseSize
        val w = paint.measureText(text)
        return if (w > room && w > 0f) baseSize * room / w else baseSize
    }

    private fun updateSpaceLabelSizes() {
        val base = 14.3f * density * textScale
        for (i in 0 until cells.size) {
            val cell = cells[i]
            if (cell.key.code == Code.SPACE && cell.key.label.isBlank()) {
                val room = cell.faceRight - cell.faceLeft - 12 * density
                cell.spaceTextSize = fitTextSize(label, spaceLabel, base, room)
            }
        }
    }

    private fun layoutCells() {
        val unit = (width - 2 * sidePadding) / 10f
        val nineKey = page?.nineKey == true
        val effectiveSplit = split && !nineKey
        val half = SPLIT_HALF * (width - 2 * sidePadding) / 5f
        val rawCells = keyCells(shownRows, width.toFloat(), pageRowHeight, density, effectiveSplit)
        textScale = keyTextScale(heightScale, (if (effectiveSplit) half else unit) / density)
        keyPx = maxOf(1, (px * textScale).roundToInt()).toFloat()
        // Sized once for the keyboard, as today's app does from its most common key (KeyboardView.setKeyboard):
        // the widest letter, either case, fits the most common letter key's keycap.
        val letterCells = rawCells.filter { isLetter(it.first) }
        letters = if (letterCells.isEmpty()) emptyMap() else {
            val common = letterCells.groupingBy { (it.second.right - it.second.left).roundToInt() }.eachCount().maxBy { it.value }.key
            val size = LETTER_DP * density * textScale
            // The letters' ink, measured large for a width finer than the bounds' whole pixels
            label.textSize = 1000f
            val ink = Rect()
            letterSizes(letterCells.map { it.first.label }, size, keycapRoom(common.toFloat(), density, textScale, keyPx)) {
                label.getTextBounds(it, 0, it.length, ink)
                ink.width() / 1000f * size
            }
        }
        // Hints 10% larger only beside letters at their full size: next to letters fitted to narrow keys they crowd them
        hint.textSize = (if (letters.values.any { it < LETTER_DP * density * textScale }) 12.5f else HINT_DP) * density

        val out = ArrayList<Cell>(rawCells.size)
        val outKeys = ArrayList<Layout.Key>(rawCells.size)
        val outBoxes = ArrayList<Box>(rawCells.size)
        for ((key, box) in rawCells) {
            val f = keyFace(box, density, textScale)
            val l = f.left
            val t = f.top
            val rr = f.right
            val b = f.bottom
            val iconSize = min(ICON_DP * density, (b - t) * 0.5f).let {
                if (textScale < 1f) minOf(it, ICON_DP * density * textScale, rr - l - 5 * keyPx)
                else min(it, maxOf(rr - l - 5 * keyPx, min(24 * density, (b - t) * 0.5f)))
            }
            val lines = if (key.label.contains('\n')) key.label.split('\n').toTypedArray() else null
            val spaceTextSize = if (key.code == Code.SPACE && key.label.isBlank()) {
                fitTextSize(label, spaceLabel, 14.3f * density * textScale, rr - l - 12 * density)
            } else 0f

            val faceH = b - t - 2 * keyPx
            val t9Room = (rr - l - 6 * keyPx).coerceAtLeast(1f)
            var t9ModeSizeT9 = 0f
            var t9ModeSizeAbc = 0f
            var t9SwapSizeT9 = 0f
            var t9SwapSizeAbc = 0f
            if (key.code == Code.T9_MODE) {
                val activeBase = minOf(14.5f * density * textScale, faceH * 0.34f)
                val swapBase = minOf(9.5f * density * textScale, faceH * 0.21f)
                t9ModeSizeT9 = fitTextSize(label, "T9", activeBase, t9Room)
                t9ModeSizeAbc = fitTextSize(label, "ABC", activeBase, t9Room)
                t9SwapSizeT9 = fitTextSize(subDigit, "⇄ T9", swapBase, t9Room)
                t9SwapSizeAbc = fitTextSize(subDigit, "⇄ ABC", swapBase, t9Room)
            }

            var subShownLower: String? = null
            var subShownUpper: String? = null
            var subDigitSize = 0f
            var subSizeLower = 0f
            var subSizeUpper = 0f
            if (key.sub != null) {
                subDigitSize = minOf(12f * density * textScale, faceH * 0.28f)
                val subBase = minOf(20f * density * textScale, faceH * 0.42f)
                if (key.code == Code.T9_SEP) {
                    subShownLower = "@ ."
                    subShownUpper = key.sub
                } else if (key.code == Code.T9) {
                    subShownLower = key.sub
                    subShownUpper = key.sub.uppercase()
                } else {
                    subShownLower = key.sub
                    subShownUpper = key.sub
                }
                subSizeLower = fitTextSize(label, subShownLower, subBase, t9Room)
                subSizeUpper = if (subShownUpper == subShownLower) subSizeLower else fitTextSize(label, subShownUpper, subBase, t9Room)
            }

            val shownLower = when {
                key.currency -> currency
                key.code == Code.T9_CLEAR -> key.label
                else -> key.label
            }
            val shownUpper = when {
                key.currency -> currency
                key.code == Code.T9_CLEAR -> "重输"
                key.code == Code.TEXT -> key.label.uppercase()
                else -> key.label
            }
            val letterSz = letters[key.label]
            val cellH = box.bottom - box.top
            val labelSizeLower = letterSz ?: labelSize(cellH, l, rr, shownLower)
            val labelSizeUpper = letterSz ?: if (shownUpper == shownLower) labelSizeLower else labelSize(cellH, l, rr, shownUpper)

            out += Cell(
                key = key, box = box,
                faceLeft = l, faceTop = t, faceRight = rr, faceBottom = b,
                iconSize = iconSize, lines = lines,
                shownLower = shownLower, shownUpper = shownUpper,
                labelSizeLower = labelSizeLower, labelSizeUpper = labelSizeUpper,
                subShownLower = subShownLower, subShownUpper = subShownUpper,
                subDigitSize = subDigitSize, subSizeLower = subSizeLower, subSizeUpper = subSizeUpper,
                t9ModeSizeT9 = t9ModeSizeT9, t9ModeSizeAbc = t9ModeSizeAbc,
                t9SwapSizeT9 = t9SwapSizeT9, t9SwapSizeAbc = t9SwapSizeAbc,
                spaceTextSize = spaceTextSize,
            )
            outKeys += key
            outBoxes += box
        }
        cells = out
        keys = outKeys
        boxes = outBoxes
        invalidateKeyCache()

        if (nineKey && page!!.sidebarWidth > 0f && page!!.sidebarRows > 0 && width > 0) {
            val numberH = rowsHeight(numberRow?.rows.orEmpty()) * pageRowHeight
            val sTop = topPadding + numberH
            val sBottom = sTop + page!!.sidebarRows * pageRowHeight
            val firstFace = face(RectF(sidePadding, sTop, sidePadding + page!!.sidebarWidth * unit, sTop + pageRowHeight))
            val lastFace = face(RectF(sidePadding, sBottom - pageRowHeight, sidePadding + page!!.sidebarWidth * unit, sBottom))
            onSidebarBounds?.invoke(Rect(firstFace.left.roundToInt(), firstFace.top.roundToInt(),
                lastFace.right.roundToInt(), lastFace.bottom.roundToInt()))
        } else {
            onSidebarBounds?.invoke(Rect())
        }
        val letterLayout = out.filter { it.key.code == Code.TEXT && it.key.text.length == 1 && it.key.text[0] in 'a'..'z' }
        if (letterLayout.isNotEmpty()) listener.onLayout(width, height, letterLayout.flatMap {
            val r = it.rect
            listOf(it.key.text[0].code, r.left.roundToInt(), r.top.roundToInt(), r.width().roundToInt(), r.height().roundToInt())
        }.toIntArray())
    }

    // --- Drawing ---

    private fun text(key: Layout.Key) = when {
        key.currency -> currency
        key.code == Code.TEXT && shift != Shift.OFF -> key.text.uppercase()
        else -> key.text
    }

    private fun shown(key: Layout.Key) = when {
        key.currency -> currency
        key.code == Code.T9_MODE -> if (t9MultiTap) "ABC" else "T9"
        key.code == Code.T9_CLEAR -> if (composing) "重输" else key.label
        key.code == Code.TEXT && shift != Shift.OFF -> key.label.uppercase()
        else -> key.label
    }

    private fun subLabel(key: Layout.Key) = when {
        key.code == Code.T9_SEP -> if (composing) key.sub else "@ ."
        else -> key.sub?.let { sub ->
            if (key.code == Code.T9 && shift != Shift.OFF) sub.uppercase() else sub
        }
    }

    private fun icon(key: Layout.Key) = when (key.code) {
        Code.SHIFT -> when (shift) { Shift.OFF -> Icon.SHIFT; Shift.ON -> Icon.SHIFT_ON; Shift.LOCKED -> Icon.SHIFT_LOCKED }
        Code.DELETE -> Icon.DELETE
        Code.GLOBE, Code.KEYBOARDS -> Icon.GLOBE
        Code.ENTER -> when (enter) {
            FieldKind.Enter.NEWLINE, FieldKind.Enter.CUSTOM -> Icon.ENTER
            FieldKind.Enter.SEARCH -> Icon.SEARCH
            FieldKind.Enter.SEND -> Icon.SEND
            FieldKind.Enter.GO, FieldKind.Enter.NEXT -> Icon.NEXT
            FieldKind.Enter.PREVIOUS -> Icon.PREVIOUS
            FieldKind.Enter.DONE -> Icon.DONE
        }
        else -> null
    }

    private fun frame(key: Layout.Key) = when {
        key.code == Code.ENTER || (key.code == Code.SHIFT && shift == Shift.LOCKED) -> PixelFrame.BERRY
        key.function || key.pink -> PixelFrame.PINK
        else -> PixelFrame.CREAM
    }

    private fun isPressed(cell: Cell): Boolean {
        for (p in pointers.values) if (p.cell === cell) return true
        return false
    }

    private fun drawAllUnpressed(canvas: Canvas) {
        val list = cells
        for (i in 0 until list.size) drawCell(canvas, list[i], pressed = false)
    }

    private inline fun drawCachedAndPressed(canvas: Canvas, drawCache: () -> Unit) {
        if (pointers.isEmpty()) {
            drawCache()
            return
        }
        pressedCells.clear()
        for (p in pointers.values) {
            val c = p.cell
            var seen = false
            for (i in 0 until pressedCells.size) {
                if (pressedCells[i] === c) {
                    seen = true
                    break
                }
            }
            if (!seen) pressedCells.add(c)
        }
        canvas.save()
        for (i in 0 until pressedCells.size) {
            val c = pressedCells[i]
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                canvas.clipOutRect(c.clipLeft, c.clipTop, c.clipRight, c.clipBottom)
            } else {
                @Suppress("DEPRECATION")
                canvas.clipRect(c.clipLeft.toFloat(), c.clipTop.toFloat(), c.clipRight.toFloat(), c.clipBottom.toFloat(), Region.Op.DIFFERENCE)
            }
        }
        drawCache()
        canvas.restore()
        for (i in 0 until pressedCells.size) {
            drawCell(canvas, pressedCells[i], pressed = true)
        }
    }

    override fun onDraw(canvas: Canvas) {
        val w = width
        val h = height
        if (w <= 0 || h <= 0 || cells.isEmpty()) return

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && canvas.isHardwareAccelerated) {
            val node = (keyCacheNode as? RenderNode) ?: RenderNode("KeyboardKeys").also {
                it.setUseCompositingLayer(true, null)
                keyCacheNode = it
            }
            if (keyNodeDirty || keyNodeW != w || keyNodeH != h || !node.hasDisplayList()) {
                node.setPosition(0, 0, w, h)
                val rc = node.beginRecording(w, h)
                try {
                    drawAllUnpressed(rc)
                } finally {
                    node.endRecording()
                }
                keyNodeW = w
                keyNodeH = h
                keyNodeDirty = false
            }
            drawCachedAndPressed(canvas) { canvas.drawRenderNode(node) }
            return
        }

        var bmp = keyCacheBitmap
        if (bmp == null || bmp.isRecycled || bmp.width != w || bmp.height != h) {
            bmp?.recycle()
            bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
            keyCacheBitmap = bmp
            keyCacheCanvas = bmp?.let { Canvas(it) }
            keyBitmapDirty = true
        }
        val cacheCanvas = keyCacheCanvas
        if (bmp == null || cacheCanvas == null) {
            val list = cells
            for (i in 0 until list.size) {
                val cell = list[i]
                drawCell(canvas, cell, isPressed(cell))
            }
            return
        }
        if (keyBitmapDirty) {
            bmp.eraseColor(0)
            drawAllUnpressed(cacheCanvas)
            keyBitmapDirty = false
        }
        drawCachedAndPressed(canvas) { canvas.drawBitmap(bmp, 0f, 0f, null) }
    }

    private fun drawCell(canvas: Canvas, cell: Cell, pressed: Boolean) {
        val key = cell.key
        val l = cell.faceLeft
        val t = cell.faceTop
        val rr = cell.faceRight
        val b = cell.faceBottom
        val frame = frame(key)
        frame.draw(canvas, l, t, rr, b, keyPx, pressed)
        // The frame's shadow takes its last pixel right and below: the face's middle is up and left of it.
        val pressShift = if (pressed) keyPx / 2 else 0f
        val cx = (l + rr - keyPx) / 2 + pressShift
        val cy = (t + b - keyPx) / 2 + pressShift
        val ink = if (frame === PixelFrame.BERRY) Picnic.WHITE else Picnic.INK
        val icon = icon(key)
        when {
            // On keys smaller than any docked keyboard's, an icon stays within the face's frame too.
            // 10% larger than today's where it fits the face's frame, never smaller than today's on a docked keyboard
            icon != null -> Icons.draw(canvas, icon, cx, cy, cell.iconSize, ink)
            key.code == Code.SPACE && key.label.isBlank() -> {
                label.textSize = cell.spaceTextSize
                label.color = Picnic.FADED
                canvas.drawText(spaceLabel, cx, cy + label.textSize * 0.35f, label)
            }
            cell.lines != null -> {
                // The numbers page's key: its digits small, in two lines
                label.textSize = 12.1f * density * textScale
                label.color = ink
                val lines = cell.lines
                val halfSpan = (lines.size - 1) / 2f
                for (i in 0 until lines.size) {
                    canvas.drawText(lines[i], cx, cy + label.textSize * (0.35f + 1.1f * (i - halfSpan)), label)
                }
            }
            key.code == Code.T9_MODE -> {
                // 9-key T9/ABC toggle on a pink function key (keeps berry reserved for Enter below it, #739).
                val faceH = b - t - 2 * keyPx
                val active = if (t9MultiTap) "ABC" else "T9"
                label.textSize = if (t9MultiTap) cell.t9ModeSizeAbc else cell.t9ModeSizeT9
                label.color = when {
                    t9ModeLocked -> Picnic.MUTED
                    t9MultiTap -> Picnic.BERRY
                    else -> Picnic.INK
                }
                if (t9ModeLocked) {
                    canvas.drawText(active, cx, cy + label.textSize * 0.35f, label)
                } else {
                    val topY = t + keyPx + faceH * 0.36f + pressShift
                    canvas.drawText(active, cx, topY + label.textSize * 0.35f, label)
                    val swap = if (t9MultiTap) "⇄ T9" else "⇄ ABC"
                    subDigit.textSize = if (t9MultiTap) cell.t9SwapSizeT9 else cell.t9SwapSizeAbc
                    val botY = t + keyPx + faceH * 0.72f + pressShift
                    canvas.drawText(swap, cx, botY + subDigit.textSize * 0.35f, subDigit)
                    if (t9MultiTap) {
                        val barInset = 6 * density
                        val barY = b - 3.5f * keyPx + pressShift
                        canvas.drawRect(l + barInset, barY, rr - keyPx - barInset, barY + keyPx, modeAccent)
                    }
                }
            }
            key.sub != null -> {
                // 9-key (T9) key: small muted digit on top, crisp letter group / symbols below (#739).
                val useAlt = if (key.code == Code.T9_SEP) composing else shift != Shift.OFF
                val sub = (if (useAlt) cell.subShownUpper else cell.subShownLower)!!
                val faceH = b - t - 2 * keyPx
                subDigit.textSize = cell.subDigitSize
                val topY = t + keyPx + faceH * 0.27f + pressShift
                canvas.drawText(key.label, cx, topY + subDigit.textSize * 0.35f, subDigit)

                label.textSize = if (useAlt) cell.subSizeUpper else cell.subSizeLower
                label.color = ink
                val botY = t + keyPx + faceH * 0.68f + pressShift
                canvas.drawText(sub, cx, botY + label.textSize * 0.35f, label)
            }
            else -> {
                val useAlt = if (key.code == Code.T9_CLEAR) composing else shift != Shift.OFF
                val s = if (useAlt) cell.shownUpper else cell.shownLower
                label.textSize = if (useAlt) cell.labelSizeUpper else cell.labelSizeLower
                label.color = ink
                canvas.drawText(s, cx, cy + label.textSize * 0.35f, label)
            }
        }
        // Hints need a key face of today's size: on smaller ones they crowd the letter, and they go.
        if (hints && textScale == 1f) key.hint?.let { canvas.drawText(it, rr - 3 * px, t + 2 * px + hint.textSize * 0.9f, hint) }
    }

    private fun isLetter(key: Layout.Key) = key.label.length == 1 && key.label[0].isLetter()

    /** Any other label's text size: today's, shrunk to fit a key narrower than it */
    private fun labelSize(cellHeight: Float, faceLeft: Float, faceRight: Float, s: String): Float {
        val base = when {
            s.length > 1 -> 14.3f
            cellHeight < rowHeight -> 22f
            // The small punctuation is drawn larger, as today's keyboard does
            s in ",.、。，" -> 49.5f
            else -> LETTER_DP
        } * density * textScale
        // On keys smaller than any docked keyboard's, within the frame's outline and shadow
        val room = faceRight - faceLeft - (if (textScale < 1f) 4 else 2) * keyPx
        return fitTextSize(label, s, base, room)
    }

    // --- Touch ---

    private class Pointer(var cell: Cell, val downAt: Long, val downX: Float, val downY: Float) {
        var panel: List<Pair<RectF, Layout.Key>>? = null
        /** The held 🌐's list, its rows' cells */
        var list: List<RectF>? = null
        var chosen = 0
        /** Shift, held while another key is typed: off again when it is let go */
        var chorded = false
        var x = downX
        var y = downY
        /** Space or Delete swiped sideways: the cursor steps or the words reported so far */
        var swiping = false
        var steps = 0
    }

    private val pointers = HashMap<Int, Pointer>()
    private val rollIds = ArrayList<Int>(4)
    private val rollPointers = ArrayList<Pointer>(4)
    private val slop = ViewConfiguration.get(context).scaledTouchSlop.toFloat()
    /** How far past its key's edge a finger slides onto the next one: today's 8 dp, 40 dp on tablets (config_key_hysteresis_distance) */
    private val hysteresis = (if (resources.configuration.smallestScreenWidthDp >= 600) 40 else 8) * density
    private var lastShiftTap = 0L
    /** The settings' long-press time and key popup ([dev.sebb.sebtype.data.Prefs]) */
    var longPressMs = 300L
    var previews = true
    var hints = true
        set(value) {
            if (field == value) return
            field = value
            invalidateKeyCache()
            invalidate()
        }
    /** The vibration's strength, 1–100 % */
    var strength = 50
        set(value) {
            if (field == value) return
            field = value
            updateVibrationEffects()
        }
    private val vibrator = context.getSystemService(Vibrator::class.java)
    private val hasAmplitudeControl = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && vibrator?.hasAmplitudeControl() == true
    @Volatile private var strongEffect: VibrationEffect? = null
    @Volatile private var lightEffect: VibrationEffect? = null
    init {
        updateVibrationEffects()
    }
    private val touchVibrationAttributes: VibrationAttributes? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            VibrationAttributes.Builder().setUsage(VibrationAttributes.USAGE_TOUCH).build()
        } else null
    private var feedbackThread: HandlerThread? = null
    private var feedbackHandler: Handler? = null

    private fun updateVibrationEffects() {
        if (!hasAmplitudeControl || Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val strongAmp = (255 * strength / 100).coerceIn(1, 255)
        val lightAmp = (255 * strength / 100 / 2).coerceIn(1, 255)
        strongEffect = VibrationEffect.createOneShot(VIBRATE_MS, strongAmp)
        lightEffect = VibrationEffect.createOneShot(VIBRATE_MS, lightAmp)
    }

    private fun ensureFeedbackHandler(): Handler {
        val existing = feedbackHandler
        if (existing != null && feedbackThread?.isAlive == true) return existing
        val thread = HandlerThread("SebTypeFeedback", Process.THREAD_PRIORITY_DISPLAY).apply { start() }
        feedbackThread = thread
        val handler = Handler(thread.looper) { msg ->
            when (msg.what) {
                MSG_VIBRATE -> {
                    val effect = if (msg.arg1 != 0) lightEffect else strongEffect
                    if (effect != null && vibrator != null) {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && touchVibrationAttributes != null) {
                            vibrator.vibrate(effect, touchVibrationAttributes)
                        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                            @Suppress("DEPRECATION")
                            vibrator.vibrate(effect)
                        }
                    }
                    true
                }
                MSG_SOUND -> {
                    audio?.playSoundEffect(msg.arg1, -1f)
                    true
                }
                else -> false
            }
        }
        feedbackHandler = handler
        return handler
    }

    private fun quitFeedbackThread() {
        feedbackHandler?.removeCallbacksAndMessages(null)
        feedbackHandler = null
        feedbackThread?.quitSafely()
        feedbackThread = null
    }

    /** A short tap of the motor at [strength]; a swipe's steps get a lighter one. */
    private fun vibrate(light: Boolean) {
        if (hasAmplitudeControl) {
            val h = ensureFeedbackHandler()
            h.removeMessages(MSG_VIBRATE)
            h.sendMessage(Message.obtain(h, MSG_VIBRATE, if (light) 1 else 0, 0))
        } else {
            performHapticFeedback(if (light) HapticFeedbackConstants.CLOCK_TICK else HapticFeedbackConstants.KEYBOARD_TAP)
        }
    }
    private val repeatStartMs = 400L
    private val repeatMs = 50L

    private val longPress = Runnable { onLongPress() }
    private val repeat = object : Runnable {
        override fun run() {
            if (pointers.values.none { it.cell.key.code == Code.DELETE && !it.swiping }) return
            listener.onKey(Code.DELETE, "", -1, -1)
            postDelayed(this, repeatMs)
        }
    }

    private fun cellAt(x: Float, y: Float): Cell? = keyAt(boxes, x, y, height.toFloat())?.let { cells[it] }

    /** The letter a held finger at [x], [y] slid onto from its key, if it did; none for a key laid out again since */
    private fun slidTo(p: Pointer, x: Float, y: Float): Cell? =
        cells.indexOf(p.cell).takeIf { it >= 0 }?.let { slidTo(keys, boxes, it, x, y, height.toFloat(), hysteresis) }?.let { cells[it] }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                // A new finger types what the others hold, as fast typing rolls from key to key.
                if (pointers.isNotEmpty()) {
                    rollIds.clear()
                    rollPointers.clear()
                    for ((id, p) in pointers) {
                        rollIds.add(id)
                        rollPointers.add(p)
                    }
                    for (k in 0 until rollIds.size) {
                        val id = rollIds[k]
                        val p = rollPointers[k]
                        when (roll(p.cell.key.code, p.list != null)) {
                            Roll.KEEP -> {}
                            Roll.CLOSE -> { p.chosen = -1; release(id, p) }
                            Roll.TYPE -> release(id, p)
                        }
                    }
                }
                val i = e.actionIndex
                val cell = cellAt(e.getX(i), e.getY(i)) ?: return true
                press(e.getPointerId(i), cell, e.getX(i), e.getY(i))
            }
            MotionEvent.ACTION_MOVE -> for (i in 0 until e.pointerCount) {
                val p = pointers[e.getPointerId(i)] ?: continue
                p.x = e.getX(i)
                p.y = e.getY(i)
                if (p.panel == null && p.list == null) {
                    swipe(p)
                    slidTo(p, p.x, p.y)?.let { slide(p, it) }
                }
                p.list?.let { rows ->
                    val row = listRow(p, rows)
                    if (row != p.chosen) { p.chosen = row; showList(rows, row) }
                }
                p.panel?.let { panel ->
                    val off = layerOffset()
                    val x = e.getX(i) + off[0]
                    val y = e.getY(i) + off[1]
                    val nearest = panel.indices.minByOrNull {
                        val r = panel[it].first
                        abs(r.centerX() - x) + abs(r.centerY() - y) * 0.5f
                    } ?: 0
                    if (nearest != p.chosen) { p.chosen = nearest; showPanel(panel, nearest) }
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val i = e.actionIndex
                val id = e.getPointerId(i)
                pointers[id]?.let { p ->
                    // Where the finger lifts counts too: a last step past the edge types the letter it ends on
                    p.x = e.getX(i)
                    p.y = e.getY(i)
                    if (p.panel == null && p.list == null) slidTo(p, p.x, p.y)?.let { p.cell = it }
                    p.list?.let { p.chosen = listRow(p, it) }
                    release(id, p)
                }
            }
            MotionEvent.ACTION_CANCEL -> cancelTouches()
        }
        return true
    }

    /** The row of the 🌐's list [rows] that [p]'s finger is on, or -1 */
    private fun listRow(p: Pointer, rows: List<RectF>): Int {
        val (dx, dy) = layerOffset()
        val g = p.cell.rect
        return listRow(rows.map { Box(it.left, it.top, it.right, it.bottom) }, Box(g.left + dx, g.top + dy, g.right + dx, g.bottom + dy),
            p.x + dx, p.y + dy, rows[0].height() / 2)
    }

    private fun press(id: Int, cell: Cell, x: Float, y: Float) {
        val p = Pointer(cell, SystemClock.uptimeMillis(), x, y)
        pointers[id] = p
        removeCallbacks(longPress)
        feedback(cell.key.code)
        when (cell.key.code) {
            Code.SHIFT -> {
                val now = SystemClock.uptimeMillis()
                val unlocking = shift == Shift.LOCKED
                // A double tap locks from either state, as today's does: the auto-capital's Shift too
                setShift(when {
                    unlocking -> Shift.OFF
                    now - lastShiftTap < 300 -> Shift.LOCKED
                    shift == Shift.OFF -> Shift.ON
                    else -> Shift.OFF
                })
                userShift = shift != Shift.OFF
                lastShiftTap = if (unlocking) 0 else now
            }
            Code.DELETE -> {
                listener.onKey(Code.DELETE, "", -1, -1)
                postDelayed(repeat, repeatStartMs)
            }
            else -> {
                if ((cell.key.code == Code.TEXT || cell.key.code == Code.T9 || cell.key.code == Code.T9_SEP) && previews) showPreview(cell)
                if ((cell.key.more.isNotEmpty() && !(cell.key.code == Code.T9_CLEAR && composing)) || cell.key.code == Code.GLOBE)
                    postDelayed(longPress, longPressMs)
            }
        }
        for (other in pointers.values) {
            if (other.cell.key.code == Code.SHIFT && other !== p) other.chorded = true
        }
        invalidate()
    }

    /** The finger slid onto another letter: it types that one, its preview and long press with it, and buzzes only when it went down */
    private fun slide(p: Pointer, cell: Cell) {
        p.cell = cell
        removeCallbacks(longPress)
        if (previews) showPreview(cell)
        if (cell.key.more.isNotEmpty()) postDelayed(longPress, longPressMs)
        invalidate()
    }

    private fun release(id: Int, p: Pointer) {
        pointers.remove(id)
        removeCallbacks(longPress)
        val key = p.cell.key
        val panel = p.panel
        when {
            panel != null -> panel.getOrNull(p.chosen)?.let { type(it.second, alternate = true) }
            p.list != null -> if (p.chosen >= 0) pick(p.chosen)
            key.code == Code.SHIFT -> if (p.chorded) setShift(Shift.OFF)
            key.code == Code.DELETE -> {
                removeCallbacks(repeat)
                if (p.swiping) listener.onDeleteWords(p.steps, true)
            }
            key.code == Code.SPACE && p.swiping -> {}
            key.code == Code.GLOBE && SystemClock.uptimeMillis() - p.downAt >= longPressMs -> {}
            else -> type(key, p.x.roundToInt(), p.y.roundToInt())
        }
        // The list goes with its finger, even while another one (Shift) is held
        if (pointers.isEmpty() || p.list != null) popups.clear()
        invalidate()
    }

    private fun type(key: Layout.Key, x: Int = -1, y: Int = -1, alternate: Boolean = false) {
        val text = text(key)
        val typing = key.code == Code.TEXT || key.code == Code.T9 || key.code == Code.T9_SEP
        typedWithUserShift = userShift
        // Turned off, Shift cancels one capital: the field's capital decides again after it
        if (typing && userShift == false) userShift = null
        // One Shift types one capital; locked, it stays. Held, it lasts until it is let go.
        if (typing && shift == Shift.ON) {
            var holdingShift = false
            for (q in pointers.values) {
                if (q.cell.key.code == Code.SHIFT) { holdingShift = true; break }
            }
            if (!holdingShift) setShift(Shift.OFF)
        }
        listener.onKey(key.code, text, x, y, alternate)
        for (q in pointers.values) {
            if (q.cell.key.code == Code.SHIFT) q.chorded = true
        }
    }

    /**
     * Space swiped sideways moves the cursor a character for every [CURSOR_STEP] key widths; Delete swiped
     * left selects a word for every key width, and deletes them when let go (#53 B11). Once a swipe starts,
     * the key doesn't type or repeat.
     */
    private fun swipe(p: Pointer) {
        val code = p.cell.key.code
        if (code != Code.SPACE && code != Code.DELETE) return
        val dx = p.x - p.downX
        if (!p.swiping) {
            if (abs(dx) < slop || (code == Code.DELETE && dx > 0)) return
            p.swiping = true
            removeCallbacks(longPress)
            removeCallbacks(repeat)
            popups.clear()
        }
        val unit = (width - 2 * sidePadding) / 10f
        if (code == Code.SPACE) {
            val steps = (dx / (CURSOR_STEP * unit)).toInt()
            if (steps != p.steps) {
                listener.onCursor(steps - p.steps)
                p.steps = steps
                feedback(Code.GAP)
            }
        } else {
            val words = if (dx < -slop) 1 + ((-dx - slop) / unit).toInt() else 0
            if (words != p.steps) {
                p.steps = words
                listener.onDeleteWords(words, false)
                feedback(Code.GAP)
            }
        }
    }

    /** A key's buzz and click; [Code.GAP]: a swipe's step, a buzz only */
    private fun feedback(code: Code) {
        if (haptics) vibrate(code == Code.GAP)
        if (sounds && code != Code.GAP && audio != null) {
            val fx = when (code) {
                Code.DELETE -> AudioManager.FX_KEYPRESS_DELETE
                Code.ENTER -> AudioManager.FX_KEYPRESS_RETURN
                Code.SPACE -> AudioManager.FX_KEYPRESS_SPACEBAR
                else -> AudioManager.FX_KEYPRESS_STANDARD
            }
            val h = ensureFeedbackHandler()
            h.removeMessages(MSG_SOUND)
            h.sendMessage(Message.obtain(h, MSG_SOUND, fx, 0))
        }
    }

    fun cancelTouches() {
        // A cancelled swipe of Delete deletes nothing
        if (pointers.values.any { it.cell.key.code == Code.DELETE && it.swiping }) listener.onDeleteWords(0, true)
        pointers.clear()
        removeCallbacks(longPress)
        removeCallbacks(repeat)
        popups.clear()
        invalidate()
    }

    private fun onLongPress() {
        val (_, p) = pointers.entries.maxByOrNull { it.value.downAt } ?: return
        val key = p.cell.key
        if (key.code == Code.GLOBE) {
            if (!quickSwitch) return listener.onPickKeyboard()
            // Nothing chosen until the finger is on a row: let go on the globe or away from the list, nothing changes
            val rows = listFor(p.cell)
            p.list = rows
            p.chosen = -1
            showList(rows, -1)
            return
        }
        p.panel = panelFor(p.cell)
        p.chosen = 0
        showPanel(p.panel!!, p.chosen)
    }

    /**
     * A key's long-press panel: its alternates' cells, in the popup layer's coordinates. Up to five columns,
     * rows as even as they go. The first choice sits over the key, the next ones alternate right and left of
     * it, and rows fill from the bottom up (as AOSP's keyboard places them).
     */
    private fun panelFor(cell: Cell): List<Pair<RectF, Layout.Key>> {
        val key = cell.key
        val unit = (width - 2 * sidePadding) / 10f
        val n = key.more.size
        val rows = (n + 4) / 5
        val cols = (n + rows - 1) / rows
        val cellH = rowHeight * 0.82f
        val r = cell.rect
        val column = ((r.centerX() - sidePadding) / unit).toInt()
        // Columns that fit left and right of the key's own, the rest going to the other side at an edge
        var right = min((cols - 1) - (cols - 1) / 2, 9 - column)
        val left = min(cols - 1 - right, column)
        right = cols - 1 - left
        val order = (0 until cols * 2).map { if (it % 2 == 1) (it + 1) / 2 else -it / 2 }.filter { it in -left..right }
        val off = layerOffset()
        val x0 = r.centerX() - unit / 2 + off[0]
        val gap = if (page?.nineKey == true && r.top < rowHeight * 0.5f) 6 * density else 17 * density
        var bottom = r.top + off[1] - gap
        val top = bottom - rows * cellH
        if (top < 2 * px) bottom += 2 * px - top
        return key.more.mapIndexed { i, more ->
            val x = x0 + order[i % cols] * unit
            val y = bottom - (i / cols + 1) * cellH
            RectF(x, y, x + unit, y + cellH) to more
        }
    }

    /** [onChoose]: TalkBack's panel, whose alternates are typed by a double tap rather than by lifting */
    private fun showPanel(panel: List<Pair<RectF, Layout.Key>>, chosen: Int, onChoose: ((Int) -> Unit)? = null) {
        val frame = RectF(panel.minOf { it.first.left } - 2 * px, panel.minOf { it.first.top } - 2 * px,
            panel.maxOf { it.first.right } + 3 * px, panel.maxOf { it.first.bottom } + 3 * px)
        popups.showPanel(frame, panel.map { it.first to (if (shift != Shift.OFF) it.second.label.uppercase() else it.second.label) }, chosen, onChoose)
    }

    /**
     * The held 🌐's list: the languages on, then Other keyboards…, a row each, over the globe from its left edge, in the
     * popup layer's coordinates. It stays inside the keys' width (smaller, text and all, on a narrow floating or
     * one-handed keyboard) and inside the layer, over the keys when the keyboard floats near the top.
     */
    private fun listFor(cell: Cell): List<RectF> {
        val (shown, marked) = listener.languagesOn()
        listShown = shown
        listMarked = marked
        var rowH = rowHeight * 0.82f
        listText.textSize = rowH * 0.45f
        var w = listIndent(rowH) + listLabels().maxOf { listText.measureText(it) } + 2 * listMark(rowH)
        val room = width - 2 * sidePadding - 5 * px // its frame's sides too
        if (w > room) { rowH *= room / w; w = room }
        val (dx, dy) = layerOffset()
        val left = min(cell.rect.left, width - sidePadding - 3 * px - w).coerceAtLeast(sidePadding + 2 * px) + dx
        val n = listShown.size + 1
        // A gap for the line between the languages and Other keyboards… (#634), and a pixel's room above the
        // first row and below the last, so both sit as far from the frame.
        val gap = 3 * px
        val top = (cell.rect.top + dy - 17 * density - n * rowH - gap - 2 * px).coerceAtLeast(3 * px)
        return List(n) {
            val y = top + it * rowH + if (it == n - 1) gap else 0f
            RectF(left, y, left + w, y + rowH)
        }
    }

    private fun listLabels() = listShown.map { it.second } + context.getString(R.string.key_other_keyboards)

    /**
     * [onChoose]: a row clicked through accessibility (TalkBack's double tap, Voice Access, a test) picks it. The touch's
     * list takes it too, so its rows can be found; such a pick ends the hold, so the finger's lift doesn't pick again.
     */
    private fun showList(rows: List<RectF>, chosen: Int, onChoose: (Int) -> Unit = { endHolds(); pick(it) }) {
        val frame = RectF(rows.first().left - 2 * px, rows.first().top - 3 * px, rows.last().right + 3 * px, rows.last().bottom + 4 * px)
        popups.showPanel(frame, rows.zip(listLabels()), chosen, onChoose, list = true, marked = listMarked,
            descriptions = listShown.map { it.second } + context.getString(R.string.key_other_keyboards_description))
    }

    /** The held 🌐's row [i], by the languages it opened with; the IME skips one turned off since */
    private fun pick(i: Int) {
        when (val target = globePick(listShown.map { it.first }, i)) {
            null -> {}
            OTHER_KEYBOARDS -> listener.onPickKeyboard()
            else -> listener.onPickLanguage(target)
        }
    }

    /** The list's fingers let go of: their moves and lift are ignored */
    private fun endHolds() {
        pointers.values.removeAll { it.list != null }
        popups.clear()
        invalidate()
    }

    /** A key's face in its cell, the space between rows below it, its top a little above the cell's */
    private fun face(r: RectF) =
        keyFace(Box(r.left, r.top, r.right, r.bottom), density, textScale).let { RectF(it.left, it.top, it.right, it.bottom) }

    /** The key, a row taller upwards, its label in the part above the key */
    private fun showPreview(cell: Cell) {
        val off = layerOffset()
        val dx = off[0]
        val dy = off[1]
        val fLeft = cell.faceLeft + dx
        val fTop = cell.faceTop + dy
        val fRight = cell.faceRight + dx
        val fBottom = cell.faceBottom + dy
        val previewLabel = subLabel(cell.key) ?: shown(cell.key)
        popups.showPreview(fLeft, fTop - rowHeight, fRight, fBottom, previewLabel, fTop - rowHeight / 2,
            compact = cell.key.sub != null)
    }

    private val myLoc = IntArray(2)
    private val layerLoc = IntArray(2)
    private val layerOff = FloatArray(2)

    /** This view's top left in the popup layer's coordinates: it moves in one-handed and floating mode */
    private fun layerOffset(): FloatArray {
        getLocationInWindow(myLoc)
        popups.getLocationInWindow(layerLoc)
        layerOff[0] = (myLoc[0] - layerLoc[0]).toFloat()
        layerOff[1] = (myLoc[1] - layerLoc[1]).toFloat()
        return layerOff
    }

    // --- Accessibility: each key is a virtual view labelled with what it types or does ---

    private fun description(key: Layout.Key): String = when (key.code) {
        Code.SHIFT -> context.getString(when (shift) {
            Shift.OFF -> R.string.key_shift; Shift.ON -> R.string.key_shift_on; Shift.LOCKED -> R.string.key_caps_lock
        })
        Code.DELETE -> context.getString(R.string.key_delete)
        Code.SYMBOLS -> context.getString(R.string.key_symbols)
        Code.SYMBOLS2 -> context.getString(R.string.key_more_symbols)
        Code.DIGITS -> context.getString(R.string.key_digits)
        Code.LETTERS -> context.getString(R.string.key_letters)
        Code.GLOBE -> context.getString(R.string.key_language)
        Code.KEYBOARDS -> context.getString(R.string.key_pick_keyboard)
        Code.SPACE -> context.getString(R.string.key_space)
        Code.ENTER -> context.getString(when (enter) {
            FieldKind.Enter.NEWLINE, FieldKind.Enter.CUSTOM -> R.string.key_enter
            FieldKind.Enter.SEARCH -> R.string.key_search
            FieldKind.Enter.SEND -> R.string.key_send
            FieldKind.Enter.GO -> R.string.key_go
            FieldKind.Enter.NEXT -> R.string.key_next
            FieldKind.Enter.PREVIOUS -> R.string.key_previous
            FieldKind.Enter.DONE -> R.string.key_done
        })
        Code.T9 -> "${key.label}, ${subLabel(key).orEmpty()}"
        Code.T9_SEP -> context.getString(if (composing) R.string.key_t9_sep else R.string.key_t9_sep_idle)
        Code.T9_CLEAR -> if (composing) context.getString(R.string.key_retype) else shown(key)
        Code.T9_MODE -> context.getString(if (t9MultiTap) R.string.key_abc_mode else R.string.key_t9_mode)
        else -> if (key.sub != null) "${key.label}, ${key.sub}" else shown(key)
    }

    private fun longPressLabel(key: Layout.Key) = when {
        key.code == Code.GLOBE -> if (quickSwitch) R.string.key_show_languages else R.string.key_pick_keyboard
        key.code == Code.SHIFT -> R.string.key_lock_caps
        key.more.isNotEmpty() && !(key.code == Code.T9_CLEAR && composing) -> R.string.key_alternates
        else -> null
    }

    /**
     * TalkBack's long press: the key's alternates in their panel, the first one read out. Each is a
     * double tap away; exploring the keys again closes the panel, as lifting the finger does without it.
     */
    private fun showAlternates(cell: Cell) {
        val panel = panelFor(cell)
        showPanel(panel, -1) { i ->
            popups.clear()
            type(panel[i].second, alternate = true)
        }
        popups.focusChoice(0)
    }

    override fun dispatchHoverEvent(event: MotionEvent): Boolean {
        if (popups.choosing && event.actionMasked == MotionEvent.ACTION_HOVER_ENTER) popups.clear()
        return a11y.dispatchHoverEvent(event) || super.dispatchHoverEvent(event)
    }

    private inner class Accessibility : ExploreByTouchHelper(this@KeyboardView) {
        override fun getVirtualViewAt(x: Float, y: Float) =
            cells.indexOfFirst { it.rect.contains(x, y) }.takeIf { it >= 0 } ?: INVALID_ID

        override fun getVisibleVirtualViews(ids: MutableList<Int>) {
            ids.addAll(cells.indices)
        }

        override fun onPopulateNodeForVirtualView(id: Int, node: AccessibilityNodeInfoCompat) {
            val cell = cells.getOrNull(id)
            if (cell == null) {
                node.contentDescription = ""
                node.setBoundsInParent(android.graphics.Rect())
                return
            }
            node.contentDescription = description(cell.key)
            node.className = "android.widget.Button"
            val r = cell.rect
            node.setBoundsInParent(android.graphics.Rect(r.left.roundToInt(), r.top.roundToInt(), r.right.roundToInt(), r.bottom.roundToInt()))
            node.addAction(AccessibilityNodeInfoCompat.ACTION_CLICK)
            // What a double tap and hold does, as TalkBack announces it
            longPressLabel(cell.key)?.let {
                node.addAction(AccessibilityNodeInfoCompat.AccessibilityActionCompat(AccessibilityNodeInfoCompat.ACTION_LONG_CLICK, context.getString(it)))
            }
        }

        override fun onPopulateEventForVirtualView(id: Int, event: AccessibilityEvent) {
            event.contentDescription = cells.getOrNull(id)?.let { description(it.key) } ?: ""
        }

        override fun onPerformActionForVirtualView(id: Int, action: Int, arguments: Bundle?): Boolean {
            val cell = cells.getOrNull(id) ?: return false
            popups.clear() // TalkBack's alternates, if shown: another key's action leaves them
            return when (action) {
                AccessibilityNodeInfoCompat.ACTION_CLICK -> {
                    when (cell.key.code) {
                        Code.SHIFT -> {
                            setShift(if (shift == Shift.OFF) Shift.ON else Shift.OFF)
                            userShift = shift != Shift.OFF
                        }
                        else -> type(cell.key)
                    }
                    true
                }
                AccessibilityNodeInfoCompat.ACTION_LONG_CLICK -> {
                    when {
                        cell.key.code == Code.GLOBE && quickSwitch -> {
                            val rows = listFor(cell)
                            showList(rows, -1)
                            popups.focusChoice(listMarked.coerceAtLeast(0))
                        }
                        cell.key.code == Code.GLOBE -> listener.onPickKeyboard()
                        cell.key.code == Code.SHIFT -> {
                            setShift(Shift.LOCKED)
                            userShift = true
                        }
                        cell.key.more.isNotEmpty() && !(cell.key.code == Code.T9_CLEAR && composing) -> showAlternates(cell)
                        else -> return false
                    }
                    true
                }
                else -> false
            }
        }
    }
}

/** The narrowest letter key, in dp, any docked keyboard has (split's halves on a 320 dp phone): today's text fits it */
private const val MIN_KEY_WIDTH_DP = 22f

/**
 * The keys' text sizes' share of today's, as today's keyboard sizes them by a key's smaller side: 1 on any
 * docked keyboard (as tall as [Mode.MIN_HEIGHT] or taller, keys [MIN_KEY_WIDTH_DP] wide or wider), smaller on a
 * floating keyboard resized smaller than that (#283).
 */
internal fun keyTextScale(heightScale: Float, keyWidthDp: Float) =
    minOf(1f, heightScale / Mode.MIN_HEIGHT, keyWidthDp / MIN_KEY_WIDTH_DP)

/** Space beside the keys, and between the bar and the first row */
private const val SIDE_PADDING_DP = 2f
private const val TOP_PADDING_DP = 4.2f

/** A key's cell or face, in px */
internal data class Box(val left: Float, val top: Float, val right: Float, val bottom: Float)

/** The keys' height in px: the space above them and their rows, each [rowHeight] px times its own height */
internal fun keysHeight(rows: List<Layout.Row>, rowHeight: Float, density: Float) =
    TOP_PADDING_DP * density + rowsHeight(rows) * rowHeight

/** The rows' height in rows: the number row is 0.9 of one */
internal fun rowsHeight(rows: List<Layout.Row>) = rows.sumOf { it.height.toDouble() }.toFloat()

/**
 * A page's row height in px: [rowHeight], or taller when its rows come short of [fillRows] rows. With a number
 * row on the letters (the setting, a password or e-mail field), the symbols and digits pages fill its height
 * too, as Gboard's do: a keyboard changing height between pages moves the app above it (#531).
 */
internal fun pageRowHeight(rows: List<Layout.Row>, fillRows: Float, rowHeight: Float): Float {
    val own = rowsHeight(rows)
    return if (own > 0 && own < fillRows) rowHeight * fillRows / own else rowHeight
}

/**
 * The keys' cells, where they are touched, in a view [width] px wide. Split: each half keeps 5 key widths in
 * SPLIT_HALF of the width. A key across the middle is on both halves, whole (g, v, as today's), or cut in two
 * when it is wider than a key (space).
 */
internal fun keyCells(rows: List<Layout.Row>, width: Float, rowHeight: Float, density: Float, split: Boolean): List<Pair<Layout.Key, Box>> {
    val side = SIDE_PADDING_DP * density
    val unit = (width - 2 * side) / 10f
    val half = SPLIT_HALF * (width - 2 * side) / 5f
    fun left(u: Float) = side + if (split) u * half else u * unit
    fun right(u: Float) = width - side - (10 - u) * half
    var y = TOP_PADDING_DP * density
    val out = ArrayList<Pair<Layout.Key, Box>>()
    for (row in rows) {
        val h = row.height * rowHeight
        var u = 0f
        for (key in row.keys) {
            val end = u + key.width
            if (key.code != Layout.Code.GAP) when {
                !split || end <= 5 -> out += key to Box(left(u), y, left(end), y + h)
                u >= 5 -> out += key to Box(right(u), y, right(end), y + h)
                key.width <= 1 -> {
                    out += key to Box(left(u), y, left(end), y + h)
                    out += key to Box(right(u), y, right(end), y + h)
                }
                else -> {
                    out += key to Box(left(u), y, left(5f), y + h)
                    out += key to Box(right(5f), y, right(end), y + h)
                }
            }
            u = end
        }
        y += h
    }
    return out
}

/** The key a finger is on in [cells]: the one under it, between keys and at the edges the nearest; none above or below the view */
internal fun keyAt(cells: List<Box>, x: Float, y: Float, height: Float): Int? {
    if (y < 0 || y > height) return null
    cells.indexOfFirst { x >= it.left && x < it.right && y >= it.top && y < it.bottom }.takeIf { it >= 0 }?.let { return it }
    return cells.indices.minByOrNull {
        val c = cells[it]
        val dx = maxOf(c.left - x, 0f, x - c.right)
        val dy = maxOf(c.top - y, 0f, y - c.bottom)
        dx * dx + dy * dy
    }
}

/**
 * The key a finger held on [keys]' key [from] types instead at [x], [y], a move or where it lifts: the one it is
 * now over, once [slides] says so; null when it keeps its key.
 */
internal fun slidTo(keys: List<Layout.Key>, boxes: List<Box>, from: Int, x: Float, y: Float, height: Float, hysteresis: Float): Int? =
    keyAt(boxes, x, y, height)?.takeIf { it != from && slides(keys[from], boxes[from], keys[it], x, y, hysteresis) }

/**
 * Whether a finger held on [from] (its cell [box]), now at [x], [y] over [to], types [to] instead, as today's
 * sliding key input does (AOSP's PointerTracker.isMajorEnoughMoveToBeOnNewKey): once it is [hysteresis] px past
 * the key's edge. Only text keys follow the finger: Space and Delete swipe, Shift chords, and the other keys keep
 * the key they were pressed on.
 */
internal fun slides(from: Layout.Key, box: Box, to: Layout.Key, x: Float, y: Float, hysteresis: Float): Boolean {
    fun typing(code: Code) = code == Code.TEXT || code == Code.T9 || code == Code.T9_SEP
    if (!typing(from.code) || !typing(to.code)) return false
    val dx = maxOf(box.left - x, 0f, x - box.right)
    val dy = maxOf(box.top - y, 0f, y - box.bottom)
    return dx * dx + dy * dy >= hysteresis * hysteresis
}

/** Split: each half's share of the width */
internal const val SPLIT_HALF = 0.36f

/** The gaps between keys: a key's face starts this far into its cell, and ends this far before its end (today's 1.5 and 2, #329) */
private const val FACE_LEFT_DP = 0.5f
private const val FACE_RIGHT_DP = 1f
/** Today's face's share of its cell's height, from the cell's top; ours is 8% taller around the same middle (#329) */
private const val FACE_HEIGHT = 0.83f
private const val FACE_GROWTH = 0.08f
/**
 * The most a face grows above and below today's: under the space above the first row, so a tall floating
 * keyboard's first row (rows up to 200 dp in a 1200 dp window) stays inside the view. Docked rows (under 78 dp)
 * grow their full 8%.
 */
private const val FACE_GROWTH_MAX_DP = 4f

/** A key's face in its [cell], the space between rows below it; its top a little above the cell's */
internal fun keyFace(cell: Box, density: Float, textScale: Float): Box {
    val h = (cell.bottom - cell.top) * FACE_HEIGHT
    val middle = cell.top + h / 2
    val grow = minOf(h * FACE_GROWTH / 2, FACE_GROWTH_MAX_DP * density)
    return Box(cell.left + FACE_LEFT_DP * density * textScale, middle - h / 2 - grow,
        cell.right - FACE_RIGHT_DP * density * textScale, middle + h / 2 + grow)
}

/** The letters', icons' and hints' sizes in dp: today's 25, 24 and 12.5, 10% larger (#329) */
internal const val LETTER_DP = 27.5f
private const val ICON_DP = 26.4f
private const val HINT_DP = 13.75f

/** The width inside a keycap's outline and shadow, of a key [keyWidth] px wide with frames of [keyPx] px */
internal fun keycapRoom(keyWidth: Float, density: Float, textScale: Float, keyPx: Float) =
    keyWidth - (FACE_LEFT_DP + FACE_RIGHT_DP) * density * textScale - 3 * keyPx

/**
 * The letters' text sizes by label: [size] px for every one, or smaller by one factor for every one when the
 * widest's ink, in either case ([widthAt] measures it at [size]), is wider than [room] px, as on one-handed's and
 * split's keys and the smallest floating ones. A pixel over is let be: the letter's antialiased edge on the
 * outline (W at 25 dp on a 360 dp phone's keys is 0.03 px over at 420 dpi, 0.9 px at 480).
 */
internal fun letterSizes(labels: Collection<String>, size: Float, room: Float, widthAt: (String) -> Float): Map<String, Float> {
    val widest = labels.maxOf { maxOf(widthAt(it), widthAt(it.uppercase())) }
    val fitted = if (widest > room + 1) size * room / widest else size
    return labels.associateWith { fitted }
}

/**
 * The held 🌐's list's row the finger at [x], [y] is on, or -1: none while it is on the [globe] (where it went
 * down) or more than [slop] px outside the [rows]' frame, so letting go there changes nothing.
 */
internal fun listRow(rows: List<Box>, globe: Box, x: Float, y: Float, slop: Float): Int {
    if (x >= globe.left && x < globe.right && y >= globe.top && y < globe.bottom) return -1
    val top = rows.first().top
    val bottom = rows.last().bottom
    if (x < rows.first().left - slop || x > rows.first().right + slop || y < top - slop || y > bottom + slop) return -1
    return rows.indexOfFirst { y < it.bottom }.takeIf { it >= 0 } ?: rows.lastIndex
}

/** [globePick]'s last row: Other keyboards… */
internal const val OTHER_KEYBOARDS = -1

/** What row [i] of the held 🌐's list picks, by the languages (ids) [shown] when it opened: [OTHER_KEYBOARDS] after them */
internal fun globePick(shown: List<Int>, i: Int): Int? = if (i == shown.size) OTHER_KEYBOARDS else shown.getOrNull(i)

/** What a new finger does to a key already held: Shift stays held, the 🌐's list closes without a choice, any other key types */
internal enum class Roll { KEEP, CLOSE, TYPE }

internal fun roll(code: Code, list: Boolean) = when {
    code == Code.SHIFT -> Roll.KEEP
    list -> Roll.CLOSE
    else -> Roll.TYPE
}
