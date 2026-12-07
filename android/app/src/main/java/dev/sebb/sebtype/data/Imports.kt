package dev.sebb.sebtype.data

import org.json.JSONException

/**
 * What Settings › Sync & backup › Import takes (#11, #34), told apart by the file's first bytes: a settings
 * backup, or the PCs' personal data, each for one language.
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
        // A file's first lines are enough to tell its kind; what is read for that stays small.
        private const val HEAD_BYTES = 64 * 1024
        private const val WORDS_MAX_BYTES = 4 * 1024 * 1024
        /** As much of a file as [of] needs: more is a file too big for a word list. */
        const val HEAD_MAX = WORDS_MAX_BYTES

        fun of(bytes: ByteArray): Import? {
            if (bytes.size >= 4 && bytes[0] == 'P'.code.toByte() && bytes[1] == 'K'.code.toByte()) return Backup
            val head = bytes.copyOf(minOf(bytes.size, HEAD_BYTES))
            val cut = bytes.size > HEAD_BYTES
            val lines = lines(head, cut)
            val jaLines = japaneseLines(head, cut)
            return when {
                rimeLearnedWords(lines) -> RimeLearnedWords
                rimeWordList(lines) -> RimeWordList
                japaneseHeader(jaLines) || japaneseUserDict(jaLines) -> MozcDictionary
                else -> englishWords(bytes)?.let { EnglishWords(it) }
            }
        }

        /** The lines of [bytes] decoded as UTF-8, without one cut off at its end. */
        private fun lines(bytes: ByteArray, cut: Boolean): List<String> {
            val lines = String(bytes, Charsets.UTF_8).removePrefix("\uFEFF").lines()
            return if (cut) lines.dropLast(1) else lines
        }

        /** The lines of [bytes] decoded with UTF-8 / UTF-16 / Shift-JIS auto-detection for Japanese dictionaries. */
        private fun japaneseLines(bytes: ByteArray, cut: Boolean): List<String> {
            val lines = JapaneseData.decodeUserDictText(bytes, truncated = cut).removePrefix("\uFEFF").lines().map { it.trimEnd('\r') }
            return if (cut) lines.dropLast(1) else lines
        }

        /** SebType (`zh_learned.tsv`) or Rime (`rime_ice.userdb.txt`) Chinese learned words */
        private fun rimeLearnedWords(lines: List<String>) =
            lines.firstOrNull()?.trimEnd() == "# SebType zh_learned 1" ||
                (lines.firstOrNull()?.trimEnd() == "# Rime user dictionary" &&
                    lines.takeWhile { it.startsWith("#") }.any { it.trimEnd() == "#@/db_name\trime_ice" })

        /** A Rime word list (`*.dict.yaml`) with a name, version, and pinyin code column in its header */
        private fun rimeWordList(lines: List<String>): Boolean {
            val end = lines.indexOfFirst { it.trimEnd() == "..." }.takeIf { it >= 0 } ?: return false
            val header = lines.take(end).map { it.trimEnd() }
            fun value(key: String) = header.firstOrNull { it.startsWith("$key:") }?.substringAfter(':')?.trim()?.trim('"', '\'')
            if (value("name").isNullOrEmpty() || value("version") == null) return false
            val columns = RimeMigration.parseYamlColumns(header)
            return columns == null || ("text" in columns && "code" in columns)
        }

        /** MS-IME (`!Microsoft IME Dictionary Tool`) or ATOK (`!!ATOK_TANGO_TEXT_HEADER_...`) header */
        private fun japaneseHeader(lines: List<String>): Boolean {
            val first = lines.firstOrNull() ?: return false
            return first.startsWith("!Microsoft IME Dictionary Tool") || first.startsWith("!!ATOK_TANGO_TEXT_HEADER")
        }

        private fun isKana(c: Char) = Character.UnicodeBlock.of(c).let {
            it == Character.UnicodeBlock.HIRAGANA || it == Character.UnicodeBlock.KATAKANA
        } || c in "ー・"

        /** Mozc/SebType TSV (`reading<TAB>word<TAB>pos`) or Kotoeri CSV (`"reading","word","pos"`) without header. */
        private fun japaneseUserDict(lines: List<String>): Boolean {
            val entries = lines.filter { it.isNotBlank() && !it.startsWith("#") && !it.startsWith("!") && !it.startsWith("//") }
                .take(20).ifEmpty { return false }
            return entries.all { line ->
                val f = when {
                    '\t' in line -> line.split('\t')
                    ',' in line -> JapaneseData.parseCsvLine(line)
                    else -> return@all false
                }
                val reading = f.getOrNull(0)?.trim().orEmpty()
                val word = f.getOrNull(1)?.trim().orEmpty()
                f.size >= 3 && reading.isNotEmpty() && reading.all(::isKana) && word.isNotEmpty()
            }
        }

        /** A personal dictionary (`userdictionary.json` of today's backups), English words only. */
        private fun englishWords(bytes: ByteArray): List<PersonalWord>? {
            if (bytes.size >= WORDS_MAX_BYTES) return null
            val text = String(bytes, Charsets.UTF_8).removePrefix("\uFEFF").trim()
            if (!text.startsWith("[")) return null
            return try {
                PersonalWord.list(text).filter { !it.japanese }.ifEmpty { null }
            } catch (_: JSONException) {
                null
            }
        }
    }
}
