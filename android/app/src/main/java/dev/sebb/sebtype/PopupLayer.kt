package dev.sebb.sebtype

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Rect
import android.os.Bundle
import android.view.MotionEvent
import android.view.View
import androidx.core.view.ViewCompat
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat
import androidx.customview.widget.ExploreByTouchHelper
import kotlin.math.roundToInt

/**
 * Drawn over the whole keyboard window, the floating strip above the bar included, and never touched: a
 * key's preview while it is pressed and the long-press panel (#28: both in the pixel font). The keyboard
 * owns the touch and tells this layer what to show, in the layer's coordinates. TalkBack's long press shows
 * the panel with its alternates as virtual views here, each typed by a double tap (#283). The held globe's
 * language list (#526) is a panel too, its rows left-aligned and the current language marked.
 */
class PopupLayer(context: Context) : View(context) {
    private val px = Picnic.pixel(context).toFloat()
    private val text = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Picnic.INK
        textAlign = Paint.Align.CENTER
        typeface = Picnic.fonts(context).second
    }
    private val mark = Paint()
    private val bounds = Rect()
    private val selected = PixelFrame(Picnic.BERRY, Picnic.BERRY_HIGH, Picnic.BERRY_LOW, shadow = false)

    private var hasPreview = false
    private val previewRect = RectF()
    private var previewLabel = ""
    private var previewLabelY = 0f
    private var previewCompact = false
    /** The long-press panel: its frame, each choice's cell and label, and the selected one */
    private var panel: Triple<RectF, List<Pair<RectF, String>>, Int>? = null
    /** A list panel: its rows left-aligned, [marked] (the current language; -1: none) marked */
    private var list = false
    private var marked = -1
    /** What TalkBack reads for each choice, where it isn't the label */
    private var descriptions: List<String>? = null

    /** TalkBack's panel: a double tap on alternate i calls this */
    private var onChoose: ((Int) -> Unit)? = null
    val choosing get() = onChoose != null
    private val a11y = Accessibility()

    init {
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        ViewCompat.setAccessibilityDelegate(this, a11y)
    }

    /** [labelY]: the middle of the label; [compact]: multi-character 9-key preview that clamps to height/width */
    fun showPreview(left: Float, top: Float, right: Float, bottom: Float, label: String, labelY: Float, compact: Boolean = false) {
        previewRect.set(left, top, right, bottom)
        previewLabel = label
        previewLabelY = labelY
        previewCompact = compact
        hasPreview = true
        invalidate()
    }

    /**
     * [onChoose]: TalkBack's panel, read out choice by choice ([descriptions], or the labels); a double tap on one
     * calls it. [list]: a list, its rows left-aligned, row [marked] marked.
     */
    fun showPanel(frame: RectF, cells: List<Pair<RectF, String>>, selected: Int, onChoose: ((Int) -> Unit)? = null,
                  list: Boolean = false, marked: Int = -1, descriptions: List<String>? = null) {
        panel = Triple(frame, cells, selected)
        this.list = list
        this.marked = marked
        this.descriptions = descriptions
        hasPreview = false
        accessible(onChoose)
        invalidate()
    }

    fun clear() {
        if (!hasPreview && panel == null) return
        hasPreview = false
        panel = null
        accessible(null)
        invalidate()
    }

    private fun accessible(onChoose: ((Int) -> Unit)?) {
        if (onChoose == null && this.onChoose == null) return
        this.onChoose = onChoose
        importantForAccessibility = if (onChoose != null) IMPORTANT_FOR_ACCESSIBILITY_YES else IMPORTANT_FOR_ACCESSIBILITY_NO
        a11y.invalidateRoot()
    }

    /** TalkBack's focus to choice [i], which it reads out */
    fun focusChoice(i: Int) {
        ViewCompat.getAccessibilityNodeProvider(this)?.performAction(i, AccessibilityNodeInfoCompat.ACTION_ACCESSIBILITY_FOCUS, null)
    }

    override fun dispatchHoverEvent(event: MotionEvent) = a11y.dispatchHoverEvent(event) || super.dispatchHoverEvent(event)

    private inner class Accessibility : ExploreByTouchHelper(this@PopupLayer) {
        private val cells get() = if (choosing) panel?.second.orEmpty() else emptyList()

        override fun getVirtualViewAt(x: Float, y: Float) =
            cells.indexOfFirst { it.first.contains(x, y) }.takeIf { it >= 0 } ?: INVALID_ID

        override fun getVisibleVirtualViews(ids: MutableList<Int>) {
            ids.addAll(cells.indices)
        }

        override fun onPopulateNodeForVirtualView(id: Int, node: AccessibilityNodeInfoCompat) {
            val (r, label) = cells.getOrNull(id) ?: run {
                node.contentDescription = ""
                node.setBoundsInParent(Rect())
                return
            }
            node.contentDescription = descriptions?.getOrNull(id) ?: label
            node.className = "android.widget.Button"
            node.isSelected = id == marked
            node.setBoundsInParent(Rect(r.left.roundToInt(), r.top.roundToInt(), r.right.roundToInt(), r.bottom.roundToInt()))
            node.addAction(AccessibilityNodeInfoCompat.ACTION_CLICK)
        }

        override fun onPerformActionForVirtualView(id: Int, action: Int, arguments: Bundle?): Boolean {
            if (action != AccessibilityNodeInfoCompat.ACTION_CLICK || id !in cells.indices) return false
            onChoose?.invoke(id)
            return true
        }
    }

    override fun onDraw(canvas: Canvas) {
        if (hasPreview) {
            val r = previewRect
            PixelFrame.CREAM.draw(canvas, r.left, r.top, r.right, r.bottom, px)
            text.textSize = if (previewCompact) minOf(r.width() * 0.45f, r.height() * 0.28f) else r.width() * 0.45f
            if (previewCompact) {
                val room = (r.width() - 6 * px).coerceAtLeast(1f)
                val w = text.measureText(previewLabel)
                if (w > room) text.textSize *= room / w
            }
            text.color = Picnic.INK
            canvas.drawText(previewLabel, r.centerX() - px / 2, previewLabelY + text.textSize * 0.35f, text)
        }
        panel?.let { (frame, cells, chosen) ->
            PixelFrame.CREAM.draw(canvas, frame.left, frame.top, frame.right, frame.bottom, px)
            // A list's last row, Other keyboards…, under a line in the gap above it (#634)
            if (list && cells.size > 1) {
                val y = ((cells[cells.size - 2].first.bottom + cells.last().first.top) / 2 - px / 2).roundToInt().toFloat()
                mark.color = Picnic.LINE
                val inset = 3 * px + 8 * resources.displayMetrics.density   // as the settings' dashed lines, clear of the frame
                canvas.drawRect(frame.left + inset, y, frame.right - px - inset, y + px, mark)
            }
            if (!list && cells.size > 1) {
                // Subtle grid dividers between alternate cells so symbols and punctuation read as distinct keys.
                val maxRight = cells.maxOf { it.first.right }
                val maxBottom = cells.maxOf { it.first.bottom }
                mark.color = Picnic.LINE
                for ((r, _) in cells) {
                    if (r.right < maxRight - 1f) canvas.drawRect(r.right - px / 2f, r.top, r.right + px / 2f, r.bottom, mark)
                    if (r.bottom < maxBottom - 1f) canvas.drawRect(r.left, r.bottom - px / 2f, r.right, r.bottom + px / 2f, mark)
                }
            }
            cells.forEachIndexed { i, (r, label) ->
                if (i == chosen) selected.draw(canvas, r.left, r.top, r.right, r.bottom, px)
                val isDot = !list && label == "."
                text.textSize = r.height() * if (isDot) 0.58f else 0.45f
                text.color = if (i == chosen) Picnic.WHITE else Picnic.INK
                val y = r.centerY() + text.textSize * 0.35f
                if (!list) {
                    // Optically center visible ink horizontally so full-width CJK punctuation (？ ！ ： ；)
                    // with asymmetric font sidebearings sits centered in its cell.
                    text.getTextBounds(label, 0, label.length, bounds)
                    if (bounds.width() > 0) {
                        text.textAlign = Paint.Align.LEFT
                        canvas.drawText(label, r.centerX() - bounds.exactCenterX(), y, text)
                        text.textAlign = Paint.Align.CENTER
                    } else {
                        canvas.drawText(label, r.centerX(), y, text)
                    }
                    return@forEachIndexed
                }
                // A list's row: a pixel square marks the current one, the labels start after its column
                if (i == marked) {
                    mark.color = if (i == chosen) Picnic.WHITE else Picnic.BERRY
                    val s = listMark(r.height())
                    canvas.drawRect(r.left + s, r.centerY() - s / 2, r.left + 2 * s, r.centerY() + s / 2, mark)
                }
                text.textAlign = Paint.Align.LEFT
                canvas.drawText(label, r.left + listIndent(r.height()), y, text)
                text.textAlign = Paint.Align.CENTER
            }
        }
    }
}

/** A list row's mark, a square [listMark] wide one square in from the row's left */
internal fun listMark(rowHeight: Float) = rowHeight * 0.2f

/** Where a list row's label starts: after the mark, a square's space beyond it */
internal fun listIndent(rowHeight: Float) = 3 * listMark(rowHeight)
