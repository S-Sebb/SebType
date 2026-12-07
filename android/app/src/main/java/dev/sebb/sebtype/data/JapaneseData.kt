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
    private const val PRESERVED_MY_WORDS = ".migrated_my_words.tsv"
    private const val ANDROID_MY_WORDS_SYNCED = ".android_my_words.synced"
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
     * Returns the end offset within [raw] (from [start]) with any trailing incomplete UTF-8 multi-byte sequence
     * removed, so a truncated prefix sample (e.g. 64 KB head) still passes strict UTF-8 decoding.
     */
    internal fun trimIncompleteUtf8Tail(raw: ByteArray, start: Int = 0): Int {
        val size = raw.size
        if (size <= start) return start
        var cont = 0
        while (cont < 3 && size - 1 - cont >= start && (raw[size - 1 - cont].toInt() and 0xC0) == 0x80) {
            cont++
        }
        val leadIdx = size - 1 - cont
        if (leadIdx < start) return start
        val lead = raw[leadIdx].toInt() and 0xFF
        val expected = when {
            lead < 0x80 -> 1
            (lead and 0xE0) == 0xC0 -> 2
            (lead and 0xF0) == 0xE0 -> 3
            (lead and 0xF8) == 0xF0 -> 4
            else -> return size
        }
        return if (size - leadIdx < expected) leadIdx else size
    }

    /**
     * Decodes a user dictionary file in UTF-8 (with or without BOM), UTF-16 LE/BE (with BOM or BOM-less
     * heuristic), or Shift-JIS / CP932 (common for MS-IME and ATOK exports).
     * When [truncated] is true (e.g. a 64 KB detection prefix), any trailing incomplete UTF-8 sequence or
     * odd UTF-16 byte is trimmed before strict decoding.
     */
    fun decodeUserDictText(raw: ByteArray, truncated: Boolean = false): String {
        if (raw.isEmpty()) return ""
        // 1. UTF-8 BOM
        if (raw.size >= 3 && raw[0] == 0xEF.toByte() && raw[1] == 0xBB.toByte() && raw[2] == 0xBF.toByte()) {
            val end = if (truncated) trimIncompleteUtf8Tail(raw, 3) else raw.size
            return String(raw, 3, end - 3, Charsets.UTF_8)
        }
        // 2. UTF-16 LE BOM
        if (raw.size >= 2 && raw[0] == 0xFF.toByte() && raw[1] == 0xFE.toByte()) {
            var len = raw.size - 2
            if (truncated && (len and 1) == 1) len--
            return String(raw, 2, len, Charsets.UTF_16LE)
        }
        // 3. UTF-16 BE BOM
        if (raw.size >= 2 && raw[0] == 0xFE.toByte() && raw[1] == 0xFF.toByte()) {
            var len = raw.size - 2
            if (truncated && (len and 1) == 1) len--
            return String(raw, 2, len, Charsets.UTF_16BE)
        }
        // 4. BOM-less UTF-16 heuristic: text dictionaries in UTF-8/Shift-JIS never contain NUL bytes, while
        // UTF-16LE/BE contain NUL high bytes on ASCII delimiters (\t, \n, \r, ',') even when characters like
        // 一 (U+4E00) or full-width space (U+3000) also contribute low-byte NULs.
        if (raw.size >= 4 && ((raw.size and 1) == 0 || truncated)) {
            val probePairs = minOf(raw.size, 512) / 2
            var oddNulls = 0
            var evenNulls = 0
            var leDelims = 0
            var beDelims = 0
            for (p in 0 until probePairs) {
                val b0 = raw[p * 2].toInt() and 0xFF
                val b1 = raw[p * 2 + 1].toInt() and 0xFF
                if (b0 == 0) evenNulls++
                if (b1 == 0) oddNulls++
                if (b1 == 0 && (b0 == 0x09 || b0 == 0x0A || b0 == 0x0D || b0 == 0x2C)) leDelims++
                if (b0 == 0 && (b1 == 0x09 || b1 == 0x0A || b1 == 0x0D || b1 == 0x2C)) beDelims++
            }
            if (oddNulls + evenNulls > 0) {
                val len = if ((raw.size and 1) == 1) raw.size - 1 else raw.size
                when {
                    leDelims > beDelims -> return String(raw, 0, len, Charsets.UTF_16LE)
                    beDelims > leDelims -> return String(raw, 0, len, Charsets.UTF_16BE)
                    oddNulls > evenNulls -> return String(raw, 0, len, Charsets.UTF_16LE)
                    evenNulls > oddNulls -> return String(raw, 0, len, Charsets.UTF_16BE)
                }
            }
        }
        // 5. Strict UTF-8 check
        val utf8End = if (truncated) trimIncompleteUtf8Tail(raw) else raw.size
        val utf8 = runCatching {
            Charsets.UTF_8.newDecoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT)
                .decode(ByteBuffer.wrap(raw, 0, utf8End))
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

    /** Zero-dependency protobuf wire reader for legacy `.mozc/user_dictionary.db` (matching `JaStore::parseMozcUserDictionaryDb`). */
    internal fun parseMozcUserDictionaryDb(bytes: ByteArray): List<Pair<String, List<JapaneseUserWord>>> {
        class Field(val number: Int, val wireType: Int, val varint: Long = 0L, val start: Int = 0, val end: Int = 0)

        fun readFields(buf: ByteArray, from: Int, to: Int): List<Field>? {
            val out = ArrayList<Field>()
            var i = from
            fun readVarint(): Long? {
                var n = 0L
                var shift = 0
                while (i < to) {
                    val c = buf[i++].toInt() and 0xFF
                    n = n or ((c.toLong() and 0x7FL) shl shift)
                    if ((c and 0x80) == 0) return n
                    shift += 7
                    if (shift >= 64) return null
                }
                return null
            }
            while (i < to) {
                val key = readVarint() ?: return null
                val number = (key ushr 3).toInt()
                val wireType = (key and 7L).toInt()
                when (wireType) {
                    0 -> {
                        val v = readVarint() ?: return null
                        out += Field(number, wireType, varint = v)
                    }
                    1 -> {
                        if (i + 8 > to) return null
                        i += 8
                        out += Field(number, wireType)
                    }
                    2 -> {
                        val len = readVarint() ?: return null
                        if (len < 0 || len > to - i) return null
                        val s = i
                        i += len.toInt()
                        out += Field(number, wireType, start = s, end = i)
                    }
                    5 -> {
                        if (i + 4 > to) return null
                        i += 4
                        out += Field(number, wireType)
                    }
                    else -> return null
                }
            }
            return out
        }

        val root = readFields(bytes, 0, bytes.size) ?: return emptyList()
        val result = ArrayList<Pair<String, List<JapaneseUserWord>>>()
        for (rf in root) {
            if (rf.number != 2 || rf.wireType != 2) continue
            val dictFields = readFields(bytes, rf.start, rf.end) ?: continue
            var name = ""
            val entries = ArrayList<JapaneseUserWord>()
            for (df in dictFields) {
                if (df.number == 3 && df.wireType == 2) {
                    name = String(bytes, df.start, df.end - df.start, Charsets.UTF_8)
                } else if (df.number == 4 && df.wireType == 2) {
                    val efList = readFields(bytes, df.start, df.end) ?: continue
                    var reading = ""
                    var surface = ""
                    var comment = ""
                    var pos = MozcPos.NOUN
                    for (ef in efList) {
                        when {
                            ef.number == 1 && ef.wireType == 2 ->
                                reading = katakanaToHiragana(String(bytes, ef.start, ef.end - ef.start, Charsets.UTF_8))
                            ef.number == 2 && ef.wireType == 2 ->
                                surface = String(bytes, ef.start, ef.end - ef.start, Charsets.UTF_8)
                            ef.number == 4 && ef.wireType == 2 ->
                                comment = String(bytes, ef.start, ef.end - ef.start, Charsets.UTF_8)
                            ef.number == 5 && ef.wireType == 0 && ef.varint in 0..44 ->
                                pos = ef.varint.toInt()
                        }
                    }
                    if (reading.isNotEmpty() && surface.isNotEmpty()) {
                        entries += JapaneseUserWord(reading, surface, pos, comment)
                    }
                }
            }
            result += name to entries
        }
        return result
    }

    /**
     * Syncs Android's Japanese [personalWords] into `jaDir/ja_my_words.tsv` and parsed files from [importedDir]
     * (`filesDir/ja-dictionaries/`) into `jaDir/ja_imported/`. Returns true if any file on disk changed.
     *
     * Migration safety:
     * - When legacy `.mozc/user_dictionary.db` migration is still pending (`ja_migrated.stamp` absent) and
     *   [personalWords] has no Japanese entries yet, `ja_my_words.tsv` is left absent so `JaStore` can migrate
     *   legacy `"SebType"` / `"SebType sync"` entries cleanly.
     * - Any migrated `"SebType"` / `"SebType sync"` entries not present in Android's `UserDictionary` are
     *   preserved across subsequent `PersonalWords` refreshes instead of being overwritten.
     * - `ja_imported/mozc_migrated.tsv` is only pruned of entries already covered by `ja-dictionaries/` so
     *   migrated dictionaries with unique entries are never blindly deleted.
     */
    fun syncUserWordsFiles(
        jaDir: File,
        personalWords: List<PersonalWord>,
        importedDir: File,
        starting: Boolean = false,
        legacyMozcDir: File? = null,
    ): Boolean {
        jaDir.mkdirs()
        var changed = false

        val myWords = personalWords
            .filter { it.japanese && it.reading.isNotBlank() && it.word.isNotBlank() }
            .map { JapaneseUserWord(katakanaToHiragana(it.reading), it.word, it.pos) }
        val myKeys = myWords.mapTo(HashSet()) { it.reading to it.surface }
        val myFile = File(jaDir, MY_WORDS)
        val migrated = File(jaDir, MIGRATED_STAMP).isFile
        val legacyUdb = legacyMozcDir?.let { File(it, "user_dictionary.db") }?.takeIf { it.isFile && it.length() > 0L }
        val migrationPending = !migrated && legacyUdb != null
        val preservedFile = File(jaDir, PRESERVED_MY_WORDS)
        val syncedMarker = File(jaDir, ANDROID_MY_WORDS_SYNCED)

        // Collect migrated "SebType"/"SebType sync" entries not present in Android's UserDictionary so
        // refreshing from UserDictionary never clobbers them.
        val preserved = LinkedHashMap<Pair<String, String>, JapaneseUserWord>()
        if (preservedFile.isFile) {
            for (w in parseUserDictText(preservedFile.readBytes())) {
                if ((w.reading to w.surface) !in myKeys) preserved[w.reading to w.surface] = w
            }
        }
        if (myFile.isFile && !syncedMarker.isFile) {
            for (w in parseUserDictText(myFile.readBytes())) {
                if ((w.reading to w.surface) !in myKeys) preserved.putIfAbsent(w.reading to w.surface, w)
            }
        }
        if (migrationPending && myWords.isNotEmpty() && legacyUdb != null) {
            for ((dictName, entries) in parseMozcUserDictionaryDb(legacyUdb.readBytes())) {
                if (dictName == "SebType" || dictName == "SebType sync") {
                    for (w in entries) {
                        if ((w.reading to w.surface) !in myKeys) preserved.putIfAbsent(w.reading to w.surface, w)
                    }
                }
            }
        }
        if (preserved.isNotEmpty()) {
            val pBytes = formatUserWordsTsv(preserved.values.toList()).toByteArray(Charsets.UTF_8)
            if (!preservedFile.isFile || !preservedFile.readBytes().contentEquals(pBytes)) {
                ChineseWordSync.replace(preservedFile, pBytes)
            }
        } else if (preservedFile.isFile) {
            preservedFile.delete()
        }

        val combinedMyWords = myWords + preserved.values
        val shouldWriteMyWords = combinedMyWords.isNotEmpty() || myFile.isFile || (!migrationPending && (migrated || !starting))
        if (shouldWriteMyWords) {
            val myBytes = formatUserWordsTsv(combinedMyWords).toByteArray(Charsets.UTF_8)
            if (!myFile.isFile || !myFile.readBytes().contentEquals(myBytes)) {
                ChineseWordSync.replace(myFile, myBytes)
                changed = true
            }
            if (!syncedMarker.isFile) ChineseWordSync.replace(syncedMarker, "1\n".toByteArray(Charsets.UTF_8))
        }

        val sources = importedDir.listFiles().orEmpty().filter { it.isFile }.sortedBy { it.name }
        val dstDir = File(jaDir, IMPORTED_DIR)
        val expected = LinkedHashSet<String>()
        val importedKeys = HashSet<Pair<String, String>>()
        if (sources.isNotEmpty()) {
            dstDir.mkdirs()
            for (src in sources) {
                val parsed = parseUserDictText(src.readBytes())
                if (parsed.isEmpty()) continue
                for (w in parsed) importedKeys += (w.reading to w.surface)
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
                if (existing.name == MIGRATED_IMPORTED) {
                    if (sources.isEmpty()) continue
                    // Deduplicate mozc_migrated.tsv against ja-dictionaries/*, preserving any unique migrated entries.
                    val remaining = parseUserDictText(existing.readBytes()).filter { (it.reading to it.surface) !in importedKeys }
                    if (remaining.isEmpty()) {
                        if (existing.delete()) changed = true
                    } else {
                        val bytes = formatUserWordsTsv(remaining).toByteArray(Charsets.UTF_8)
                        if (!existing.readBytes().contentEquals(bytes)) {
                            ChineseWordSync.replace(existing, bytes)
                            changed = true
                        }
                    }
                    continue
                }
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
        val legacyFile = legacyMozcDir?.let { File(it, MozcLearnedSync.FILE) }?.takeIf { it.isFile }
        // Do not treat ja_learned.forgotten alone (without ja_migrated.stamp while legacy mozc_learned.txt
        // still exists) as a completed native store, in case an earlier migration was interrupted partway.
        val hasNative = File(jaDir, MIGRATED_STAMP).isFile || learnedFile.isFile || walFile.isFile ||
            (forgottenFile.isFile && legacyFile == null)

        if (!hasNative && legacyFile != null) {
            val legacyForgotten = File(legacyMozcDir, "mozc_learned.forgotten")
                .takeIf { it.isFile }?.readText()?.let(::parseForgotten) ?: JaForgottenState()
            val nativeForgotten = forgottenFile.takeIf { it.isFile }?.readText()?.let(::parseForgotten) ?: JaForgottenState()
            val cutoff = maxOf(legacyForgotten.here, nativeForgotten.here)
            val merged = LinkedHashMap<Pair<String, String>, JaLearnedEntry>()
            for (e in parseMozcLearnedTxt(legacyFile.readText())) {
                if (cutoff > 0L && e.lastTime <= cutoff) continue
                val key = e.reading to e.surface
                val prev = merged[key]
                merged[key] = if (prev == null) e else prev.copy(
                    commits = prev.commits + e.commits,
                    lastTime = maxOf(prev.lastTime, e.lastTime),
                )
            }
            return merged.values.sortedWith(compareBy({ it.reading }, { it.surface }))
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
