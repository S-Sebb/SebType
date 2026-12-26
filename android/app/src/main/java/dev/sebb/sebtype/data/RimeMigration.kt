package dev.sebb.sebtype.data

import android.content.Context
import android.util.Log
import dev.sebb.sebtype.Engines
import dev.sebb.sebtype.core.NativeClient
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException

/**
 * Thin Kotlin shim over Rust `sebtype-client` (`NativeClient`) for v0.3.x Rime -> `PinyinStore`
 * upgrade migration (LevelDB SSTable/WAL/MANIFEST + Snappy + CRC32C, `custom_phrase.txt`,
 * `*.dict.yaml`, learned TSV/snapshots, fuzzy YAML, and INI helpers, #564, #923 Phase 3A).
 */
object RimeMigration {
    private const val TAG = "SebType"
    const val MARKER = ".sebtype-zh-migrated"
    const val FUZZY_MARKER = ".sebtype-fuzzy-migrated"
    const val ZH_LEARNED_HEADER = "# SebType zh_learned 1\n"
    const val RIME_USERDB_HEADER = "# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1\n#@/tick\t1\n"
    const val EARLIEST_TIME = 1577836800L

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

    internal fun encodeLearnedEntries(entries: Collection<LearnedEntry>): String = JSONArray().apply {
        for (e in entries) {
            put(JSONObject().apply {
                put("code", e.code)
                put("text", e.text)
                put("commits", e.commits.toLong())
                put("last_time", e.lastTime)
                put("deleted", e.deleted)
            })
        }
    }.toString()

    internal fun decodeLearnedEntries(json: String): List<LearnedEntry> {
        val arr = JSONArray(json)
        return List(arr.length()) { i -> decodeLearnedEntry(arr.getJSONObject(i)) }
    }

    private fun decodeLearnedEntry(o: JSONObject) = LearnedEntry(
        code = o.getString("code"),
        text = o.getString("text"),
        commits = o.getLong("commits").toInt(),
        lastTime = o.getLong("last_time"),
        deleted = o.optBoolean("deleted", false),
    )

    internal fun decodeChineseWords(json: String): List<ChineseWord> {
        val arr = JSONArray(json)
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            ChineseWord(o.getString("word"), o.getString("pinyin"))
        }
    }

    internal fun encodeChineseWords(words: List<ChineseWord>): String = JSONArray().apply {
        for (w in words) put(JSONObject().put("word", w.word).put("pinyin", w.pinyin))
    }.toString()

    fun migrateIfNeeded(context: Context): MigrationResult {
        val app = context.applicationContext
        return synchronized(migrationLock) {
            try {
                migrateUserDir(Engines.userDir(app), File(app.noBackupFilesDir, "rime"))
            } catch (e: Exception) {
                runCatching { Log.w(TAG, "Rime migration deferred after error: ${e.message}") }
                MigrationResult.FAILED
            }
        }
    }

    fun resetMarker(userDir: File) {
        File(userDir, MARKER).delete()
        File(userDir, FUZZY_MARKER).delete()
    }

    @Throws(IOException::class)
    fun migrateUserDir(
        userDir: File,
        legacySharedDir: File? = null,
        nowSec: Long = System.currentTimeMillis() / 1000L,
    ): MigrationResult = synchronized(migrationLock) {
        val res = NativeClient.rimeMigrateUserDir(userDir.path, legacySharedDir?.path, nowSec)
        when {
            res == "ALREADY_DONE" -> MigrationResult.ALREADY_DONE
            res == "MIGRATED" -> MigrationResult.MIGRATED
            res.startsWith("ERR:") -> throw IOException(res.removePrefix("ERR:"))
            else -> throw IOException("Rime migration failed: $res")
        }
    }

    fun parseLegacyCustomPhrases(text: String): List<ChineseWord>? =
        NativeClient.rimeParseLegacyCustomPhrases(text)?.let(::decodeChineseWords)

    fun formatMyWords(words: List<ChineseWord>): String =
        NativeClient.rimeFormatMyWords(encodeChineseWords(words))

    fun normalizeLineEndings(text: String): String = text.replace("\r\n", "\n").replace('\r', '\n')

    fun parseYamlColumns(headerLines: List<String>): List<String>? =
        NativeClient.rimeParseYamlColumns(headerLines.toTypedArray())?.toList()

    @Throws(IOException::class)
    fun convertWordList(text: String): String {
        val res = NativeClient.rimeConvertWordList(text)
        return when {
            res.startsWith("OK:") -> res.removePrefix("OK:")
            res.startsWith("UNSUPPORTED:") -> throw UnsupportedWordListException(res.removePrefix("UNSUPPORTED:"))
            else -> throw IOException(res)
        }
    }

    fun parseRimeEntry(codeRaw: String, textRaw: String, meta: String, nowSec: Long): LearnedEntry? =
        NativeClient.rimeParseEntry(codeRaw, textRaw, meta, nowSec)?.let { decodeLearnedEntry(JSONObject(it)) }

    fun parseRimeUserdbText(content: String, nowSec: Long): List<LearnedEntry> =
        decodeLearnedEntries(NativeClient.rimeParseUserdbText(content, nowSec))

    fun parseLearnedTsv(content: String): List<LearnedEntry> =
        decodeLearnedEntries(NativeClient.rimeParseLearnedTsv(content))

    fun formatLearnedTsv(entries: Collection<LearnedEntry>): String =
        NativeClient.rimeFormatLearnedTsv(encodeLearnedEntries(entries))

    fun formatRimeUserdbSnapshot(entries: Collection<LearnedEntry>): String =
        NativeClient.rimeFormatUserdbSnapshot(encodeLearnedEntries(entries))

    fun mergeLearnedEntries(
        existing: List<LearnedEntry>,
        incoming: List<LearnedEntry>,
        overwriteExisting: Boolean,
        nowSec: Long = System.currentTimeMillis() / 1000L,
    ): List<LearnedEntry> = decodeLearnedEntries(
        NativeClient.rimeMergeLearnedEntries(
            encodeLearnedEntries(existing),
            encodeLearnedEntries(incoming),
            overwriteExisting,
            nowSec,
        ),
    )

    fun iniValue(ini: String, section: String, key: String): String? =
        NativeClient.confIniValue(ini, section, key)

    fun resolveMigratedFuzzy(
        userDir: File,
        confFuzzyValue: String?,
        prefFuzzyValue: String,
    ): Set<ChineseData.Fuzzy>? {
        val mask = NativeClient.rimeResolveMigratedFuzzy(userDir.path, confFuzzyValue, prefFuzzyValue)
        return if (mask < 0) null else ChineseData.Fuzzy.fromMask(mask)
    }

    fun parseFuzzyFromRimeCustomYaml(yaml: String): Set<ChineseData.Fuzzy> =
        ChineseData.Fuzzy.fromMask(NativeClient.rimeParseFuzzyFromYaml(yaml))

    internal fun readInstallationId(userDir: File): String? =
        NativeClient.rimeReadInstallationId(userDir.path)

    internal fun crc32c(data: ByteArray, offset: Int = 0, length: Int = data.size - offset): Int =
        NativeClient.leveldbCrc32c(data, offset, length)

    internal fun maskCrc(crc: Int): Int = NativeClient.leveldbMaskCrc(crc)

    @Throws(IOException::class)
    fun readLevelDb(dbDir: File): Map<String, String> {
        val res = NativeClient.leveldbReadDb(dbDir.path)
        if (res.startsWith("ERR:")) throw IOException(res.removePrefix("ERR:"))
        val obj = JSONObject(res.removePrefix("OK:"))
        val out = LinkedHashMap<String, String>(obj.length())
        for (k in obj.keys()) out[k] = obj.getString(k)
        return out
    }

    fun snappyUncompress(src: ByteArray): ByteArray? = NativeClient.leveldbSnappyUncompress(src)
}
