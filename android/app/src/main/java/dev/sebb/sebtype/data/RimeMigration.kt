package dev.sebb.sebtype.data

import android.content.Context
import android.util.Log
import dev.sebb.sebtype.Engines
import dev.sebb.sebtype.core.ChineseWordSync
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException

/**
 * One-time, idempotent upgrade migration from v0.3.x Rime (`librime` + `rime-ice`) user files to SebType's
 * own zero-GPL `PinyinEngine` (`PinyinStore`, #564):
 *
 * - `rime_ice.userdb/` (LevelDB `.ldb`/`.sst` SSTables + `.log` WAL, uncompressed or Snappy-compressed),
 *   `rime_ice.userdb.txt`, and `sync/<own>/rime_ice.userdb.txt` -> `zh_learned.tsv`
 * - `custom_phrase.txt` (lines after `# SebType: My words`) -> `zh_my_words.tsv`
 * - `sebtype_words.dict.yaml` -> `zh_user_words.tsv`
 * - Removes this device's migrated `sync/<own>/rime_ice.userdb.txt` so `PinyinStore` does not double-count it,
 *   and removes dead Rime caches (`no_backup/rime/` and `rime/user/build/`).
 *
 * Pure Kotlin (zero LevelDB/Snappy native dependencies) so `librime` and all of its dependencies can be
 * removed from Android completely while preserving every user's learned words and custom phrases.
 */
object RimeMigration {
    private const val TAG = "SebType"
    const val MARKER = ".sebtype-zh-migrated"
    const val FUZZY_MARKER = ".sebtype-fuzzy-migrated"
    const val ZH_LEARNED_HEADER = "# SebType zh_learned 1\n"
    const val RIME_USERDB_HEADER = "# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1\n#@/tick\t1\n"
    const val EARLIEST_TIME = 1577836800L // 2020-01-01, matching core/src/pinyin_store.h
    private const val LEGACY_PHRASES = "custom_phrase.txt"
    private const val MY_WORDS_MARKER = "# SebType: My words"
    private const val LEGACY_WORD_LIST = "sebtype_words.dict.yaml"
    private const val MAX_SNAPPY_OUT = 64 * 1024 * 1024

    enum class MigrationResult { ALREADY_DONE, MIGRATED, FAILED }

    /** Thrown by [convertWordList] when a Rime `*.dict.yaml` header's `columns:` omits `text` or `code`. */
    class UnsupportedWordListException(message: String) : IOException(message)

    private val migrationLock = Any()

    data class LearnedEntry(
        val code: String,
        val text: String,
        val commits: Int,
        val lastTime: Long,
        val deleted: Boolean = false,
    )

    /**
     * Migrates [Engines.userDir] once and drops dead `no_backup/rime` cache. Safe to call repeatedly.
     * On any error, logs and returns [MigrationResult.FAILED] without writing [MARKER] so callers never
     * start `PinyinEngine` or publish empty sync snapshots over unmigrated data.
     */
    fun migrateIfNeeded(context: Context): MigrationResult {
        val app = context.applicationContext
        return synchronized(migrationLock) {
            try {
                migrateUserDir(Engines.userDir(app), File(app.noBackupFilesDir, "rime"))
            } catch (e: Exception) {
                logWarn("Rime migration deferred after error: ${e.message}")
                MigrationResult.FAILED
            }
        }
    }

    /** Clears migration markers so a restored legacy backup runs through migration on next startup. */
    fun resetMarker(userDir: File) {
        File(userDir, MARKER).delete()
        File(userDir, FUZZY_MARKER).delete()
    }

    /**
     * Migrates legacy Rime files inside [userDir] into `PinyinStore`'s files, once per [MARKER].
     * Throws [IOException] if any legacy source cannot be read or output cannot be written, leaving
     * [MARKER] unwritten so migration retries on the next launch (and `Backup.restore` rolls back).
     * Returns [MigrationResult.MIGRATED] when migration ran, or [MigrationResult.ALREADY_DONE] if already migrated.
     */
    @Throws(IOException::class)
    fun migrateUserDir(
        userDir: File,
        legacySharedDir: File? = null,
        nowSec: Long = System.currentTimeMillis() / 1000L,
    ): MigrationResult = synchronized(migrationLock) {
        val marker = File(userDir, MARKER)
        if (marker.isFile) return@synchronized MigrationResult.ALREADY_DONE
        userDir.mkdirs()

        // 1. My words: custom_phrase.txt -> zh_my_words.tsv
        val myWordsFile = File(userDir, ChineseData.MY_WORDS)
        val legacyPhrases = File(userDir, LEGACY_PHRASES)
        if (!myWordsFile.isFile && legacyPhrases.isFile) {
            val words = parseLegacyCustomPhrases(legacyPhrases.readText())
            if (words != null) {
                ChineseWordSync.replace(myWordsFile, formatMyWords(words).toByteArray())
            }
        }

        // 2. Imported word list: sebtype_words.dict.yaml -> zh_user_words.tsv
        val userWordsFile = File(userDir, ChineseData.USER_WORDS)
        val legacyWordList = File(userDir, LEGACY_WORD_LIST)
        var migratedWordList = false
        if (!userWordsFile.isFile && legacyWordList.isFile) {
            try {
                val converted = convertWordList(legacyWordList.readText())
                ChineseWordSync.replace(userWordsFile, converted.toByteArray())
                migratedWordList = true
            } catch (e: UnsupportedWordListException) {
                logWarn("Skipping legacy $LEGACY_WORD_LIST without pinyin code column: ${e.message}")
            }
        }

        // 3. Learned words: rime_ice.userdb/ + rime_ice.userdb.txt + sync/<own>/rime_ice.userdb.txt -> zh_learned.tsv
        // Skip if zh_learned.forgotten already exists so forgotten words are never resurrected.
        val ownId = readInstallationId(userDir)
        val ownSyncSnap = ownId?.let { File(userDir, "sync/$it/rime_ice.userdb.txt") }
        val forgottenFile = File(userDir, "zh_learned.forgotten")
        if (!forgottenFile.isFile) {
            val migrated = LinkedHashMap<Pair<String, String>, LearnedEntry>()
            val fromLiveDb = HashSet<Pair<String, String>>()

            // Live LevelDB is authoritative over stale snapshots (including c < 0 deletion tombstones).
            val dbDir = File(userDir, "rime_ice.userdb")
            if (dbDir.isDirectory) {
                val raw = readLevelDb(dbDir)
                for ((k, v) in raw) {
                    val tab = k.indexOf('\t')
                    if (tab <= 0 || tab >= k.length - 1) continue
                    val entry = parseRimeEntry(k.substring(0, tab), k.substring(tab + 1), v, nowSec) ?: continue
                    val key = entry.code to entry.text
                    fromLiveDb += key
                    val prev = migrated[key]
                    if (prev == null || entry.lastTime >= prev.lastTime) {
                        migrated[key] = entry
                    }
                }
            }

            fun collectSnapshot(entries: List<LearnedEntry>) {
                for (e in entries) {
                    val key = e.code to e.text
                    val prev = migrated[key]
                    if (prev == null) {
                        migrated[key] = e
                    } else if (key in fromLiveDb) {
                        // Live DB wins over its own stale snapshot unless the snapshot is strictly newer
                        // and not reviving a live-DB deletion tombstone.
                        if (!prev.deleted && !e.deleted && e.lastTime > prev.lastTime) {
                            migrated[key] = prev.copy(
                                commits = maxOf(prev.commits, e.commits),
                                lastTime = e.lastTime,
                            )
                        }
                    } else if (e.lastTime > prev.lastTime) {
                        migrated[key] = e
                    } else if (e.lastTime == prev.lastTime) {
                        if (e.deleted) migrated[key] = e
                        else if (!prev.deleted) migrated[key] = prev.copy(commits = maxOf(prev.commits, e.commits))
                    }
                }
            }

            val textDb = File(userDir, "rime_ice.userdb.txt")
            if (textDb.isFile) collectSnapshot(parseRimeUserdbText(textDb.readText(), nowSec))

            if (ownSyncSnap != null && ownSyncSnap.isFile) {
                collectSnapshot(parseRimeUserdbText(ownSyncSnap.readText(), nowSec))
            }

            // Emit alive entries and explicit deletion tombstones (so other devices' old snapshots never revive them).
            val toWrite = migrated.values.map { if (it.deleted) it.copy(commits = 0) else it }
            if (toWrite.isNotEmpty()) {
                val learnedFile = File(userDir, ChineseData.LEARNED)
                val existing = if (learnedFile.isFile) parseLearnedTsv(learnedFile.readText()) else emptyList()
                val merged = mergeLearnedEntries(existing, toWrite, overwriteExisting = false, nowSec = nowSec)
                ChineseWordSync.replace(learnedFile, formatLearnedTsv(merged).toByteArray())
            }
        }

        // Remove this device's own legacy sync snapshot after migration so PinyinStore::reload()
        // (which reads every userDir/sync/*/ directory) does not double-count or resurrect own entries.
        if (ownSyncSnap != null && ownSyncSnap.isFile) ownSyncSnap.delete()
        ownId?.let { File(userDir, "sync/$it/zh_learned.txt").takeIf { f -> f.isFile }?.delete() }

        // Write marker atomically only after all data migrations succeeded.
        ChineseWordSync.replace(marker, "1\n".toByteArray())

        // Preserve the original LevelDB directory as a safety backup (excluded from Backup.export,
        // deleted by ChineseData.forget) and remove migrated text files and dead Rime caches.
        val dbDir = File(userDir, "rime_ice.userdb")
        if (dbDir.exists()) {
            val preserved = File(userDir, "rime_ice.userdb.migrated")
            if (preserved.exists()) preserved.deleteRecursively()
            if (!dbDir.renameTo(preserved)) {
                logWarn("Could not preserve ${dbDir.name} as ${preserved.name}")
            }
        }
        File(userDir, "rime_ice.userdb.txt").takeIf { it.isFile }?.delete()
        legacyPhrases.takeIf { it.isFile }?.delete()
        if (migratedWordList || userWordsFile.isFile) legacyWordList.takeIf { it.isFile }?.delete()
        legacySharedDir?.takeIf { it.exists() }?.deleteRecursively()
        File(userDir, "build").takeIf { it.isDirectory }?.deleteRecursively()
        MigrationResult.MIGRATED
    }

    /** Extracts user's My words after `# SebType: My words` in legacy `custom_phrase.txt`, or null if marker absent. */
    fun parseLegacyCustomPhrases(text: String): List<ChineseWord>? {
        val lines = text.lines()
        if (MY_WORDS_MARKER !in lines) return null
        return lines.dropWhile { it != MY_WORDS_MARKER }.drop(1).mapNotNull { line ->
            val f = line.split('\t')
            if (f.size >= 2 && f[0].isNotBlank() && f[1].isNotBlank()) ChineseWord(f[0].trim(), f[1].trim()) else null
        }
    }

    fun formatMyWords(words: List<ChineseWord>): String = buildString {
        appendLine(MY_WORDS_MARKER)
        words.forEach { appendLine("${it.word}\t${it.pinyin}") }
    }

    fun normalizeLineEndings(text: String): String = text.replace("\r\n", "\n").replace('\r', '\n')

    /**
     * Parses a YAML `columns:` declaration from Rime `*.dict.yaml` header lines, supporting both block
     * sequence (`columns:\n  - text\n  - code`) and inline flow (`columns: [text, code, weight]`) syntax.
     * Returns null if no `columns:` key is present in [headerLines].
     */
    fun parseYamlColumns(headerLines: List<String>): List<String>? {
        val idx = headerLines.indexOfFirst { line ->
            val trimmed = line.trimStart()
            trimmed.startsWith("columns:") && (line.length - trimmed.length == 0)
        }
        if (idx < 0) return null
        val after = headerLines[idx].substringAfter(':').substringBefore('#').trim()
        if (after.startsWith("[") && after.endsWith("]")) {
            return after.substring(1, after.length - 1)
                .split(',')
                .mapNotNull { it.trim().trim('"', '\'').lowercase().ifEmpty { null } }
        }
        val cols = ArrayList<String>()
        for (i in idx + 1 until headerLines.size) {
            val raw = headerLines[i]
            val trimmed = raw.trim()
            if (trimmed.isEmpty() || trimmed.startsWith("#")) continue
            if (trimmed.startsWith("-")) {
                val item = trimmed.removePrefix("-").substringBefore('#').trim().trim('"', '\'').lowercase()
                if (item.isNotEmpty()) cols += item
            } else {
                break
            }
        }
        return cols
    }

    /**
     * Converts a Rime `*.dict.yaml` or TSV word list to `PinyinStore`'s `word\tcode[\tweight]` TSV format.
     * Rejects with [UnsupportedWordListException] when a YAML `columns:` header is present without both
     * `text` and `code` columns, and reorders rows when `columns:` puts them in a non-default order.
     */
    @Throws(IOException::class)
    fun convertWordList(text: String): String {
        val lines = normalizeLineEndings(text.removePrefix("\uFEFF")).split('\n')
        val headerEnd = lines.indexOfFirst { it.trimEnd() == "..." }
        val columns = if (headerEnd >= 0) parseYamlColumns(lines.take(headerEnd)) else null
        val textIdx: Int
        val codeIdx: Int
        val weightIdx: Int
        if (columns != null) {
            textIdx = columns.indexOf("text")
            codeIdx = columns.indexOf("code")
            weightIdx = columns.indexOf("weight")
            if (textIdx < 0 || codeIdx < 0) {
                throw UnsupportedWordListException("Word list columns $columns must include both 'text' and 'code'")
            }
        } else {
            textIdx = 0
            codeIdx = 1
            weightIdx = 2
        }
        val body = if (headerEnd >= 0) lines.drop(headerEnd + 1) else lines
        val minCols = maxOf(textIdx, codeIdx) + 1
        return buildString {
            for (rawLine in body) {
                val line = rawLine.trimEnd()
                if (line.isBlank() || line.startsWith("#")) continue
                val fields = line.split('\t')
                if (fields.size < minCols) continue
                val word = fields[textIdx].trim()
                val code = fields[codeIdx].trim()
                if (word.isEmpty() || code.isEmpty()) continue
                append(word).append('\t').append(code)
                if (weightIdx in fields.indices) {
                    val weight = fields[weightIdx].trim()
                    if (weight.isNotEmpty()) append('\t').append(weight)
                }
                append('\n')
            }
        }
    }

    /**
     * Parses a single Rime userdb entry (`code`, `text`, `"c=N d=D t=T"`).
     * Negative commit counts (`c < 0`) are returned as explicit deletion tombstones (`deleted = true, commits = 0`)
     * so live-DB deletions are never resurrected by stale snapshots. Zero-commit component fragments (`c == 0`,
     * created by `ScriptTranslator::UpdateElements`) are skipped so they are never promoted to learned phrases.
     */
    fun parseRimeEntry(codeRaw: String, textRaw: String, meta: String, nowSec: Long): LearnedEntry? {
        val code = cleanCode(codeRaw)
        val text = textRaw.trim()
        if (code.isEmpty() || text.isEmpty() || hasControlChar(code) || hasControlChar(text)) return null
        var commits = 0L
        var tick = 0L
        for (tok in meta.trim().split(' ')) {
            when {
                tok.startsWith("c=") -> commits = tok.substring(2).toLongOrNull() ?: commits
                tok.startsWith("t=") -> tick = tok.substring(2).toLongOrNull() ?: tick
            }
        }
        val clampedNow = maxOf(nowSec, EARLIEST_TIME + 1L)
        val normTime = if (tick >= EARLIEST_TIME) minOf(tick, clampedNow)
        else minOf(EARLIEST_TIME + maxOf(1L, tick), clampedNow)
        if (commits < 0L) {
            return LearnedEntry(code = code, text = text, commits = 0, lastTime = normTime, deleted = true)
        }
        if (commits == 0L) return null
        return LearnedEntry(
            code = code,
            text = text,
            commits = commits.coerceAtMost(Int.MAX_VALUE.toLong()).toInt(),
            lastTime = normTime,
            deleted = false,
        )
    }

    /** Parses Rime's `rime_ice.userdb.txt` snapshot format into [LearnedEntry] list. */
    fun parseRimeUserdbText(content: String, nowSec: Long): List<LearnedEntry> {
        val out = ArrayList<LearnedEntry>()
        for (rawLine in content.lineSequence()) {
            val line = rawLine.trimEnd('\r')
            if (line.isEmpty() || line[0] == '#' || line[0] == '\u0001') continue
            val t1 = line.indexOf('\t')
            if (t1 <= 0) continue
            val t2 = line.indexOf('\t', t1 + 1)
            if (t2 < 0) continue
            parseRimeEntry(line.substring(0, t1), line.substring(t1 + 1, t2), line.substring(t2 + 1), nowSec)
                ?.let { out += it }
        }
        return out
    }

    /** Parses SebType's `zh_learned.tsv` format (matching `core/src/pinyin_store.cpp`). */
    fun parseLearnedTsv(content: String): List<LearnedEntry> {
        val out = ArrayList<LearnedEntry>()
        for (rawLine in content.lineSequence()) {
            val line = rawLine.trimEnd('\r')
            if (line.isEmpty() || line[0] == '#') continue
            val f = line.split('\t')
            if (f.size < 5) continue
            val code = cleanCode(f[0])
            val text = f[1]
            val commits = f[2].toLongOrNull() ?: continue
            val lastTime = f[3].toLongOrNull() ?: continue
            val del = f[4].toLongOrNull() ?: continue
            if (code.isEmpty() || text.isEmpty() || hasControlChar(code) || hasControlChar(text)) continue
            out += LearnedEntry(
                code = code,
                text = text,
                commits = commits.coerceIn(0L, Int.MAX_VALUE.toLong()).toInt(),
                lastTime = lastTime,
                deleted = del != 0L,
            )
        }
        return out
    }

    /** Formats [entries] in `PinyinStore`'s canonical sorted `zh_learned.tsv` format. */
    fun formatLearnedTsv(entries: Collection<LearnedEntry>): String = buildString {
        append(ZH_LEARNED_HEADER)
        entries.sortedWith(compareBy<LearnedEntry>({ it.code }, { it.text })).forEach { e ->
            append(e.code).append('\t')
                .append(e.text).append('\t')
                .append(e.commits).append('\t')
                .append(e.lastTime).append('\t')
                .append(if (e.deleted) '1' else '0').append('\n')
        }
    }

    /**
     * Formats [entries] as a Rime-compatible `rime_ice.userdb.txt` snapshot so PCs still running `librime`
     * receive newly learned words from upgraded Android phones during the platform rollout.
     * Writes `#@/tick\t1` and `d=0 t=0` so `UserDbMerger` does not inflate the PC's tick or outrank the PC's
     * own recent picks; deletions stay on PinyinEngine peers (librime only adopts incoming counts with `|ours| < |theirs|`).
     */
    fun formatRimeUserdbSnapshot(entries: Collection<LearnedEntry>): String = buildString {
        append(RIME_USERDB_HEADER)
        entries.sortedWith(compareBy<LearnedEntry>({ it.code }, { it.text })).forEach { e ->
            if (!e.deleted && e.commits > 0) {
                append(e.code).append(" \t").append(e.text).append("\tc=").append(e.commits)
                    .append(" d=0 t=0\n")
            }
        }
    }

    /**
     * Merges [incoming] into [existing].
     * - When [overwriteExisting] is false (upgrade migration): existing entries always win (including tombstones),
     *   and missing `(code, text)` entries (both alive entries and explicit deletion tombstones) are added.
     * - When [overwriteExisting] is true (manual file import): sums commits and keeps the latest timestamp for
     *   alive entries; a non-deleted incoming entry revives a tombstone if its timestamp is newer.
     */
    fun mergeLearnedEntries(
        existing: List<LearnedEntry>,
        incoming: List<LearnedEntry>,
        overwriteExisting: Boolean,
        nowSec: Long = System.currentTimeMillis() / 1000L,
    ): List<LearnedEntry> {
        val map = LinkedHashMap<Pair<String, String>, LearnedEntry>()
        for (e in existing) {
            val key = e.code to e.text
            val prev = map[key]
            if (prev == null || e.lastTime >= prev.lastTime) map[key] = e
        }
        val clampedNow = maxOf(nowSec, EARLIEST_TIME + 1L)
        for (raw in incoming) {
            if (overwriteExisting && (raw.deleted || raw.commits <= 0)) continue
            val e = raw.copy(
                commits = if (raw.deleted) 0 else raw.commits.coerceAtLeast(1),
                lastTime = raw.lastTime.coerceIn(EARLIEST_TIME, clampedNow),
            )
            val key = e.code to e.text
            val prev = map[key]
            if (prev == null) {
                map[key] = e
            } else if (overwriteExisting) {
                if (prev.deleted) {
                    if (e.lastTime > prev.lastTime) map[key] = e
                } else {
                    val sum = (prev.commits.toLong() + e.commits.toLong()).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
                    map[key] = prev.copy(commits = sum, lastTime = maxOf(prev.lastTime, e.lastTime))
                }
            }
        }
        return map.values.toList()
    }

    /** Extracts the raw string value of `[section] key=...` from INI text, or null if absent. */
    fun iniValue(ini: String, section: String, key: String): String? {
        var current = ""
        var found: String? = null
        ini.lineSequence().forEach { raw ->
            val line = raw.trimEnd('\r')
            if (line.startsWith("[") && line.endsWith("]")) current = line.substring(1, line.length - 1)
            else if (current == section && line.startsWith("$key=")) found = line.substringAfter('=')
        }
        return found
    }

    /**
     * Resolves legacy fuzzy pinyin settings (DataStore [prefFuzzyValue] or `rime_ice.custom.yaml` in [userDir])
     * when `sebtype.conf` does not already set `[Chinese] Fuzzy=...`.
     * Returns null when [confFuzzyValue] is non-null (including an explicit empty `Fuzzy=`), or when no
     * legacy fuzzy pairs are enabled.
     */
    fun resolveMigratedFuzzy(
        userDir: File,
        confFuzzyValue: String?,
        prefFuzzyValue: String,
    ): Set<ChineseData.Fuzzy>? {
        if (confFuzzyValue != null) return null
        val fromPrefs = ChineseData.Fuzzy.of(prefFuzzyValue)
        if (fromPrefs.isNotEmpty()) return fromPrefs
        val legacyYaml = File(userDir, "rime_ice.custom.yaml")
        val fromYaml = legacyYaml.takeIf { it.isFile }?.let { parseFuzzyFromRimeCustomYaml(it.readText()) }.orEmpty()
        return fromYaml.ifEmpty { null }
    }

    /** Parses legacy `rime_ice.custom.yaml` fuzzy rules back into [ChineseData.Fuzzy] pairs (for v0.3.x upgrade / backup restore). */
    fun parseFuzzyFromRimeCustomYaml(yaml: String): Set<ChineseData.Fuzzy> {
        val out = LinkedHashSet<ChineseData.Fuzzy>()
        val rules = mapOf(
            "derive/^zh/z/" to ChineseData.Fuzzy.Z_ZH,
            "derive/^ch/c/" to ChineseData.Fuzzy.C_CH,
            "derive/^sh/s/" to ChineseData.Fuzzy.S_SH,
            "derive/^n/l/" to ChineseData.Fuzzy.L_N,
            "derive/^f/h/" to ChineseData.Fuzzy.F_H,
            "derive/^r/l/" to ChineseData.Fuzzy.R_L,
            "derive/^k/g/" to ChineseData.Fuzzy.K_G,
            "derive/ang$/an/" to ChineseData.Fuzzy.AN_ANG,
            "derive/eng$/en/" to ChineseData.Fuzzy.EN_ENG,
            "derive/ing$/in/" to ChineseData.Fuzzy.IN_ING,
            "derive/iang$/ian/" to ChineseData.Fuzzy.IAN_IANG,
            "derive/uang$/uan/" to ChineseData.Fuzzy.UAN_UANG,
        )
        for (line in yaml.lineSequence()) {
            val trimmed = line.trim().removePrefix("-").trim()
            rules[trimmed]?.let { out += it }
        }
        return out
    }

    internal fun readInstallationId(userDir: File): String? {
        val file = File(userDir, "installation.yaml").takeIf { it.isFile } ?: return null
        val device = Regex("[A-Za-z0-9][A-Za-z0-9._-]{0,63}")
        return file.readLines()
            .firstNotNullOfOrNull { Regex("""installation_id:\s*"?([^"\s]+)"?""").find(it)?.groupValues?.get(1) }
            ?.takeIf { device.matches(it) }
    }

    private fun cleanCode(raw: String): String =
        raw.trim().split(' ').filter { it.isNotEmpty() }.joinToString(" ")

    private fun hasControlChar(s: String): Boolean = s.any { it == '\t' || it == '\n' || it == '\r' || it == '\u0000' }

    private fun logWarn(msg: String) {
        runCatching { Log.w(TAG, msg) }
    }

    // --- Minimal pure-Kotlin read-only LevelDB reader (MANIFEST + .ldb/.sst + .log + Snappy) ---

    private const val LEVELDB_MAGIC = -0x24b88adb747f04a9L // 0xdb4775248b80fb57UL as signed Long
    private const val WAL_BLOCK_SIZE = 32768
    private const val CRC_MASK_DELTA = -0x5d7d1528 // 0xa282ead8UL as signed Int

    private val CRC32C_TABLE = IntArray(256) { i ->
        var c = i
        repeat(8) {
            c = if ((c and 1) != 0) (c ushr 1) xor -0x7d09c488 else (c ushr 1) // 0x82F63B78 reflected Castagnoli
        }
        c
    }

    internal fun crc32c(data: ByteArray, offset: Int = 0, length: Int = data.size - offset): Int {
        var crc = -1
        val end = offset + length
        for (i in offset until end) {
            crc = (crc ushr 8) xor CRC32C_TABLE[(crc xor (data[i].toInt() and 0xFF)) and 0xFF]
        }
        return crc.inv()
    }

    internal fun maskCrc(crc: Int): Int = ((crc ushr 15) or (crc shl 17)) + CRC_MASK_DELTA

    private class Versioned(val seq: Long, val deleted: Boolean, val value: ByteArray)

    /**
     * Reads all live, non-metadata key/value pairs from a LevelDB directory [dbDir] (e.g. `rime_ice.userdb/`).
     * Supports both uncompressed blocks (Android v0.3.x) and Snappy-compressed blocks (PC backups), honors
     * `CURRENT`/`MANIFEST-*` live file sets when present, and replays active `.log` WAL files with tombstones.
     * Throws [IOException] on unreadable or corrupted active SSTable/WAL files so callers never mark partial reads complete.
     */
    @Throws(IOException::class)
    fun readLevelDb(dbDir: File): Map<String, String> {
        if (!dbDir.isDirectory) return emptyMap()
        val files = dbDir.listFiles() ?: throw IOException("Can't list ${dbDir.path}")
        val manifest = readManifest(dbDir)
        val entries = HashMap<String, Versioned>()

        fun record(userKeyBytes: ByteArray, seq: Long, deleted: Boolean, valueBytes: ByteArray) {
            if (userKeyBytes.isEmpty() || userKeyBytes[0] == 1.toByte()) return // skip Rime metadata keys (\x01...)
            val key = String(userKeyBytes, Charsets.UTF_8)
            val prev = entries[key]
            if (prev == null || seq >= prev.seq) {
                entries[key] = Versioned(seq, deleted, valueBytes)
            }
        }

        // 1. Read SSTables (.ldb / .sst) and verify every live table named in MANIFEST exists.
        val sstByNumber = HashMap<Long, File>()
        for (f in files) {
            if (!f.isFile) continue
            val num = fileNumberOf(f.name, ".ldb") ?: fileNumberOf(f.name, ".sst") ?: continue
            sstByNumber[num] = f
        }
        val sstFiles = if (manifest != null) {
            manifest.liveTables.sorted().map { num ->
                sstByNumber[num] ?: throw IOException("Missing LevelDB live table $num in ${dbDir.name}")
            }
        } else {
            sstByNumber.entries.sortedBy { it.key }.map { it.value }
        }
        for (sst in sstFiles) {
            readSstFile(sst.name, sst.readBytes(), ::record)
        }

        // 2. Read WAL (.log) files
        val logFiles = files.filter { f ->
            if (!f.isFile) return@filter false
            val num = fileNumberOf(f.name, ".log") ?: return@filter false
            manifest == null || num >= manifest.logNumber || num == manifest.prevLogNumber
        }.sortedBy { fileNumberOf(it.name, ".log") ?: Long.MAX_VALUE }
        for (log in logFiles) {
            readWalFile(log.name, log.readBytes(), ::record)
        }

        val out = LinkedHashMap<String, String>(entries.size)
        for ((k, v) in entries) {
            if (!v.deleted) out[k] = String(v.value, Charsets.UTF_8)
        }
        return out
    }

    private class ManifestState(val liveTables: Set<Long>, val logNumber: Long, val prevLogNumber: Long)

    private fun fileNumberOf(name: String, suffix: String): Long? =
        if (name.endsWith(suffix)) name.removeSuffix(suffix).toLongOrNull() else null

    @Throws(IOException::class)
    private fun readManifest(dbDir: File): ManifestState? {
        val currentFile = File(dbDir, "CURRENT")
        if (!currentFile.isFile) return null
        val current = currentFile.readText().trim()
        if (current.isEmpty() || '/' in current || '\\' in current || ".." in current) {
            throw IOException("Invalid CURRENT pointer in ${dbDir.name}")
        }
        val manifestFile = File(dbDir, current)
        if (!manifestFile.isFile) throw IOException("Missing LevelDB manifest $current in ${dbDir.name}")
        val records = readWalRecords(current, manifestFile.readBytes())
        if (records.isEmpty()) throw IOException("Empty LevelDB manifest $current in ${dbDir.name}")

        val live = HashSet<Long>()
        var logNumber = 0L
        var prevLogNumber = 0L
        var parsedAny = false
        for (rec in records) {
            val r = Reader(rec)
            while (r.hasMore()) {
                val tag = r.readVarint32() ?: throw IOException("Truncated MANIFEST tag in $current")
                when (tag) {
                    1 -> r.readLengthPrefixed() ?: throw IOException("Truncated MANIFEST comparator in $current")
                    2 -> {
                        logNumber = r.readVarint64() ?: throw IOException("Truncated MANIFEST logNumber in $current")
                        parsedAny = true
                    }
                    3, 4 -> r.readVarint64() ?: throw IOException("Truncated MANIFEST scalar in $current")
                    5 -> { // kCompactPointer: level + slice
                        r.readVarint32() ?: throw IOException("Truncated MANIFEST compact level in $current")
                        r.readLengthPrefixed() ?: throw IOException("Truncated MANIFEST compact key in $current")
                    }
                    6 -> { // kDeletedFile: level + fileNumber
                        r.readVarint32() ?: throw IOException("Truncated MANIFEST deleted level in $current")
                        val num = r.readVarint64() ?: throw IOException("Truncated MANIFEST deleted number in $current")
                        live.remove(num)
                        parsedAny = true
                    }
                    7 -> { // kNewFile: level + number + size + smallest + largest
                        r.readVarint32() ?: throw IOException("Truncated MANIFEST new-file level in $current")
                        val num = r.readVarint64() ?: throw IOException("Truncated MANIFEST new-file number in $current")
                        r.readVarint64() ?: throw IOException("Truncated MANIFEST new-file size in $current")
                        r.readLengthPrefixed() ?: throw IOException("Truncated MANIFEST smallest key in $current")
                        r.readLengthPrefixed() ?: throw IOException("Truncated MANIFEST largest key in $current")
                        live.add(num)
                        parsedAny = true
                    }
                    9 -> {
                        prevLogNumber = r.readVarint64() ?: throw IOException("Truncated MANIFEST prevLogNumber in $current")
                        parsedAny = true
                    }
                    else -> throw IOException("Unknown MANIFEST tag $tag in $current")
                }
            }
        }
        if (!parsedAny) throw IOException("No valid edits in LevelDB manifest $current")
        return ManifestState(live, logNumber, prevLogNumber)
    }

    @Throws(IOException::class)
    private fun readSstFile(name: String, data: ByteArray, onEntry: (ByteArray, Long, Boolean, ByteArray) -> Unit) {
        if (data.size < 48) throw IOException("Truncated SSTable $name")
        val magic = readLittleLong(data, data.size - 8)
        if (magic != LEVELDB_MAGIC) throw IOException("Invalid LevelDB magic in $name")

        val footer = Reader(data, data.size - 48, data.size - 8)
        footer.readVarint64() ?: throw IOException("Bad metaindex offset in $name")
        footer.readVarint64() ?: throw IOException("Bad metaindex size in $name")
        val indexOff = footer.readVarint64() ?: throw IOException("Bad index offset in $name")
        val indexSize = footer.readVarint64() ?: throw IOException("Bad index size in $name")
        val indexBlock = readSstBlock(name, data, indexOff, indexSize)

        iterateSstBlock(name, indexBlock) { _, handleBytes ->
            val hr = Reader(handleBytes)
            val off = hr.readVarint64() ?: throw IOException("Bad data block offset in $name")
            val sz = hr.readVarint64() ?: throw IOException("Bad data block size in $name")
            val dataBlock = readSstBlock(name, data, off, sz)
            iterateSstBlock(name, dataBlock) { internalKey, value ->
                if (internalKey.size < 8) throw IOException("Truncated internal key in $name")
                val userKey = internalKey.copyOf(internalKey.size - 8)
                val trailer = readLittleLong(internalKey, internalKey.size - 8)
                val type = (trailer and 0xFFL).toInt()
                val seq = trailer ushr 8
                if (type != 0 && type != 1) throw IOException("Invalid value type $type in $name")
                onEntry(userKey, seq, type == 0, value)
            }
        }
    }

    @Throws(IOException::class)
    private fun readSstBlock(name: String, data: ByteArray, offset: Long, size: Long): ByteArray {
        if (offset < 0 || size < 0 || offset > data.size || size > data.size - offset) {
            throw IOException("Out-of-bounds SSTable block in $name")
        }
        val start = offset.toInt()
        val len = size.toInt()
        if (len > data.size - start - 5) throw IOException("Truncated SSTable block trailer in $name")
        val storedCrc = readLittleInt(data, start + len + 1)
        val expectedCrc = maskCrc(crc32c(data, start, len + 1))
        if (storedCrc != expectedCrc) throw IOException("SSTable CRC mismatch in $name")
        val raw = data.copyOfRange(start, start + len)
        return when (val comp = data[start + len].toInt() and 0xFF) {
            0 -> raw
            1 -> snappyUncompress(raw) ?: throw IOException("Corrupt Snappy block in $name")
            else -> throw IOException("Unsupported SSTable compression $comp in $name")
        }
    }

    @Throws(IOException::class)
    private fun iterateSstBlock(name: String, block: ByteArray, onEntry: (ByteArray, ByteArray) -> Unit) {
        if (block.size < 4) throw IOException("Truncated SSTable block in $name")
        val numRestarts = readLittleInt(block, block.size - 4)
        if (numRestarts < 0) throw IOException("Negative restart count in $name")
        val limitLong = block.size.toLong() - 4L - numRestarts.toLong() * 4L
        if (limitLong < 0L || limitLong > block.size.toLong()) throw IOException("Corrupt restart array in $name")
        val r = Reader(block, 0, limitLong.toInt())
        var prevKey = ByteArray(0)
        while (r.hasMore()) {
            val shared = r.readVarint32() ?: throw IOException("Truncated shared length in $name")
            val nonShared = r.readVarint32() ?: throw IOException("Truncated non-shared length in $name")
            val valueLen = r.readVarint32() ?: throw IOException("Truncated value length in $name")
            if (shared < 0 || nonShared < 0 || valueLen < 0 || shared > prevKey.size) {
                throw IOException("Corrupt entry header in $name")
            }
            val delta = r.readBytes(nonShared) ?: throw IOException("Truncated key delta in $name")
            val value = r.readBytes(valueLen) ?: throw IOException("Truncated value in $name")
            val key = ByteArray(shared + nonShared)
            System.arraycopy(prevKey, 0, key, 0, shared)
            System.arraycopy(delta, 0, key, shared, nonShared)
            prevKey = key
            onEntry(key, value)
        }
    }

    @Throws(IOException::class)
    private fun readWalRecords(name: String, data: ByteArray): List<ByteArray> {
        val out = ArrayList<ByteArray>()
        var blockStart = 0
        val frag = ByteArrayOutputStream()
        var inFrag = false
        while (blockStart < data.size) {
            val blockEnd = minOf(blockStart + WAL_BLOCK_SIZE, data.size)
            val isLastBlock = blockEnd == data.size
            var pos = blockStart
            while (pos + 7 <= blockEnd) {
                val storedCrc = readLittleInt(data, pos)
                val len = (data[pos + 4].toInt() and 0xFF) or ((data[pos + 5].toInt() and 0xFF) shl 8)
                val type = data[pos + 6].toInt() and 0xFF
                if (type == 0 && len == 0 && storedCrc == 0) break // zero-padded tail
                if (type !in 1..4) throw IOException("Invalid WAL record type $type in $name")
                if (pos + 7 + len > blockEnd) {
                    // LevelDB allows a truncated final WAL record at EOF after an interrupted write.
                    if (isLastBlock) {
                        inFrag = false
                        frag.reset()
                        return out
                    }
                    throw IOException("Corrupt WAL record length $len in $name")
                }
                val expectedCrc = maskCrc(crc32c(data, pos + 6, 1 + len))
                if (storedCrc != expectedCrc) throw IOException("WAL CRC mismatch in $name")
                when (type) {
                    1 -> { // FULL
                        if (inFrag) throw IOException("Unfinished WAL fragment before FULL record in $name")
                        out += data.copyOfRange(pos + 7, pos + 7 + len)
                    }
                    2 -> { // FIRST
                        if (inFrag) throw IOException("Unfinished WAL fragment before FIRST record in $name")
                        frag.reset()
                        frag.write(data, pos + 7, len)
                        inFrag = true
                    }
                    3 -> { // MIDDLE
                        if (!inFrag) throw IOException("Unexpected WAL MIDDLE record in $name")
                        frag.write(data, pos + 7, len)
                    }
                    4 -> { // LAST
                        if (!inFrag) throw IOException("Unexpected WAL LAST record in $name")
                        frag.write(data, pos + 7, len)
                        out += frag.toByteArray()
                        frag.reset()
                        inFrag = false
                    }
                }
                pos += 7 + len
            }
            blockStart += WAL_BLOCK_SIZE
        }
        return out
    }

    @Throws(IOException::class)
    private fun readWalFile(name: String, data: ByteArray, onEntry: (ByteArray, Long, Boolean, ByteArray) -> Unit) {
        for (batch in readWalRecords(name, data)) {
            if (batch.size < 12) throw IOException("Truncated WAL WriteBatch in $name")
            var seq = readLittleLong(batch, 0)
            val count = readLittleInt(batch, 8)
            if (count < 0) throw IOException("Negative WriteBatch count in $name")
            val r = Reader(batch, 12, batch.size)
            for (i in 0 until count) {
                val type = r.readByte() ?: throw IOException("Truncated WriteBatch op in $name")
                when (type) {
                    1 -> { // Put
                        val key = r.readLengthPrefixed() ?: throw IOException("Truncated WriteBatch key in $name")
                        val value = r.readLengthPrefixed() ?: throw IOException("Truncated WriteBatch value in $name")
                        onEntry(key, seq, false, value)
                    }
                    0 -> { // Delete
                        val key = r.readLengthPrefixed() ?: throw IOException("Truncated WriteBatch delete key in $name")
                        onEntry(key, seq, true, ByteArray(0))
                    }
                    else -> throw IOException("Unknown WriteBatch op $type in $name")
                }
                seq++
            }
        }
    }

    /** Pure-Kotlin Snappy block decompressor for LevelDB SSTable blocks compressed with Snappy. */
    fun snappyUncompress(src: ByteArray): ByteArray? {
        val r = Reader(src)
        val expectedLen = r.readVarint32() ?: return null
        if (expectedLen < 0 || expectedLen > MAX_SNAPPY_OUT) return null
        val out = ByteArray(expectedLen)
        var outPos = 0
        while (r.hasMore()) {
            val tag = r.readByte() ?: return null
            when (tag and 0x03) {
                0 -> { // Literal
                    var len = (tag ushr 2) + 1
                    if (len > 60) {
                        val extraBytes = len - 60
                        if (extraBytes > 4) return null
                        var n = 0
                        for (i in 0 until extraBytes) {
                            val b = r.readByte() ?: return null
                            n = n or (b shl (i * 8))
                        }
                        len = n + 1
                    }
                    if (len <= 0 || outPos + len > expectedLen) return null
                    val lit = r.readBytes(len) ?: return null
                    System.arraycopy(lit, 0, out, outPos, len)
                    outPos += len
                }
                1 -> { // Copy with 1-byte offset
                    val len = ((tag ushr 2) and 0x07) + 4
                    val b = r.readByte() ?: return null
                    val offset = ((tag and 0xE0) shl 3) or b
                    if (!snappyCopy(out, outPos, offset, len)) return null
                    outPos += len
                }
                2 -> { // Copy with 2-byte offset
                    val len = (tag ushr 2) + 1
                    val b0 = r.readByte() ?: return null
                    val b1 = r.readByte() ?: return null
                    val offset = b0 or (b1 shl 8)
                    if (!snappyCopy(out, outPos, offset, len)) return null
                    outPos += len
                }
                3 -> { // Copy with 4-byte offset
                    val len = (tag ushr 2) + 1
                    val b0 = r.readByte() ?: return null
                    val b1 = r.readByte() ?: return null
                    val b2 = r.readByte() ?: return null
                    val b3 = r.readByte() ?: return null
                    val offset = b0 or (b1 shl 8) or (b2 shl 16) or (b3 shl 24)
                    if (!snappyCopy(out, outPos, offset, len)) return null
                    outPos += len
                }
            }
        }
        return if (outPos == expectedLen) out else null
    }

    private fun snappyCopy(out: ByteArray, outPos: Int, offset: Int, len: Int): Boolean {
        if (offset <= 0 || offset > outPos || len < 0 || outPos + len > out.size) return false
        var src = outPos - offset
        var dst = outPos
        repeat(len) { out[dst++] = out[src++] }
        return true
    }

    private fun readLittleInt(buf: ByteArray, off: Int): Int =
        (buf[off].toInt() and 0xFF) or
            ((buf[off + 1].toInt() and 0xFF) shl 8) or
            ((buf[off + 2].toInt() and 0xFF) shl 16) or
            ((buf[off + 3].toInt() and 0xFF) shl 24)

    private fun readLittleLong(buf: ByteArray, off: Int): Long {
        var v = 0L
        for (i in 0 until 8) v = v or ((buf[off + i].toLong() and 0xFFL) shl (i * 8))
        return v
    }

    private class Reader(private val data: ByteArray, private var pos: Int = 0, private val end: Int = data.size) {
        fun hasMore() = pos < end

        fun readByte(): Int? = if (pos < end) data[pos++].toInt() and 0xFF else null

        fun readBytes(n: Int): ByteArray? {
            if (n < 0 || n > end - pos) return null
            val out = data.copyOfRange(pos, pos + n)
            pos += n
            return out
        }

        fun readVarint32(): Int? {
            var res = 0
            var shift = 0
            while (shift <= 28) {
                val b = readByte() ?: return null
                res = res or ((b and 0x7F) shl shift)
                if ((b and 0x80) == 0) return res
                shift += 7
            }
            return null
        }

        fun readVarint64(): Long? {
            var res = 0L
            var shift = 0
            while (shift <= 63) {
                val b = readByte() ?: return null
                res = res or ((b.toLong() and 0x7FL) shl shift)
                if ((b and 0x80) == 0) return res
                shift += 7
            }
            return null
        }

        fun readLengthPrefixed(): ByteArray? {
            val len = readVarint32() ?: return null
            return readBytes(len)
        }
    }
}
