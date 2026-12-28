package dev.sebb.sebtype.data

import android.content.ContentValues
import android.content.Context
import android.provider.UserDictionary
import dev.sebb.sebtype.Engines
import dev.sebb.sebtype.core.MozcWordSync
import dev.sebb.sebtype.core.NativeClient
import dev.sebb.sebtype.core.NativeCore
import org.json.JSONArray
import org.json.JSONException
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
            val normalized = NativeClient.personalWordsParseJson(text) ?: throw JSONException("invalid personal words JSON")
            return decodeArray(JSONArray(normalized))
        }

        internal fun decodeArray(array: JSONArray): List<PersonalWord> =
            (0 until array.length()).map { array.getJSONObject(it) }.map {
                PersonalWord(
                    it.getString("word"),
                    it.optInt("frequency", 250),
                    it.optString("locale").takeIf { _ -> !it.isNull("locale") },
                    it.optInt("appId"),
                    it.optString("shortcut").takeIf { _ -> !it.isNull("shortcut") },
                )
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

    fun update(context: Context, old: PersonalWord, next: PersonalWord): Boolean {
        val ids = ArrayList<Long>()
        context.contentResolver.query(
            UserDictionary.Words.CONTENT_URI,
            arrayOf(UserDictionary.Words._ID, UserDictionary.Words.LOCALE, UserDictionary.Words.SHORTCUT),
            "${UserDictionary.Words.WORD}=?",
            arrayOf(old.word),
            null,
        )?.use { c ->
            while (c.moveToNext()) {
                if (c.getString(1) == old.locale && c.getString(2) == old.shortcut) ids += c.getLong(0)
            }
        }
        val targetId = ids.firstOrNull() ?: return false
        val values = ContentValues().apply {
            put(UserDictionary.Words.WORD, next.word)
            put(UserDictionary.Words.FREQUENCY, next.frequency)
            put(UserDictionary.Words.LOCALE, next.locale)
            put(UserDictionary.Words.APP_ID, next.appId)
            put(UserDictionary.Words.SHORTCUT, next.shortcut)
        }
        val updated = context.contentResolver.update(
            UserDictionary.Words.CONTENT_URI,
            values,
            "${UserDictionary.Words._ID}=?",
            arrayOf(targetId.toString()),
        )
        if (updated <= 0) return false
        for (dupId in ids.drop(1)) {
            context.contentResolver.delete(
                UserDictionary.Words.CONTENT_URI,
                "${UserDictionary.Words._ID}=?",
                arrayOf(dupId.toString()),
            )
        }
        if (old.japanese || next.japanese) refreshJapanese(context)
        return true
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
 * Thin Kotlin wrapper over Rust `sebtype-client::mozc::parse_pos_type_full` (`NativeClient`)
 * for canonical Japanese parts of speech (0..44, #565, #923 Phase 3A).
 */
object MozcPos {
    const val NO_POS = 0
    const val NOUN = 1
    const val PROPER_NOUN = 4
    const val SUPPRESSION_WORD = 44

    fun name(pos: Int): String = NativeClient.jaPosName(pos)

    fun of(name: String): Int = NativeClient.jaPosOf(name)
}
