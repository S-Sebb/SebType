package dev.sebb.sebtype.data

import dev.sebb.sebtype.core.ChineseWordSync
import dev.sebb.sebtype.sync.MozcLearnedSync
import java.io.File
import java.nio.ByteBuffer
import java.nio.charset.Charset
import java.nio.charset.CodingErrorAction

/** One entry in SebType's native Japanese user dictionaries (`ja_my_words.tsv` or `ja_imported/`). */
data class JapaneseUserWord(
    val reading: String,
    val surface: String,
    val pos: Int = MozcPos.NOUN,
    val comment: String = "",
)

/** One learned Japanese conversion entry (`ja_learned.tsv` / `ja_learned.wal`, matching `core/src/ja_store.h`). */
data class JaLearnedEntry(
    val reading: String,
    val surface: String,
    val commits: Int,
    val lastTime: Long,
    val deleted: Boolean = false,
)

/** Per-device watermarks written by `JaStore::forget()` in `ja_learned.forgotten`. */
data class JaForgottenState(
    val here: Long = 0L,
    val devices: Map<String, Long> = emptyMap(),
)

/**
 * Pure-Kotlin helpers for SebType's native Japanese engine (`KanaKanjiEngine`, `core/src/ja_store.cpp`, #565):
 * decoding and parsing Mozc / MS-IME / ATOK / Kotoeri user dictionaries, syncing `ja_my_words.tsv` and
 * `ja_imported/`, and reading/formatting `ja_learned.tsv` & v0.3.x-compatible `mozc_learned.txt` for sync.
 */
object JapaneseData {
    const val MY_WORDS = "ja_my_words.tsv"
    const val IMPORTED_DIR = "ja_imported"
    const val MIGRATED_IMPORTED = "mozc_migrated.tsv"
    const val LEARNED = "ja_learned.tsv"
    const val LEARNED_WAL = "ja_learned.wal"
    const val LEARNED_FORGOTTEN = "ja_learned.forgotten"
    const val LEARNED_SYNC_DIR = "ja_learned"
    const val LEGACY_LEARNED_SYNC_DIR = "mozc_learned"
    const val MIGRATED_STAMP = "ja_migrated.stamp"
    const val LEARNED_HEADER = "# SebType ja_learned 1\n"
    const val MOZC_LEARNED_HEADER = "# SebType mozc_learned 1\n"

    private fun sanitizeField(s: String): String = buildString(s.length) {
        for (c in s) if (c != '\t' && c != '\r' && c != '\n') append(c)
    }

    /** Normalizes full-width katakana (`ァ`..`ヶ`) to hiragana (`ぁ`..`ゖ`), matching `core/src/ja_internal.h`. */
    fun katakanaToHiragana(s: String): String = buildString(s.length) {
        for (c in s) {
            if (c in '\u30A1'..'\u30F6') append((c.code - 0x60).toChar()) else append(c)
        }
    }

    /**
     * Decodes a user dictionary file in UTF-8 (with or without BOM), UTF-16 LE/BE (with BOM or BOM-less
     * heuristic), or Shift-JIS / CP932 (common for MS-IME and ATOK exports).
     */
    fun decodeUserDictText(raw: ByteArray): String {
        if (raw.isEmpty()) return ""
        // 1. UTF-8 BOM
        if (raw.size >= 3 && raw[0] == 0xEF.toByte() && raw[1] == 0xBB.toByte() && raw[2] == 0xBF.toByte()) {
            return String(raw, 3, raw.size - 3, Charsets.UTF_8)
        }
        // 2. UTF-16 LE BOM
        if (raw.size >= 2 && raw[0] == 0xFF.toByte() && raw[1] == 0xFE.toByte()) {
            return String(raw, 2, raw.size - 2, Charsets.UTF_16LE)
        }
        // 3. UTF-16 BE BOM
        if (raw.size >= 2 && raw[0] == 0xFE.toByte() && raw[1] == 0xFF.toByte()) {
            return String(raw, 2, raw.size - 2, Charsets.UTF_16BE)
        }
        // 4. BOM-less UTF-16 heuristic (null bytes on odd or even indices in the first 256 bytes)
        val probe = minOf(raw.size, 256)
        var oddNulls = 0
        var evenNulls = 0
        for (i in 0 until probe) {
            if (raw[i] == 0.toByte()) {
                if ((i and 1) == 1) oddNulls++ else evenNulls++
            }
        }
        if (oddNulls >= 4 && evenNulls == 0) return String(raw, Charsets.UTF_16LE)
        if (evenNulls >= 4 && oddNulls == 0) return String(raw, Charsets.UTF_16BE)
        // 5. Strict UTF-8 check
        val utf8 = runCatching {
            Charsets.UTF_8.newDecoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT)
                .decode(ByteBuffer.wrap(raw))
                .toString()
        }.getOrNull()
        if (utf8 != null) return utf8
        // 6. Legacy Shift-JIS / CP932 (MS-IME / ATOK exports)
        val sjis = runCatching { Charset.forName("MS932") }.getOrElse {
            runCatching { Charset.forName("Shift_JIS") }.getOrDefault(Charsets.UTF_8)
        }
        return String(raw, sjis)
    }

    /** Parses one RFC-4180 CSV line (used for Kotoeri / macOS text dictionaries: `"reading","surface","pos"`). */
    internal fun parseCsvLine(line: String): List<String> {
        val fields = ArrayList<String>()
        var i = 0
        while (i < line.length) {
            val sb = StringBuilder()
            if (line[i] == '"') {
                i++
                while (i < line.length) {
                    if (line[i] == '"') {
                        if (i + 1 < line.length && line[i + 1] == '"') {
                            sb.append('"')
                            i += 2
                        } else {
                            i++
                            break
                        }
                    } else {
                        sb.append(line[i++])
                    }
                }
                while (i < line.length && line[i] != ',') i++
                if (i < line.length && line[i] == ',') i++
            } else {
                val comma = line.indexOf(',', i)
                if (comma < 0) {
                    sb.append(line, i, line.length)
                    i = line.length
                } else {
                    sb.append(line, i, comma)
                    i = comma + 1
                }
            }
            fields += sb.toString()
        }
        return fields
    }

    /**
     * Parses Mozc, MS-IME, ATOK, Kotoeri, or SebType user dictionary text into normalized [JapaneseUserWord] entries.
     */
    fun parseUserDictText(raw: ByteArray): List<JapaneseUserWord> = parseUserDictText(decodeUserDictText(raw))

    fun parseUserDictText(text: String): List<JapaneseUserWord> {
        val out = ArrayList<JapaneseUserWord>()
        for (rawLine in text.removePrefix("\uFEFF").lineSequence()) {
            val line = rawLine.trimEnd('\r')
            if (line.isBlank()) continue
            if (line.startsWith("#") || line.startsWith("!") || line.startsWith("//")) continue
            val cols: List<String> = when {
                '\t' in line -> line.split('\t')
                ',' in line -> parseCsvLine(line)
                else -> continue
            }
            if (cols.size < 2) continue
            val reading = katakanaToHiragana(sanitizeField(cols[0].trim()))
            val surface = sanitizeField(cols[1].trim())
            if (reading.isEmpty() || surface.isEmpty()) continue
            val posStr = cols.getOrElse(2) { "" }.trim()
            val comment = sanitizeField(cols.getOrElse(3) { "" }.trim())
            out += JapaneseUserWord(reading, surface, MozcPos.of(posStr), comment)
        }
        return out
    }

    /** Formats entries as clean UTF-8 TSV readable by `core/src/ja_store.cpp` (`reading<TAB>surface<TAB>pos[<TAB>comment]`). */
    fun formatUserWordsTsv(words: List<JapaneseUserWord>): String = buildString {
        for (w in words) {
            val reading = katakanaToHiragana(sanitizeField(w.reading))
            val surface = sanitizeField(w.surface)
            if (reading.isEmpty() || surface.isEmpty()) continue
            append(reading).append('\t').append(surface).append('\t').append(MozcPos.name(w.pos))
            val comment = sanitizeField(w.comment)
            if (comment.isNotEmpty()) append('\t').append(comment)
            append('\n')
        }
    }

    /**
     * Syncs Android's Japanese [personalWords] into `jaDir/ja_my_words.tsv` and parsed files from [importedDir]
     * (`filesDir/ja-dictionaries/`) into `jaDir/ja_imported/`. Returns true if any file on disk changed.
     *
     * When [starting] is true on an unmigrated install (`ja_migrated.stamp` absent) and [personalWords] has no
     * Japanese entries yet, `ja_my_words.tsv` is left absent so `JaStore::migrateFromLegacyMozc()` can still
     * migrate any legacy `"SebType"` dictionary entries from `.mozc/user_dictionary.db`.
     */
    fun syncUserWordsFiles(
        jaDir: File,
        personalWords: List<PersonalWord>,
        importedDir: File,
        starting: Boolean = false,
    ): Boolean {
        jaDir.mkdirs()
        var changed = false

        val myWords = personalWords
            .filter { it.japanese && it.reading.isNotBlank() && it.word.isNotBlank() }
            .map { JapaneseUserWord(katakanaToHiragana(it.reading), it.word, it.pos) }
        val myFile = File(jaDir, MY_WORDS)
        val migrated = File(jaDir, MIGRATED_STAMP).isFile
        if (myWords.isNotEmpty() || myFile.isFile || migrated || !starting) {
            val myBytes = formatUserWordsTsv(myWords).toByteArray(Charsets.UTF_8)
            if (!myFile.isFile || !myFile.readBytes().contentEquals(myBytes)) {
                ChineseWordSync.replace(myFile, myBytes)
                changed = true
            }
        }

        val sources = importedDir.listFiles().orEmpty().filter { it.isFile }.sortedBy { it.name }
        val dstDir = File(jaDir, IMPORTED_DIR)
        val expected = LinkedHashSet<String>()
        if (sources.isNotEmpty()) {
            dstDir.mkdirs()
            for (src in sources) {
                val parsed = parseUserDictText(src.readBytes())
                if (parsed.isEmpty()) continue
                val baseName = src.name.replace('/', '_')
                val dstName = if (baseName.endsWith(".tsv", ignoreCase = true)) baseName else "$baseName.tsv"
                expected += dstName
                val dstFile = File(dstDir, dstName)
                val bytes = formatUserWordsTsv(parsed).toByteArray(Charsets.UTF_8)
                if (!dstFile.isFile || !dstFile.readBytes().contentEquals(bytes)) {
                    ChineseWordSync.replace(dstFile, bytes)
                    changed = true
                }
            }
        }
        if (dstDir.isDirectory) {
            for (existing in dstDir.listFiles().orEmpty()) {
                if (!existing.isFile) continue
                if (existing.name in expected) continue
                // Preserve mozc_migrated.tsv when ja-dictionaries/ has no source files (e.g. legacy backup).
                if (existing.name == MIGRATED_IMPORTED && sources.isEmpty()) continue
                if (existing.delete()) changed = true
            }
        }
        return changed
    }

    /** Parses `ja_learned.tsv` or `ja_learned.wal` (matching `JaStore::parseLearnedTsv`). */
    fun parseLearnedTsv(text: String): List<JaLearnedEntry> {
        val out = ArrayList<JaLearnedEntry>()
        for (rawLine in text.removePrefix("\uFEFF").lineSequence()) {
            val line = rawLine.trimEnd('\r')
            if (line.isEmpty() || line.startsWith("#")) continue
            val cols = line.split('\t')
            if (cols.size < 4) continue
            val reading = cols[0]
            val surface = cols[1]
            val commits = cols[2].toIntOrNull() ?: continue
            val lastTime = cols[3].toLongOrNull() ?: continue
            if (reading.isEmpty() || surface.isEmpty()) continue
            val deleted = cols.size >= 5 && (cols[4] == "1" || cols[4] == "true")
            out += JaLearnedEntry(reading, surface, commits, lastTime, deleted)
        }
        return out
    }

    /** Parses v0.3.x `mozc_learned.txt` (matching `JaStore::parseMozcLearnedTxt`). */
    fun parseMozcLearnedTxt(text: String): List<JaLearnedEntry> {
        val out = ArrayList<JaLearnedEntry>()
        if (!text.startsWith(MOZC_LEARNED_HEADER)) return out
        var pos = MOZC_LEARNED_HEADER.length
        while (pos < text.length) {
            val nl = text.indexOf('\n', pos)
            if (nl < 0) break // incomplete trailing line ignored (matches core/src/ja_store.cpp)
            val line = text.substring(pos, nl).trimEnd('\r')
            pos = nl + 1
            val cols = line.split('\t')
            if (cols.size != 3 || cols[0].isEmpty() || cols[1].isEmpty()) continue
            val t = cols[2].toLongOrNull() ?: continue
            out += JaLearnedEntry(cols[0], cols[1], 1, t, deleted = false)
        }
        return out
    }

    /** Formats entries as deterministic `ja_learned.tsv` (`# SebType ja_learned 1\n`). */
    fun formatLearnedTsv(entries: List<JaLearnedEntry>): String = buildString {
        append(LEARNED_HEADER)
        val sorted = entries.sortedWith(compareBy({ it.reading }, { it.surface }))
        for (e in sorted) {
            append(sanitizeField(e.reading)).append('\t')
                .append(sanitizeField(e.surface)).append('\t')
                .append(e.commits).append('\t')
                .append(e.lastTime).append('\t')
                .append(if (e.deleted) '1' else '0').append('\n')
        }
    }

    /**
     * Formats non-deleted entries as deterministic v0.3.x `mozc_learned.txt` (`# SebType mozc_learned 1\n`)
     * so v0.3.x peers still running Mozc receive Android's newly learned Japanese conversions.
     */
    fun formatMozcLearnedTxt(entries: List<JaLearnedEntry>): String = buildString {
        append(MOZC_LEARNED_HEADER)
        val live = entries.filter { !it.deleted }.sortedWith(compareBy({ it.reading }, { it.surface }))
        for (e in live) {
            append(sanitizeField(e.reading)).append('\t')
                .append(sanitizeField(e.surface)).append('\t')
                .append(e.lastTime).append('\n')
        }
    }

    /** Parses `ja_learned.forgotten` or `mozc_learned.forgotten` (matching `JaStore::parseForgotten`). */
    fun parseForgotten(text: String): JaForgottenState {
        var here = 0L
        val devices = LinkedHashMap<String, Long>()
        var first = true
        for (rawLine in text.lineSequence()) {
            val line = rawLine.trimEnd('\r')
            if (first) {
                first = false
                line.toLongOrNull()?.let { here = it }
            } else {
                val tab = line.indexOf('\t')
                if (tab > 0) {
                    val t = line.substring(tab + 1).toLongOrNull()
                    if (t != null) devices[line.substring(0, tab)] = t
                }
            }
        }
        return JaForgottenState(here, devices)
    }

    /**
     * Reads this device's own Japanese learned entries from [jaDir] (`ja_learned.tsv` + any uncompacted
     * `ja_learned.wal`, filtered by `ja_learned.forgotten`). If [jaDir] has not yet been migrated or written
     * and [legacyMozcDir] still holds a v0.3.x `mozc_learned.txt`, falls back to reading that so a sync before
     * first Japanese use never overwrites the server's record with an empty file.
     */
    fun readOwnLearned(jaDir: File, legacyMozcDir: File? = null): List<JaLearnedEntry> {
        val learnedFile = File(jaDir, LEARNED)
        val walFile = File(jaDir, LEARNED_WAL)
        val forgottenFile = File(jaDir, LEARNED_FORGOTTEN)
        val hasNative = File(jaDir, MIGRATED_STAMP).isFile || learnedFile.isFile || walFile.isFile || forgottenFile.isFile

        if (!hasNative && legacyMozcDir != null) {
            val legacyFile = File(legacyMozcDir, MozcLearnedSync.FILE)
            if (legacyFile.isFile) {
                val legacyForgotten = File(legacyMozcDir, "mozc_learned.forgotten")
                    .takeIf { it.isFile }?.readText()?.let(::parseForgotten) ?: JaForgottenState()
                val merged = LinkedHashMap<Pair<String, String>, JaLearnedEntry>()
                for (e in parseMozcLearnedTxt(legacyFile.readText())) {
                    if (legacyForgotten.here > 0L && e.lastTime <= legacyForgotten.here) continue
                    val key = e.reading to e.surface
                    val prev = merged[key]
                    merged[key] = if (prev == null) e else prev.copy(
                        commits = prev.commits + e.commits,
                        lastTime = maxOf(prev.lastTime, e.lastTime),
                    )
                }
                return merged.values.sortedWith(compareBy({ it.reading }, { it.surface }))
            }
        }

        val forgotten = forgottenFile.takeIf { it.isFile }?.readText()?.let(::parseForgotten) ?: JaForgottenState()
        val own = LinkedHashMap<Pair<String, String>, JaLearnedEntry>()
        fun apply(items: List<JaLearnedEntry>) {
            for (e in items) {
                val key = e.reading to e.surface
                val prev = own[key]
                if (prev == null || e.lastTime >= prev.lastTime) own[key] = e
            }
        }
        if (learnedFile.isFile) apply(parseLearnedTsv(learnedFile.readText()))
        if (walFile.isFile) apply(parseLearnedTsv(walFile.readText()))
        return own.values
            .filter { forgotten.here <= 0L || it.lastTime > forgotten.here }
            .sortedWith(compareBy({ it.reading }, { it.surface }))
    }
}
