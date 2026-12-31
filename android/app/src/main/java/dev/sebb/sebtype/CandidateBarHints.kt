package dev.sebb.sebtype

import android.graphics.Canvas
import android.graphics.Paint

/** Indices always refer to the full list, even for the grid's suffix or reordered English slots. */
internal class CandidateDetails(val comments: List<String>, val learned: BooleanArray) {
    fun comment(i: Int) = comments.getOrNull(i).orEmpty()
    fun learned(i: Int) = learned.getOrNull(i) == true

    fun matchesPrefix(other: CandidateDetails, count: Int) = (0 until count).all {
        comment(it) == other.comment(it) && learned(it) == other.learned(it)
    }

    fun hasAny(count: Int) = hasAnyInRange(0, count)

    fun hasAnyInRange(from: Int, to: Int): Boolean {
        val start = from.coerceAtLeast(0)
        val end = to.coerceAtMost(maxOf(comments.size, learned.size))
        for (i in start until end) {
            if (comment(i).isNotEmpty() || learned(i)) return true
        }
        return false
    }

    fun withEmoji(at: Int, count: Int): CandidateDetails {
        if (at < 0) return this
        fun source(i: Int) = if (i < at) i else i - 1
        return CandidateDetails(
            List(count) { if (it == at) "" else comment(source(it)) },
            BooleanArray(count) { it != at && learned(source(it)) },
        )
    }
}

/** Offsets from the cell centre. Hints share a line with the dot, below the shifted rank-zero chip. */
internal class CandidateHint(
    val comment: String,
    val labelOffset: Float,
    val scale: Float,
    val commentX: Float,
    val dotX: Float?,
    val dotY: Float,
)

private const val MIN_HINT_SCALE = 0.75f

internal fun candidateHint(
    comment: String,
    learned: Boolean,
    width: Float,
    dp: Float,
    reserveHintBand: Boolean,
    measure: (String, Float) -> Float,
): CandidateHint? {
    val labelOffset = if (reserveHintBand) -6 * dp else 0f
    val dotY = if (reserveHintBand) 12 * dp else 16 * dp
    fun withoutComment(): CandidateHint? = when {
        learned -> CandidateHint("", labelOffset, 1f, 0f, 0f, dotY)
        reserveHintBand -> CandidateHint("", labelOffset, 1f, 0f, null, dotY)
        else -> null
    }

    val marker = if (learned) 7 * dp else 0f
    val room = width - 8 * dp - marker
    if (comment.isEmpty() || room <= 0f) return withoutComment()
    val measured = measure(comment, 1f)
    val scale = if (measured > room) maxOf(MIN_HINT_SCALE, room / measured) else 1f
    val shown = if (measured * MIN_HINT_SCALE > room) {
        ellipsizeTextToWidth(comment, room) { measure(it, MIN_HINT_SCALE) }
    } else comment
    if (shown.isEmpty()) return withoutComment()
    val drawnWidth = if (scale == 1f) measured else measure(shown, scale)
    val half = (drawnWidth + marker) / 2
    return CandidateHint(shown, -6 * dp, scale, -half, if (learned) half - 2 * dp else null, 12 * dp)
}

/** One renderer per view. Only layout measures strings, including when the pager appends cells. */
internal class CandidateHints(base: Paint, private val dp: Float) {
    private val text = Paint(base).apply {
        textSize = 10 * dp
        textAlign = Paint.Align.LEFT
        color = Picnic.MUTED
    }
    private val dot = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Picnic.BERRY }

    private val measure = { label: String, scale: Float ->
        text.textScaleX = scale
        text.measureText(label)
    }

    fun layout(details: CandidateDetails, index: Int, width: Float, reserveHintBand: Boolean) =
        candidateHint(details.comment(index), details.learned(index), width, dp, reserveHintBand, measure)

    fun draw(canvas: Canvas, hint: CandidateHint, cx: Float, cy: Float) {
        if (hint.comment.isNotEmpty()) {
            text.textScaleX = hint.scale
            canvas.drawText(hint.comment, cx + hint.commentX, cy + 15.5f * dp, text)
        }
        hint.dotX?.let { canvas.drawCircle(cx + it, cy + hint.dotY, 1.8f * dp, dot) }
    }
}
