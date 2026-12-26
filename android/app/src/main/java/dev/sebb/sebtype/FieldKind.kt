package dev.sebb.sebtype

import android.text.InputType
import android.view.inputmethod.EditorInfo
import dev.sebb.sebtype.core.NativeIme

/**
 * What a text field is, as the keyboard treats it (#30, #31).
 * Bitmask classification lives in Rust (`sebtype-ime-core::field_kind`, #923 Phase 4A).
 */
class FieldKind(
    val field: Int,
    val learns: Boolean,
    val pad: String?,
    val numberRow: Boolean,
    val enter: Enter,
    /** English's: plain (no suggestions or corrections, but e-mail domains) in URL and e-mail fields */
    val englishField: Int = field,
    /** Password, e-mail and URL fields where Chinese 9-key falls back to 26-key QWERTY (#739). */
    val plainLatin: Boolean = false,
) {
    /** What the enter key does and shows */
    enum class Enter { NEWLINE, GO, SEARCH, SEND, NEXT, PREVIOUS, DONE, CUSTOM }

    /** Shown as incognito in the bar: the field itself learns nothing. */
    val incognito get() = !learns

    companion object {
        private val PADS = arrayOf(null, "pin", "numpad", "date", "time", "datetime", "phone")

        fun of(info: EditorInfo?): FieldKind {
            val packed = NativeIme.classifyField(
                info?.inputType ?: InputType.TYPE_NULL,
                info?.imeOptions ?: 0,
                info?.actionLabel != null,
            )
            return FieldKind(
                field = (packed and 0xFL).toInt(),
                learns = ((packed ushr 4) and 1L) != 0L,
                pad = PADS[((packed ushr 5) and 0x7L).toInt()],
                numberRow = ((packed ushr 8) and 1L) != 0L,
                enter = Enter.entries[((packed ushr 9) and 0xFL).toInt()],
                englishField = ((packed ushr 13) and 0xFL).toInt(),
                plainLatin = ((packed ushr 17) and 1L) != 0L,
            )
        }
    }
}
