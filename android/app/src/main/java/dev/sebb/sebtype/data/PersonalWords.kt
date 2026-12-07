package dev.sebb.sebtype.data

import android.content.ContentValues
import android.content.Context
import android.provider.UserDictionary
import dev.sebb.sebtype.core.MozcWordSync
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.Engines
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException

/**
 * A word of the personal dictionary: Android's user dictionary, as today's app keeps it. English words are
 * plain; a 日本語 word has the locale `ja` and its reading and part of speech in [shortcut]
 * ("よみ<TAB>number", the canonical 0..44 index into [MozcWordSync.POS]).
 */
data class PersonalWord(val word: String, val frequency: Int, val locale: String?, val appId: Int, val shortcut: String?) {
    val japanese get() = locale?.substringBefore('_') == "ja"
    val reading get() = shortcut?.substringBefore('\t').orEmpty()
    val pos: Int get() = shortcut?.substringAfter('\t', "")?.toIntOrNull()?.takeIf { it in MozcWordSync.POS.indices } ?: MozcPos.NOUN

    fun json(): JSONObject = JSONObject().put("word", word).put("frequency", frequency).put("locale", locale ?: JSONObject.NULL)
        .put("appId", appId).put("shortcut", shortcut ?: JSONObject.NULL)

    companion object {
        fun japanese(reading: String, word: String, pos: Int = MozcPos.NOUN) = PersonalWord(word, 250, "ja", 0, "$reading\t$pos")

        /** The list format of today's app's backups and of the sync's `userdictionary.json` */
        fun list(text: String): List<PersonalWord> {
            val array = JSONArray(text)
            return (0 until array.length()).map { array.getJSONObject(it) }.map {
                PersonalWord(it.getString("word"), it.optInt("frequency", 250), it.optString("locale").takeIf { _ -> !it.isNull("locale") },
                    it.optInt("appId"), it.optString("shortcut").takeIf { _ -> !it.isNull("shortcut") })
            }
        }

        fun json(words: List<PersonalWord>) = JSONArray(words.map { it.json() }).toString()
    }
}

/** The personal dictionary (#14, #11), and 日本語's part of it in SebType's `ja_my_words.tsv` & `ja_imported/`. */
object PersonalWords {
    fun all(context: Context): List<PersonalWord> {
        val out = ArrayList<PersonalWord>()
        context.contentResolver.query(UserDictionary.Words.CONTENT_URI,
            arrayOf(UserDictionary.Words.WORD, UserDictionary.Words.FREQUENCY, UserDictionary.Words.LOCALE,
                UserDictionary.Words.APP_ID, UserDictionary.Words.SHORTCUT), null, null, null)?.use { c ->
            while (c.moveToNext()) out += PersonalWord(c.getString(0), c.getInt(1), c.getString(2), c.getInt(3), c.getString(4))
        }
        return out
    }

    fun add(context: Context, words: List<PersonalWord>) {
        words.forEach { w ->
            context.contentResolver.insert(UserDictionary.Words.CONTENT_URI, ContentValues().apply {
                put(UserDictionary.Words.WORD, w.word)
                put(UserDictionary.Words.FREQUENCY, w.frequency)
                put(UserDictionary.Words.LOCALE, w.locale)
                put(UserDictionary.Words.APP_ID, w.appId)
                put(UserDictionary.Words.SHORTCUT, w.shortcut)
            })
        }
        if (words.any { it.japanese }) refreshJapanese(context)
    }

    fun delete(context: Context, vararg words: PersonalWord) {
        val ids = ArrayList<Long>()
        for (word in words) context.contentResolver.query(UserDictionary.Words.CONTENT_URI,
            arrayOf(UserDictionary.Words._ID, UserDictionary.Words.LOCALE, UserDictionary.Words.SHORTCUT),
            "${UserDictionary.Words.WORD}=?", arrayOf(word.word), null)?.use { c ->
            while (c.moveToNext()) if (c.getString(1) == word.locale && c.getString(2) == word.shortcut) ids += c.getLong(0)
        }
        ids.forEach { context.contentResolver.delete(UserDictionary.Words.CONTENT_URI, "${UserDictionary.Words._ID}=$it", null) }
        if (words.any { it.japanese }) refreshJapanese(context)
    }

    /** Japanese dictionaries the user imported (#11), each kept as the file it came as. */
    fun importedDir(context: Context) = File(context.filesDir, "ja-dictionaries")

    fun importJapanese(context: Context, name: String, bytes: ByteArray) {
        if (JapaneseData.parseUserDictText(bytes).isEmpty()) throw IOException("Can't read $name")
        importedDir(context).apply { mkdirs() }.resolve(name.replace('/', '_')).writeBytes(bytes)
        refreshJapanese(context)
    }

    /**
     * Syncs 日本語's `ja_my_words.tsv` and `ja_imported/` from the personal dictionary and imported files, on
     * 日本語's thread, and reloads a running engine immediately (`deploy`) so changes take effect without restarting.
     * [starting]: 日本語 is about to start, and words added elsewhere while it was stopped (Android's settings,
     * the sync) reach it; a running engine is left alone, and files are only written when changed.
     */
    fun refreshJapanese(context: Context, starting: Boolean = false) {
        val app = context.applicationContext
        Engines.onThread(NativeCore.JAPANESE) {
            if (starting && NativeCore.running(NativeCore.JAPANESE)) return@onThread
            Engines.configure(app)
            val changed = JapaneseData.syncUserWordsFiles(
                Engines.japaneseDir(app),
                all(app),
                importedDir(app),
                starting = starting,
                legacyMozcDir = Engines.mozcDir(app),
            )
            if (changed && NativeCore.running(NativeCore.JAPANESE)) {
                NativeCore.save(NativeCore.JAPANESE)
                NativeCore.deploy(NativeCore.JAPANESE)
            }
        }
    }
}

/**
 * Canonical Japanese parts of speech (0..44, matching [MozcWordSync.POS] and `core/src/ja_store.cpp`'s
 * `parsePosType`): maps Mozc, MS-IME, ATOK, Kotoeri, English enum, and numeric POS labels.
 */
object MozcPos {
    const val NO_POS = 0
    const val NOUN = 1
    const val PROPER_NOUN = 4
    const val SUPPRESSION_WORD = 44

    private val names = MozcWordSync.POS

    private val aliases: Map<String, Int> = buildMap {
        names.forEachIndexed { i, label -> put(label, i) }
        // MS-IME / ATOK / Kotoeri Japanese aliases (matching core/src/ja_store.cpp and MS-IME/ATOK exports)
        put("普通名詞", 1)
        put("人名姓", 6)
        put("人名名", 7)
        put("地名その他", 9)
        put("さ変名詞", 10)
        put("サ変名詞", 10)
        put("形容動詞", 11)
        put("形動名詞", 11)
        put("補助記号", 14)
        put("接尾語", 22)
        put("あわ行五段", 25); put("ワ行五段", 25); put("わ行五段", 25)
        put("か行五段", 26); put("カ行五段", 26)
        put("さ行五段", 27); put("サ行五段", 27)
        put("た行五段", 28); put("タ行五段", 28)
        put("な行五段", 29); put("ナ行五段", 29)
        put("ま行五段", 30); put("マ行五段", 30)
        put("ら行五段", 31); put("ラ行五段", 31)
        put("が行五段", 32); put("ガ行五段", 32)
        put("ば行五段", 33); put("バ行五段", 33)
        put("は行四段", 34); put("ハ行四段", 34)
        put("一段動詞", 35); put("一段", 35)
        put("カ変動詞", 36); put("カ変", 36); put("か変", 36)
        put("サ変動詞", 37); put("サ変", 37); put("さ変", 37)
        put("ザ変動詞", 38); put("ザ変", 38); put("ざ変", 38)
        put("ラ変動詞", 39); put("ラ変", 39); put("ら変", 39)
        put("慣用句", 43)
        put("変換抑止", 44)
        // English enum names
        put("NO_POS", 0); put("NOUN", 1); put("ABBREVIATION", 2); put("SUGGESTION_ONLY", 3)
        put("PROPER_NOUN", 4); put("PERSONAL_NAME", 5); put("FAMILY_NAME", 6); put("FIRST_NAME", 7)
        put("ORGANIZATION_NAME", 8); put("PLACE_NAME", 9); put("SA_IRREGULAR_CONJUGATION_NOUN", 10)
        put("ADJECTIVE_VERBAL_NOUN", 11); put("NUMBER", 12); put("ALPHABET", 13); put("SYMBOL", 14)
        put("EMOTICON", 15); put("ADVERB", 16); put("PRENOUN_ADJECTIVAL", 17); put("CONJUNCTION", 18)
        put("INTERJECTION", 19); put("PREFIX", 20); put("COUNTER_SUFFIX", 21); put("GENERIC_SUFFIX", 22)
        put("PERSON_NAME_SUFFIX", 23); put("PLACE_NAME_SUFFIX", 24); put("ADJECTIVE", 40)
        put("SENTENCE_ENDING_PARTICLE", 41); put("PUNCTUATION", 42); put("FREE_STANDING_WORD", 43)
        put("SUPPRESSION_WORD", 44)
    }

    fun name(pos: Int): String = names.getOrElse(pos) { names[NOUN] }

    /** Maps a Mozc/MS-IME/ATOK/Kotoeri/numeric POS label to 0..44; unknown names default to [NOUN]. */
    fun of(name: String): Int {
        // Strip Mozc ":locale" suffixes (e.g. "名詞:en") and ATOK "*" / "$" markers before lookup.
        val cleaned = name.trim().substringBefore(':').trimEnd('*', '$').trim()
        if (cleaned.isEmpty()) return NOUN
        cleaned.toIntOrNull()?.takeIf { it in names.indices }?.let { return it }
        aliases[cleaned]?.let { return it }
        return when {
            "抑制" in cleaned || "抑止" in cleaned -> SUPPRESSION_WORD
            "顔文字" in cleaned -> 15
            "人名" in cleaned -> 5
            "地名" in cleaned -> 9
            "組織" in cleaned || "団体" in cleaned -> 8
            "固有" in cleaned -> PROPER_NOUN
            "短縮" in cleaned -> 2
            "副詞" in cleaned -> 16
            "連体詞" in cleaned -> 17
            "接続詞" in cleaned -> 18
            "感動詞" in cleaned -> 19
            "接頭" in cleaned -> 20
            "助数詞" in cleaned -> 21
            "接尾" in cleaned -> 22
            "ワ行五段" in cleaned || "わ行五段" in cleaned -> 25
            "カ行五段" in cleaned || "か行五段" in cleaned -> 26
            "サ行五段" in cleaned || "さ行五段" in cleaned -> 27
            "タ行五段" in cleaned || "た行五段" in cleaned -> 28
            "ナ行五段" in cleaned || "な行五段" in cleaned -> 29
            "マ行五段" in cleaned || "ま行五段" in cleaned -> 30
            "ラ行五段" in cleaned || "ら行五段" in cleaned -> 31
            "ガ行五段" in cleaned || "が行五段" in cleaned -> 32
            "バ行五段" in cleaned || "ば行五段" in cleaned -> 33
            "ハ行四段" in cleaned || "は行四段" in cleaned -> 34
            "一段" in cleaned -> 35
            "カ変" in cleaned || "か変" in cleaned -> 36
            "サ変" in cleaned || "さ変" in cleaned -> if ("名詞" in cleaned) 10 else 37
            "ザ変" in cleaned || "ざ変" in cleaned -> 38
            "ラ変" in cleaned || "ら変" in cleaned -> 39
            "形容動詞" in cleaned -> 11
            "形容詞" in cleaned -> 40
            "終助詞" in cleaned -> 41
            "句読点" in cleaned -> 42
            else -> NOUN
        }
    }
}
