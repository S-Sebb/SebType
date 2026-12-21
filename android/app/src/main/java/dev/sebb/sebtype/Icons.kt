package dev.sebb.sebtype

import android.graphics.Canvas
import android.graphics.DashPathEffect
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF

/** The keyboard's icons, drawn as square-cornered strokes on a 24-unit grid, so they suit the pixel look. */
object Icons {
    enum class Icon { SHIFT, SHIFT_ON, SHIFT_LOCKED, DELETE, ENTER, GLOBE, SEARCH, SEND, NEXT, PREVIOUS, DONE, EXPAND, COLLAPSE, INCOGNITO,
        MORE, EMOJI, UNDO, REDO, CLIPBOARD, MODES, SELECT_ALL, COPY, CUT, PASTE, PIN, CLOSE, RECENT,
        STANDARD, ONE_HANDED, SPLIT, FLOATING, SWAP, PLUS, MINUS, DRAG, SETTINGS, IMAGE }

    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        strokeJoin = Paint.Join.MITER
        strokeCap = Paint.Cap.SQUARE
    }

    // Immutable cached Path/RectF/DashPathEffect instances per icon so Skia's GPU path cache hits across frames
    // and draw() performs zero heap allocations.
    private val shiftPath by lazy {
        Path().apply {
            moveTo(12f, 4f); lineTo(20f, 12f); lineTo(15.5f, 12f); lineTo(15.5f, 19f)
            lineTo(8.5f, 19f); lineTo(8.5f, 12f); lineTo(4f, 12f); close()
        }
    }
    private val shiftOnPath by lazy {
        Path().apply {
            moveTo(12f, 4f); lineTo(19.5f, 11f); lineTo(15.5f, 11f); lineTo(15.5f, 15.5f)
            lineTo(8.5f, 15.5f); lineTo(8.5f, 11f); lineTo(4.5f, 11f); close()
        }
    }
    private val deletePath by lazy {
        Path().apply {
            moveTo(8f, 5f); lineTo(21f, 5f); lineTo(21f, 19f); lineTo(8f, 19f); lineTo(2.5f, 12f); close()
        }
    }
    private val enterPath by lazy {
        Path().apply {
            moveTo(19.5f, 8.5f); lineTo(19.5f, 13.5f); lineTo(4.5f, 13.5f)
            moveTo(8.5f, 9.5f); lineTo(4.5f, 13.5f); lineTo(8.5f, 17.5f)
        }
    }
    private val imageHillPath by lazy {
        Path().apply {
            moveTo(3.5f, 16.5f); lineTo(9f, 11f); lineTo(14f, 16f); lineTo(16f, 14f); lineTo(20.5f, 18f)
        }
    }
    private val sendPath by lazy {
        Path().apply {
            moveTo(3.5f, 4f); lineTo(21f, 12f); lineTo(3.5f, 20f); lineTo(6.5f, 12f); close()
        }
    }
    private val nextPath by lazy {
        Path().apply {
            moveTo(13f, 6f); lineTo(19f, 12f); lineTo(13f, 18f)
        }
    }
    private val donePath by lazy {
        Path().apply {
            moveTo(4f, 12.5f); lineTo(9.5f, 18f); lineTo(20f, 6.5f)
        }
    }
    private val expandPath by lazy {
        Path().apply {
            moveTo(5f, 9f); lineTo(12f, 16f); lineTo(19f, 9f)
        }
    }
    private val incognitoHatPath by lazy {
        Path().apply {
            moveTo(6f, 10f); lineTo(8f, 3.5f); lineTo(16f, 3.5f); lineTo(18f, 10f); close()
        }
    }
    private val emojiSmilePath by lazy {
        Path().apply {
            moveTo(8f, 14f); quadTo(12f, 18f, 16f, 14f)
        }
    }
    private val undoPath by lazy {
        Path().apply {
            moveTo(9f, 5f); lineTo(5f, 9f); lineTo(9f, 13f)
            moveTo(5f, 9f); lineTo(14f, 9f); quadTo(19f, 9f, 19f, 14f); lineTo(19f, 19f)
        }
    }
    private val copyPath by lazy {
        Path().apply {
            moveTo(5f, 17f); lineTo(5f, 4f); lineTo(16f, 4f)
        }
    }
    private val pinPath by lazy {
        Path().apply {
            moveTo(9f, 3.5f); lineTo(15f, 3.5f); lineTo(14f, 10f); lineTo(17.5f, 14f)
            lineTo(6.5f, 14f); lineTo(10f, 10f); close()
        }
    }
    private val recentHandPath by lazy {
        Path().apply {
            moveTo(12f, 6.5f); lineTo(12f, 12f); lineTo(16f, 14.5f)
        }
    }
    private val swapArrowsPath by lazy {
        Path().apply {
            moveTo(15f, 5f); lineTo(19f, 9f); lineTo(15f, 13f)
            moveTo(9f, 11f); lineTo(5f, 15f); lineTo(9f, 19f)
        }
    }
    private val globeOval by lazy { RectF(8f, 3f, 16f, 21f) }
    private val imageFrame by lazy { RectF(3.5f, 5f, 20.5f, 19f) }
    private val selectAllDash by lazy { DashPathEffect(floatArrayOf(2f, 2f), 0f) }

    /** Draws [icon] centred at ([x], [y]), [size] pixels across. */
    fun draw(canvas: Canvas, icon: Icon, x: Float, y: Float, size: Float, color: Int) {
        val u = size / 24f
        canvas.save()
        canvas.translate(x - 12 * u, y - 12 * u)
        canvas.scale(u, u)
        paint.color = color
        paint.strokeWidth = 1.6f
        paint.style = Paint.Style.STROKE
        when (icon) {
            Icon.SHIFT -> canvas.drawPath(shiftPath, paint)
            // On for one capital: a shorter arrow over a bar. Locked: the arrow filled.
            Icon.SHIFT_ON, Icon.SHIFT_LOCKED -> {
                if (icon == Icon.SHIFT_LOCKED) paint.style = Paint.Style.FILL_AND_STROKE
                canvas.drawPath(shiftOnPath, paint)
                canvas.drawLine(8.5f, 19f, 15.5f, 19f, paint)
            }
            Icon.DELETE -> {
                canvas.drawPath(deletePath, paint)
                canvas.drawLine(11.5f, 9f, 17.5f, 15f, paint)
                canvas.drawLine(17.5f, 9f, 11.5f, 15f, paint)
            }
            Icon.ENTER -> canvas.drawPath(enterPath, paint)
            Icon.GLOBE -> {
                canvas.drawCircle(12f, 12f, 9f, paint)
                canvas.drawOval(globeOval, paint)
                canvas.drawLine(3f, 12f, 21f, 12f, paint)
            }
            // A picture: a frame with a hill and the sun
            Icon.IMAGE -> {
                canvas.drawRoundRect(imageFrame, 2f, 2f, paint)
                canvas.drawPath(imageHillPath, paint)
                canvas.drawCircle(15.5f, 9.5f, 1.6f, paint)
            }
            Icon.SEARCH -> {
                canvas.drawCircle(10f, 10f, 6f, paint)
                canvas.drawLine(14.5f, 14.5f, 20f, 20f, paint)
            }
            Icon.SEND -> {
                canvas.drawPath(sendPath, paint)
                canvas.drawLine(6.5f, 12f, 13f, 12f, paint)
            }
            Icon.NEXT, Icon.PREVIOUS -> {
                if (icon == Icon.PREVIOUS) canvas.scale(-1f, 1f, 12f, 12f)
                canvas.drawLine(4f, 12f, 19f, 12f, paint)
                canvas.drawPath(nextPath, paint)
            }
            Icon.DONE -> canvas.drawPath(donePath, paint)
            Icon.EXPAND, Icon.COLLAPSE -> {
                if (icon == Icon.COLLAPSE) canvas.scale(1f, -1f, 12f, 12f)
                canvas.drawPath(expandPath, paint)
            }
            Icon.INCOGNITO -> {
                // A hat over a pair of round glasses
                paint.style = Paint.Style.FILL
                canvas.drawPath(incognitoHatPath, paint)
                canvas.drawRect(2f, 10f, 22f, 12f, paint)
                paint.style = Paint.Style.STROKE
                canvas.drawCircle(7.5f, 17f, 3.2f, paint)
                canvas.drawCircle(16.5f, 17f, 3.2f, paint)
                canvas.drawLine(10.7f, 17f, 13.3f, 17f, paint)
            }
            Icon.MORE -> {
                paint.style = Paint.Style.FILL
                canvas.drawCircle(6f, 12f, 1.6f, paint)
                canvas.drawCircle(12f, 12f, 1.6f, paint)
                canvas.drawCircle(18f, 12f, 1.6f, paint)
            }
            Icon.EMOJI -> {
                canvas.drawCircle(12f, 12f, 9f, paint)
                canvas.drawPath(emojiSmilePath, paint)
                paint.style = Paint.Style.FILL
                canvas.drawCircle(9f, 9.5f, 1.2f, paint)
                canvas.drawCircle(15f, 9.5f, 1.2f, paint)
            }
            Icon.UNDO, Icon.REDO -> {
                if (icon == Icon.REDO) canvas.scale(-1f, 1f, 12f, 12f)
                canvas.drawPath(undoPath, paint)
            }
            Icon.CLIPBOARD, Icon.PASTE -> {
                canvas.drawRect(5f, 5f, 19f, 21f, paint)
                canvas.drawRect(9f, 3f, 15f, 7f, paint)
                if (icon == Icon.CLIPBOARD) {
                    canvas.drawLine(8.5f, 11f, 15.5f, 11f, paint)
                    canvas.drawLine(8.5f, 14f, 15.5f, 14f, paint)
                    canvas.drawLine(8.5f, 17f, 15.5f, 17f, paint)
                }
            }
            Icon.MODES -> {
                canvas.drawRect(2.5f, 6f, 21.5f, 18f, paint)
                canvas.drawLine(6f, 10f, 6.5f, 10f, paint)
                canvas.drawLine(9.5f, 10f, 10f, 10f, paint)
                canvas.drawLine(13f, 10f, 13.5f, 10f, paint)
                canvas.drawLine(7f, 14.5f, 17f, 14.5f, paint)
                canvas.drawCircle(18f, 10f, 1.6f, paint)
            }
            Icon.SELECT_ALL -> {
                paint.pathEffect = selectAllDash
                canvas.drawRect(4f, 4f, 20f, 20f, paint)
                paint.pathEffect = null
                canvas.drawRect(8f, 8f, 16f, 16f, paint)
            }
            Icon.COPY -> {
                canvas.drawRect(8f, 8f, 20f, 21f, paint)
                canvas.drawPath(copyPath, paint)
            }
            Icon.CUT -> {
                canvas.drawCircle(7f, 17f, 3f, paint)
                canvas.drawCircle(17f, 17f, 3f, paint)
                canvas.drawLine(9f, 15f, 17f, 3f, paint)
                canvas.drawLine(15f, 15f, 7f, 3f, paint)
            }
            Icon.PIN -> {
                canvas.drawPath(pinPath, paint)
                canvas.drawLine(12f, 14f, 12f, 21f, paint)
            }
            Icon.CLOSE -> {
                canvas.drawLine(6f, 6f, 18f, 18f, paint)
                canvas.drawLine(18f, 6f, 6f, 18f, paint)
            }
            Icon.RECENT -> {
                canvas.drawCircle(12f, 12f, 9f, paint)
                canvas.drawPath(recentHandPath, paint)
            }
            // The modes: the keys' outline in the frame of the keyboard's space
            Icon.STANDARD, Icon.ONE_HANDED, Icon.SPLIT, Icon.FLOATING -> {
                canvas.drawRect(2.5f, 4f, 21.5f, 20f, paint)
                paint.style = Paint.Style.FILL
                when (icon) {
                    Icon.STANDARD -> canvas.drawRect(4.5f, 10f, 19.5f, 18f, paint)
                    Icon.ONE_HANDED -> canvas.drawRect(4.5f, 10f, 14.5f, 18f, paint)
                    Icon.SPLIT -> { canvas.drawRect(4.5f, 10f, 10f, 18f, paint); canvas.drawRect(14f, 10f, 19.5f, 18f, paint) }
                    else -> canvas.drawRect(7f, 8f, 17f, 14f, paint)
                }
            }
            Icon.SWAP -> {
                canvas.drawLine(4f, 9f, 19f, 9f, paint)
                canvas.drawLine(5f, 15f, 20f, 15f, paint)
                canvas.drawPath(swapArrowsPath, paint)
            }
            Icon.PLUS, Icon.MINUS -> {
                canvas.drawLine(5f, 12f, 19f, 12f, paint)
                if (icon == Icon.PLUS) canvas.drawLine(12f, 5f, 12f, 19f, paint)
            }
            Icon.DRAG -> {
                canvas.drawLine(5f, 9f, 19f, 9f, paint)
                canvas.drawLine(5f, 15f, 19f, 15f, paint)
            }
            // A cog: a ring with eight square teeth
            Icon.SETTINGS -> {
                canvas.drawCircle(12f, 12f, 3f, paint)
                canvas.drawCircle(12f, 12f, 7f, paint)
                for (i in 0 until 8) {
                    canvas.save(); canvas.rotate(i * 45f, 12f, 12f)
                    canvas.drawRect(10.5f, 2.5f, 13.5f, 5f, paint)
                    canvas.restore()
                }
            }
        }
        canvas.restore()
    }
}
