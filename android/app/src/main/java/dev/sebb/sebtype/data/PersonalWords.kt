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
            val changed = JapaneseData.syncUserWordsFiles(Engines.japaneseDir(app), all(app), importedDir(app), starting)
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
        // MS-IME / ATOK / Kotoeri Japanese aliases (matching core/src/ja_store.cpp)
        put("普通名詞", 1)
        put("地名その他", 9)
        put("さ変名詞", 10)
        put("サ変名詞", 10)
        put("形容動詞", 11)
        put("接尾語", 22)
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
        val trimmed = name.trim()
        if (trimmed.isEmpty()) return NOUN
        trimmed.toIntOrNull()?.takeIf { it in names.indices }?.let { return it }
        aliases[trimmed]?.let { return it }
        return when {
            "抑制" in trimmed -> SUPPRESSION_WORD
            "顔文字" in trimmed -> 15
            "人名" in trimmed -> 5
            "地名" in trimmed -> 9
            "組織" in trimmed || "団体" in trimmed -> 8
            "固有" in trimmed -> PROPER_NOUN
            "短縮" in trimmed -> 2
            "副詞" in trimmed -> 16
            else -> NOUN
        }
    }
}
