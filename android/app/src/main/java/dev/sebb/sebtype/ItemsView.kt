package dev.sebb.sebtype

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Rect
import android.graphics.RectF
import android.os.Bundle
import android.view.MotionEvent
import android.view.VelocityTracker
import android.view.View
import android.view.ViewConfiguration
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityManager
import android.widget.OverScroller
import androidx.core.view.ViewCompat
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat
import androidx.customview.widget.ExploreByTouchHelper
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.roundToInt

/**
 * A row or grid of tappable items drawn on a Canvas: the candidate bar, the expanded candidates and the menu.
 * Items scroll along one axis, except fixed ones (the bar's buttons); a tap picks one, a long press may do
 * more (an emoji's skin tones). Each item is a
 * virtual view labelled with its text, so TalkBack reads it and the emulator checks find it.
 */
@SuppressLint("ViewConstructor")
abstract class ItemsView(context: Context, private val vertical: Boolean) : View(context) {
    class Item(
        /** Where it is, in content coordinates (fixed items: in the view's) */
        val rect: RectF,
        val label: String,
        /** The class TalkBack and uiautomator see: a candidate is a TextView, a control a Button */
        val role: String,
        val fixed: Boolean = false,
        val checked: Boolean? = null,
        val tag: Any? = null,
    )

    protected var items = emptyList<Item>()
        private set
    /** How far the content reaches along the scroll axis */
    private var extent = 0f
    protected var scroll = 0f
        private set
    private val scroller = OverScroller(context)
    /** Exact float scroll target for a page-snap animation, applied when [scroller] finishes (#821) */
    private var snapTarget: Float? = null
    private val slop = ViewConfiguration.get(context).scaledTouchSlop
    private val minFling = ViewConfiguration.get(context).scaledMinimumFlingVelocity
    private var velocity: VelocityTracker? = null
    private var downX = 0f
    private var downY = 0f
    private var lastPos = 0f
    private var dragging = false
    private var longPressed = false
    private val longPress = Runnable {
        itemAt(downX, downY)?.let { longPressed = onLongPress(it) }
    }
    private val a11y = Accessibility()
    private val a11yManager = context.getSystemService(AccessibilityManager::class.java)
    private var a11yInvalidatePending = false
    private val a11yInvalidate = Runnable {
        a11yInvalidatePending = false
        a11y.invalidateRoot()
    }

    private companion object {
        const val A11Y_THROTTLE_MS = 100L
    }

    init {
        ViewCompat.setAccessibilityDelegate(this, a11y)
    }

    protected fun invalidateA11y() {
        val mgr = a11yManager
        if (mgr == null || !mgr.isEnabled) return
        if (a11yInvalidatePending) return
        a11yInvalidatePending = true
        postDelayed(a11yInvalidate, if (mgr.isTouchExplorationEnabled) 0L else A11Y_THROTTLE_MS)
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        removeCallbacks(a11yInvalidate)
        a11yInvalidatePending = false
    }

    protected abstract fun onTap(item: Item)
    protected abstract fun drawItem(canvas: Canvas, item: Item)
    /** A long press on [item]; true if it did something, and the touch then doesn't tap */
    protected open fun onLongPress(item: Item) = false
    /** Called when [scroll] changes so subclasses can lazily materialize additional pages. */
    protected open fun onScrollChanged(scroll: Float) {}

    /** Scrolls to [pos] along the scroll axis */
    protected fun scrollTo(pos: Float) {
        scroller.forceFinished(true)
        snapTarget = null
        scroll = pos.coerceIn(0f, maxScroll())
        onScrollChanged(scroll)
        invalidate()
        invalidateA11y()
    }

    /** Animates smoothly to [target], snapping to the exact float coordinate when the animation finishes. */
    private fun smoothScrollTo(target: Float) {
        val clamped = target.coerceIn(0f, maxScroll())
        val start = scroll.roundToInt()
        val end = clamped.roundToInt()
        val delta = end - start
        if (delta == 0) {
            scrollTo(clamped)
            return
        }
        snapTarget = clamped
        val page = maxOf(1f, pageWidth())
        val duration = (abs(delta) * 250f / page).roundToInt().coerceIn(120, 250)
        if (vertical) scroller.startScroll(0, start, 0, delta, duration)
        else scroller.startScroll(start, 0, delta, 0, duration)
        postInvalidateOnAnimation()
    }

    /** New items; [keepScroll] keeps the scroll position, otherwise it goes back to the start. */
    protected fun setItems(items: List<Item>, extent: Float, keepScroll: Boolean = false) {
        this.items = items
        this.extent = extent
        val max = maxScroll()
        if (!keepScroll || max <= 0f) {
            scroller.forceFinished(true)
            snapTarget = null
            scroll = 0f
        } else {
            val page = pageWidth()
            if (page > 0f && scroller.isFinished) {
                scroll = snapPageTarget(scroll, 0f, Float.MAX_VALUE, page, max)
            } else {
                scroll = scroll.coerceIn(0f, max)
                snapTarget = snapTarget?.let {
                    if (page > 0f) snapPageTarget(it, 0f, Float.MAX_VALUE, page, max)
                    else it.coerceIn(0f, max)
                }
            }
        }
        invalidate()
        invalidateA11y()
    }

    /** Updates [items] and [extent] without interrupting an active scroll or snap animation. */
    protected fun updateItemsInPlace(items: List<Item>, extent: Float) {
        this.items = items
        this.extent = extent
    }

    /** The part of the view the scrolling items show in, along the scroll axis */
    protected open fun viewport() = if (vertical) height.toFloat() else width.toFloat()
    /** Page width along the scroll axis when scrolling snaps to whole pages; 0 for free scrolling (#821). */
    protected open fun pageWidth() = 0f
    protected fun maxScroll() = (extent - viewport()).coerceAtLeast(0f)

    override fun onDraw(canvas: Canvas) {
        if (scroller.computeScrollOffset()) {
            scroll = (if (vertical) scroller.currY else scroller.currX).toFloat()
            if (scroller.isFinished) {
                snapTarget?.let { scroll = it; snapTarget = null }
                onScrollChanged(scroll)
                invalidateA11y()
            } else {
                onScrollChanged(scroll)
                postInvalidateOnAnimation()
            }
        } else if (snapTarget != null) {
            scroll = snapTarget!!
            snapTarget = null
            onScrollChanged(scroll)
            invalidateA11y()
        }
        val list = items
        val n = list.size
        val viewStart = scroll
        val viewEnd = scroll + viewport()
        canvas.save()
        clipScrolling(canvas)
        if (vertical) canvas.translate(0f, origin() - scroll) else canvas.translate(origin() - scroll, 0f)
        for (i in 0 until n) {
            val item = list[i]
            if (item.fixed) continue
            val r = item.rect
            if (vertical) {
                if (r.bottom <= viewStart || r.top >= viewEnd) continue
            } else {
                if (r.right <= viewStart || r.left >= viewEnd) continue
            }
            drawItem(canvas, item)
        }
        canvas.restore()
        for (i in 0 until n) {
            val item = list[i]
            if (item.fixed) drawItem(canvas, item)
        }
    }

    /** Where the scrolling items start in the view, along the scroll axis */
    protected open fun origin() = 0f

    /** Clips the scrolling items to their part of the view */
    protected open fun clipScrolling(canvas: Canvas) {}

    /** An item's place in the view's coordinates */
    protected fun onScreen(item: Item): RectF =
        if (item.fixed) item.rect
        else RectF(item.rect).apply { if (vertical) offset(0f, origin() - scroll) else offset(origin() - scroll, 0f) }

    private fun itemAt(x: Float, y: Float) = items.firstOrNull { it.fixed && it.rect.contains(x, y) }
        ?: items.firstOrNull { !it.fixed && onScreen(it).contains(x, y) && inViewport(x, y) }

    private fun inViewport(x: Float, y: Float) = (if (vertical) y else x) - origin() in 0f..viewport()

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        val pos = if (vertical) e.y else e.x
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                scroller.forceFinished(true)
                snapTarget = null
                downX = e.x; downY = e.y; lastPos = pos
                dragging = false
                longPressed = false
                postDelayed(longPress, ViewConfiguration.getLongPressTimeout().toLong())
                velocity = VelocityTracker.obtain().apply { addMovement(e) }
            }
            MotionEvent.ACTION_MOVE -> {
                velocity?.addMovement(e)
                if (!dragging && abs(if (vertical) e.y - downY else e.x - downX) > slop) {
                    dragging = true
                    removeCallbacks(longPress)
                }
                if (dragging) {
                    scroll = (scroll + lastPos - pos).coerceIn(0f, maxScroll())
                    onScrollChanged(scroll)
                    invalidate()
                }
                lastPos = pos
            }
            MotionEvent.ACTION_UP -> {
                removeCallbacks(longPress)
                val v = velocity
                if (dragging && v != null) {
                    v.addMovement(e)
                    v.computeCurrentVelocity(1000)
                    val speed = -(if (vertical) v.yVelocity else v.xVelocity)
                    val page = pageWidth()
                    if (page > 0f && maxScroll() > 0f) {
                        smoothScrollTo(snapPageTarget(scroll, speed, minFling.toFloat(), page, maxScroll()))
                    } else if (abs(speed) > minFling) {
                        val max = maxScroll().roundToInt()
                        if (vertical) scroller.fling(0, scroll.roundToInt(), 0, speed.roundToInt(), 0, 0, 0, max)
                        else scroller.fling(scroll.roundToInt(), 0, speed.roundToInt(), 0, 0, max, 0, 0)
                        postInvalidateOnAnimation()
                    }
                    invalidateA11y()
                } else {
                    if (!dragging && !longPressed) itemAt(e.x, e.y)?.let { onTap(it) }
                    // If ACTION_DOWN interrupted an in-flight page-snap and the touch ended without dragging,
                    // finish snapping to the nearest whole page so candidates are never left mid-clip (#821).
                    val page = pageWidth()
                    val max = maxScroll()
                    if (scroller.isFinished && needsPageSnap(scroll, page, max)) {
                        smoothScrollTo(snapPageTarget(scroll, 0f, minFling.toFloat(), page, max))
                    }
                }
                velocity?.recycle(); velocity = null
            }
            MotionEvent.ACTION_CANCEL -> {
                removeCallbacks(longPress)
                val page = pageWidth()
                val max = maxScroll()
                if (page > 0f && max > 0f && (dragging || needsPageSnap(scroll, page, max))) {
                    smoothScrollTo(snapPageTarget(scroll, 0f, minFling.toFloat(), page, max))
                }
                dragging = false
                velocity?.recycle(); velocity = null
            }
        }
        return true
    }

    override fun dispatchHoverEvent(event: MotionEvent) = a11y.dispatchHoverEvent(event) || super.dispatchHoverEvent(event)

    private fun visible(item: Item) = item.fixed || onScreen(item).let {
        val o = origin()
        val eps = 0.5f
        if (vertical) it.bottom > o + eps && it.top < o + viewport() - eps
        else it.right > o + eps && it.left < o + viewport() - eps
    }

    private inner class Accessibility : ExploreByTouchHelper(this@ItemsView) {
        override fun getVirtualViewAt(x: Float, y: Float) = itemAt(x, y)?.let { items.indexOf(it) } ?: INVALID_ID

        override fun getVisibleVirtualViews(ids: MutableList<Int>) {
            items.forEachIndexed { i, item -> if (visible(item)) ids += i }
        }

        override fun onPopulateNodeForVirtualView(id: Int, node: AccessibilityNodeInfoCompat) {
            val item = items.getOrNull(id)
            if (item == null) {
                node.contentDescription = ""
                node.setBoundsInParent(Rect())
                return
            }
            node.text = item.label
            node.className = item.role
            val r = onScreen(item)
            // A half-shown item at the edge: only its shown part
            if (!item.fixed) {
                val o = origin()
                if (vertical) { r.top = r.top.coerceAtLeast(o); r.bottom = r.bottom.coerceAtMost(o + viewport()) }
                else { r.left = r.left.coerceAtLeast(o); r.right = r.right.coerceAtMost(o + viewport()) }
            }
            node.setBoundsInParent(Rect(r.left.roundToInt(), r.top.roundToInt(), r.right.roundToInt(), r.bottom.roundToInt()))
            item.checked?.let { node.isCheckable = true; node.isChecked = it }
            node.addAction(AccessibilityNodeInfoCompat.ACTION_CLICK)
            node.addAction(AccessibilityNodeInfoCompat.ACTION_LONG_CLICK)
        }

        override fun onPopulateEventForVirtualView(id: Int, event: AccessibilityEvent) {
            event.contentDescription = items.getOrNull(id)?.label ?: ""
        }

        /** TalkBack scrolls the items a screenful at a time: only the items in view are its nodes. */
        override fun onPopulateNodeForHost(node: AccessibilityNodeInfoCompat) {
            if (maxScroll() <= 0f) return
            node.isScrollable = true
            if (scroll > 1e-2f) node.addAction(AccessibilityNodeInfoCompat.ACTION_SCROLL_BACKWARD)
            if (scroll < maxScroll() - 1e-2f) node.addAction(AccessibilityNodeInfoCompat.ACTION_SCROLL_FORWARD)
        }

        override fun performAccessibilityAction(host: View, action: Int, args: Bundle?): Boolean {
            val by = when (action) {
                AccessibilityNodeInfoCompat.ACTION_SCROLL_FORWARD -> viewport()
                AccessibilityNodeInfoCompat.ACTION_SCROLL_BACKWARD -> -viewport()
                else -> return super.performAccessibilityAction(host, action, args)
            }
            val max = maxScroll()
            if (max <= 0f) return false
            val page = pageWidth()
            val next = if (page > 0f) {
                val dir = if (by > 0f) 1 else -1
                val maxPage = (max / page).roundToInt().coerceAtLeast(0)
                ((scroll / page).roundToInt() + dir).coerceIn(0, maxPage) * page
            } else scroll + by
            scrollTo(next)
            host.sendAccessibilityEvent(AccessibilityEvent.TYPE_VIEW_SCROLLED)
            return true
        }

        override fun onPerformActionForVirtualView(id: Int, action: Int, arguments: Bundle?): Boolean {
            val item = items.getOrNull(id) ?: return false
            return when (action) {
                AccessibilityNodeInfoCompat.ACTION_CLICK -> { onTap(item); true }
                AccessibilityNodeInfoCompat.ACTION_LONG_CLICK -> onLongPress(item)
                else -> false
            }
        }
    }
}

/**
 * Target scroll position for a paged [ItemsView] when a drag ends at [scroll] with [velocity] (positive = forward):
 * a fling faster than [minFling] advances or retreats one page in the fling direction; a slower release snaps to the
 * nearest whole page, clamped to `[0, maxScroll]` (#821).
 */
internal fun snapPageTarget(
    scroll: Float,
    velocity: Float,
    minFling: Float,
    pageWidth: Float,
    maxScroll: Float,
): Float {
    if (pageWidth <= 0f || maxScroll <= 0f) return scroll.coerceIn(0f, maxScroll.coerceAtLeast(0f))
    val maxPage = (maxScroll / pageWidth).roundToInt().coerceAtLeast(0)
    val clamped = scroll.coerceIn(0f, maxScroll)
    val ratio = clamped / pageWidth
    val targetPage = when {
        velocity > minFling -> floor(ratio + 1e-4f).toInt() + 1
        velocity < -minFling -> ceil(ratio - 1e-4f).toInt() - 1
        else -> ratio.roundToInt()
    }.coerceIn(0, maxPage)
    return (targetPage * pageWidth).coerceIn(0f, maxScroll)
}

/** Whether [scroll] in a paged [ItemsView] sits off a whole-page boundary and needs snapping (#821). */
internal fun needsPageSnap(scroll: Float, pageWidth: Float, maxScroll: Float): Boolean {
    if (pageWidth <= 0f || maxScroll <= 0f) return false
    val target = snapPageTarget(scroll, 0f, Float.MAX_VALUE, pageWidth, maxScroll)
    return abs(scroll - target) > 1e-2f
}
