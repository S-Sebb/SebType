package dev.sebb.sebtype.data

import dev.sebb.sebtype.core.NativeClient
import org.json.JSONObject

/**
 * Thin Kotlin shim over Rust `sebtype-client::import::detect_import` (`NativeClient`) for
 * Settings › Sync & backup › Import (#11, #34, #923 Phase 3A).
 */
sealed interface Import {
    /** The language the file is for: zh, ja or en, shown as the import screen's row. */
    val language: String

    data object Backup : Import { override val language = "" }
    data object RimeWordList : Import { override val language = "zh" }
    data object RimeLearnedWords : Import { override val language = "zh" }
    data object MozcDictionary : Import { override val language = "ja" }
    data class EnglishWords(val words: List<PersonalWord>) : Import { override val language = "en" }

    companion object {
        private const val HEAD_BYTES = 64 * 1024
        const val HEAD_MAX = 4 * 1024 * 1024

        fun of(bytes: ByteArray): Import? {
            val head = if (bytes.size > HEAD_BYTES) bytes.copyOf(HEAD_BYTES) else bytes
            val cut = bytes.size > HEAD_BYTES
            val fallbackJa = if (NativeClient.jaDecodeUserDictUnicode(head, cut) == null) {
                JapaneseData.decodeShiftJis(head)
            } else {
                null
            }
            val json = NativeClient.detectImport(bytes, fallbackJa) ?: return null
            val o = JSONObject(json)
            return when (o.getString("kind")) {
                "backup" -> Backup
                "rime_word_list" -> RimeWordList
                "rime_learned_words" -> RimeLearnedWords
                "mozc_dictionary" -> MozcDictionary
                "english_words" -> EnglishWords(PersonalWord.decodeArray(o.getJSONArray("words")))
                else -> null
            }
        }
    }
}
