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

internal fun candidateHint(comment: String, learned: Boolean, width: Float, dp: Float, measured: Float): CandidateHint? {
    if (comment.isEmpty()) return if (learned) CandidateHint("", 0f, 1f, 0f, 0f, 16 * dp) else null
    val marker = if (learned) 7 * dp else 0f
    val room = (width - 8 * dp - marker).coerceAtLeast(0f)
    val scale = if (measured > room) room / measured else 1f
    val half = (measured * scale + marker) / 2
    return CandidateHint(comment, -6 * dp, scale, -half, if (learned) half - 2 * dp else null, 12 * dp)
}

/** One renderer per view. Only layout measures strings, including when the pager appends cells. */
internal class CandidateHints(base: Paint, private val dp: Float) {
    private val text = Paint(base).apply {
        textSize = 10 * dp
        textAlign = Paint.Align.LEFT
        color = Picnic.MUTED
    }
    private val dot = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Picnic.BERRY }

    fun layout(details: CandidateDetails, index: Int, width: Float): CandidateHint? {
        val comment = details.comment(index)
        text.textScaleX = 1f
        val measured = if (comment.isEmpty()) 0f else text.measureText(comment)
        return candidateHint(comment, details.learned(index), width, dp, measured)
    }

    fun draw(canvas: Canvas, hint: CandidateHint, cx: Float, cy: Float) {
        if (hint.comment.isNotEmpty()) {
            text.textScaleX = hint.scale
            canvas.drawText(hint.comment, cx + hint.commentX, cy + 15.5f * dp, text)
        }
        hint.dotX?.let { canvas.drawCircle(cx + it, cy + hint.dotY, 1.8f * dp, dot) }
    }
}
