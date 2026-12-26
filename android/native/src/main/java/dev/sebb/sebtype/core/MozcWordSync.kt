package dev.sebb.sebtype.core

import org.json.JSONArray
import org.json.JSONObject

/**
 * Thin Kotlin wrapper over Rust `sebtype-client` (`NativeClient`) for 3-way merge of
 * `mozc_dictionary.txt` and `zh_my_words.userdb.txt` (#272, #273, #923 Phase 3A).
 */
object MozcWordSync {
    /** Mozc's part of speech for a name it doesn't know. */
    const val NOUN = "名詞"
    /** Mozc's parts of speech, by its `PosType` numbers, under the names its export uses. */
    val POS = listOf(
        "品詞なし", "名詞", "短縮よみ", "サジェストのみ", "固有名詞", "人名", "姓", "名", "組織", "地名", "名詞サ変", "名詞形動", "数",
        "アルファベット", "記号", "顔文字", "副詞", "連体詞", "接続詞", "感動詞", "接頭語", "助数詞", "接尾一般", "接尾人名", "接尾地名",
        "動詞ワ行五段", "動詞カ行五段", "動詞サ行五段", "動詞タ行五段", "動詞ナ行五段", "動詞マ行五段", "動詞ラ行五段", "動詞ガ行五段",
        "動詞バ行五段", "動詞ハ行四段", "動詞一段", "動詞カ変", "動詞サ変", "動詞ザ変", "動詞ラ変", "形容詞", "終助詞", "句読点", "独立語",
        "抑制単語",
    )

    data class Entry(
        val reading: String, val word: String, val pos: String,
        val comment: String = "", val time: Long = 0, val deleted: Boolean = false,
    ) {
        val key get() = reading to word

        /** Whether this change wins over [other]: the newer, an addition on a tie, then a fixed order. */
        fun beats(other: Entry) = compareValuesBy(this, other, { it.time }, { !it.deleted }, { it.pos }) > 0
    }

    private fun posIndex(name: String): Int = POS.indexOf(name).takeIf { it >= 0 } ?: 1

    internal fun encodeEntries(entries: Collection<Entry>): String = JSONArray().apply {
        for (e in entries) {
            put(JSONObject().apply {
                put("reading", e.reading)
                put("word", e.word)
                put("pos", posIndex(e.pos))
                put("comment", e.comment)
                put("time", e.time)
                put("deleted", e.deleted)
            })
        }
    }.toString()

    internal fun decodeEntries(json: String): List<Entry> {
        val arr = JSONArray(json)
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            val p = o.optInt("pos", 1)
            Entry(
                reading = o.getString("reading"),
                word = o.getString("word"),
                pos = POS.getOrElse(p) { NOUN },
                comment = o.optString("comment", ""),
                time = o.optLong("time", 0L),
                deleted = o.optBoolean("deleted", false),
            )
        }
    }

    fun parse(bytes: ByteArray): Map<Pair<String, String>, Entry> =
        decodeEntries(NativeClient.wordSyncParse(bytes)).associateByTo(HashMap()) { it.key }

    /** Sorted, so an unchanged dictionary uploads nothing. */
    fun format(entries: Collection<Entry>): ByteArray =
        NativeClient.wordSyncFormat(encodeEntries(entries))

    fun stamp(own: Map<Pair<String, String>, Entry>?, words: List<Entry>, now: Long): MutableMap<Pair<String, String>, Entry> {
        val ownJson = own?.values?.let(::encodeEntries)
        val wordsJson = encodeEntries(words)
        return decodeEntries(NativeClient.wordSyncStamp(ownJson, wordsJson, now))
            .associateByTo(HashMap()) { it.key }
    }

    fun merge(own: MutableMap<Pair<String, String>, Entry>, new: ByteArray, old: ByteArray?): List<Entry> {
        val res = JSONObject(NativeClient.wordSyncMerge(encodeEntries(own.values), new, old))
        own.clear()
        for (e in decodeEntries(res.getJSONArray("own").toString())) own[e.key] = e
        return decodeEntries(res.getJSONArray("changes").toString())
    }
}
