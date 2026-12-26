package dev.sebb.sebtype.data

import dev.sebb.sebtype.core.NativeClient
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.nio.charset.Charset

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
 * Thin Kotlin shim over Rust `sebtype-client` (`NativeClient`) for SebType's native Japanese
 * engine (`KanaKanjiEngine`, #565, #923 Phase 3A). Keeps only the OS Shift-JIS/CP932 charset
 * fallback in Kotlin so `libsebtype.so` stays free of legacy codepage tables.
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

    fun katakanaToHiragana(s: String): String = NativeClient.jaKatakanaToHiragana(s)

    internal fun trimIncompleteUtf8Tail(raw: ByteArray, start: Int = 0): Int =
        NativeClient.jaTrimIncompleteUtf8Tail(raw, start)

    internal fun decodeShiftJis(raw: ByteArray): String {
        val sjis = runCatching { Charset.forName("MS932") }.getOrElse {
            runCatching { Charset.forName("Shift_JIS") }.getOrDefault(Charsets.UTF_8)
        }
        return String(raw, sjis)
    }

    fun decodeUserDictText(raw: ByteArray, truncated: Boolean = false): String =
        NativeClient.jaDecodeUserDictUnicode(raw, truncated) ?: decodeShiftJis(raw)

    internal fun parseCsvLine(line: String): List<String> =
        NativeClient.jaParseCsvLine(line).toList()

    private fun decodeUserWords(json: String): List<JapaneseUserWord> {
        val arr = JSONArray(json)
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            JapaneseUserWord(
                reading = o.getString("reading"),
                surface = o.getString("surface"),
                pos = o.optInt("pos", MozcPos.NOUN),
                comment = o.optString("comment", ""),
            )
        }
    }

    private fun encodeUserWords(words: List<JapaneseUserWord>): String = JSONArray().apply {
        for (w in words) {
            put(JSONObject().apply {
                put("reading", w.reading)
                put("surface", w.surface)
                put("pos", w.pos)
                put("comment", w.comment)
            })
        }
    }.toString()

    private fun decodeLearnedEntries(json: String): List<JaLearnedEntry> {
        val arr = JSONArray(json)
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            JaLearnedEntry(
                reading = o.getString("reading"),
                surface = o.getString("surface"),
                commits = o.getInt("commits"),
                lastTime = o.getLong("last_time"),
                deleted = o.optBoolean("deleted", false),
            )
        }
    }

    private fun encodeLearnedEntries(entries: List<JaLearnedEntry>): String = JSONArray().apply {
        for (e in entries) {
            put(JSONObject().apply {
                put("reading", e.reading)
                put("surface", e.surface)
                put("commits", e.commits)
                put("last_time", e.lastTime)
                put("deleted", e.deleted)
            })
        }
    }.toString()

    fun parseUserDictText(raw: ByteArray): List<JapaneseUserWord> = parseUserDictText(decodeUserDictText(raw))

    fun parseUserDictText(text: String): List<JapaneseUserWord> =
        decodeUserWords(NativeClient.jaParseUserDictText(text))

    fun formatUserWordsTsv(words: List<JapaneseUserWord>): String =
        NativeClient.jaFormatUserWordsTsv(encodeUserWords(words))

    internal fun parseMozcUserDictionaryDb(bytes: ByteArray): List<Pair<String, List<JapaneseUserWord>>> {
        val arr = JSONArray(NativeClient.jaParseMozcUserDictionaryDb(bytes))
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            o.getString("name") to decodeUserWords(o.getJSONArray("entries").toString())
        }
    }

    fun syncUserWordsFiles(
        jaDir: File,
        personalWords: List<PersonalWord>,
        importedDir: File,
        starting: Boolean = false,
        legacyMozcDir: File? = null,
    ): Boolean {
        val jaWords = personalWords
            .filter { it.japanese && it.reading.isNotBlank() && it.word.isNotBlank() }
            .map { JapaneseUserWord(it.reading, it.word, it.pos) }
        val sources = importedDir.listFiles().orEmpty().filter { it.isFile }.sortedBy { it.name }
        val names = Array(sources.size) { sources[it].name }
        val texts = Array(sources.size) { decodeUserDictText(sources[it].readBytes()) }
        val rc = NativeClient.jaSyncUserWordsFiles(
            jaDir.path,
            encodeUserWords(jaWords),
            names,
            texts,
            starting,
            legacyMozcDir?.path,
        )
        if (rc < 0) throw IOException("can't sync Japanese user words in ${jaDir.path}")
        return rc > 0
    }

    fun parseLearnedTsv(text: String): List<JaLearnedEntry> =
        decodeLearnedEntries(NativeClient.jaParseLearnedTsv(text))

    fun parseMozcLearnedTxt(text: String): List<JaLearnedEntry> =
        decodeLearnedEntries(NativeClient.jaParseMozcLearnedTxt(text))

    fun formatLearnedTsv(entries: List<JaLearnedEntry>): String =
        NativeClient.jaFormatLearnedTsv(encodeLearnedEntries(entries))

    fun formatMozcLearnedTxt(entries: List<JaLearnedEntry>): String =
        NativeClient.jaFormatMozcLearnedTxt(encodeLearnedEntries(entries))

    fun parseForgotten(text: String): JaForgottenState {
        val o = JSONObject(NativeClient.jaParseForgotten(text))
        val devsObj = o.optJSONObject("devices")
        val devs = LinkedHashMap<String, Long>()
        if (devsObj != null) {
            for (k in devsObj.keys()) devs[k] = devsObj.getLong(k)
        }
        return JaForgottenState(o.optLong("here", 0L), devs)
    }

    fun readOwnLearned(jaDir: File, legacyMozcDir: File? = null): List<JaLearnedEntry> =
        decodeLearnedEntries(NativeClient.jaReadOwnLearned(jaDir.path, legacyMozcDir?.path))
}
