package dev.sebb.sebtype.sync

import android.content.Context
import dev.sebb.sebtype.core.ChineseWordSync
import dev.sebb.sebtype.core.MozcWordSync
import dev.sebb.sebtype.core.NativeClient
import dev.sebb.sebtype.data.ChineseData
import dev.sebb.sebtype.data.ChineseWord
import dev.sebb.sebtype.data.MozcPos
import dev.sebb.sebtype.data.PersonalWord
import dev.sebb.sebtype.data.PersonalWords
import org.json.JSONArray
import java.io.File
import kotlin.coroutines.resume
import kotlin.coroutines.suspendCoroutine

/**
 * Thin Kotlin shim over Rust `sebtype-client` (`NativeClient`) for personal dictionary sync (#14, #272, #273, #923 Phase 3A).
 */
object PersonalDictionarySync {
    const val MOZC_FILE = "mozc_dictionary.txt"
    const val WORDS_FILE = "userdictionary.json"
    val FILES = setOf(MOZC_FILE, WORDS_FILE, ChineseWordSync.FILE)

    private fun PersonalWord.entry() = MozcWordSync.Entry(reading, word, MozcPos.name(pos))

    fun ownMozc(own: File, words: List<PersonalWord>, now: Long = System.currentTimeMillis()): MutableMap<Pair<String, String>, MozcWordSync.Entry> {
        val before = own.takeIf { it.isFile }?.readBytes()?.let(MozcWordSync::parse)
        return MozcWordSync.stamp(before, words.filter { it.japanese }.map { it.entry() }, now).also { save(own, it) }
    }

    private fun save(own: File, entries: Map<Pair<String, String>, MozcWordSync.Entry>) =
        ChineseWordSync.replace(own, MozcWordSync.format(entries.values))

    fun wordsFile(words: List<PersonalWord>): ByteArray =
        NativeClient.personalWordsOtherFile(PersonalWord.json(words))

    fun newWords(new: ByteArray, old: ByteArray?, own: List<PersonalWord>): List<PersonalWord> =
        PersonalWord.decodeArray(JSONArray(NativeClient.personalWordsDiffNew(new, old, PersonalWord.json(own))))

    class JapaneseChanges(
        val removed: List<PersonalWord>, val added: List<PersonalWord>,
        private val own: File, private val merged: Map<Pair<String, String>, MozcWordSync.Entry>,
    ) {
        fun save() = PersonalDictionarySync.save(own, merged)
    }

    fun japaneseChanges(own: File, have: List<PersonalWord>, new: ByteArray, old: ByteArray?): JapaneseChanges {
        val entries = ownMozc(own, have)
        val changes = MozcWordSync.merge(entries, new, old)
        val keys = changes.map { it.key }.toSet()
        return JapaneseChanges(
            have.filter { it.japanese && it.reading to it.word in keys },
            changes.filter { !it.deleted }.map { PersonalWord.japanese(it.reading, it.word, MozcPos.of(it.pos)) },
            own,
            entries,
        )
    }

    private fun ownFile(context: Context) = File(context.noBackupFilesDir, "sync/$MOZC_FILE")
    private fun ownChinese(context: Context) = File(context.noBackupFilesDir, "sync/${ChineseWordSync.FILE}")
    private fun chineseWords(context: Context) = ChineseData.savedWords(context)?.map { it.pinyin to it.word }

    fun dropOldChineseCopies(context: Context, sync: File) = ChineseWordSync.dropOldCopies(ownChinese(context), sync)

    fun snapshots(context: Context): Map<String, ByteArray> {
        val words = PersonalWords.all(context)
        return mapOf(
            MOZC_FILE to MozcWordSync.format(ownMozc(ownFile(context), words).values),
            WORDS_FILE to wordsFile(words),
            ChineseWordSync.FILE to MozcWordSync.format(ChineseWordSync.ownEntries(ownChinese(context), chineseWords(context)).values),
        )
    }

    suspend fun takeIn(context: Context, name: String, new: ByteArray, old: ByteArray?) {
        if (name == ChineseWordSync.FILE) {
            val first = ChineseWordSync.changes(ownChinese(context), chineseWords(context), new, old)
            if (first.words == null) { first.save(); return }
            lateinit var changes: ChineseWordSync.Changes
            suspendCoroutine { c ->
                ChineseData.editMyWords(context, { have ->
                    changes = ChineseWordSync.changes(ownChinese(context), have?.map { it.pinyin to it.word }, new, old)
                    changes.words?.map { ChineseWord(it.second, it.first) }
                }, after = { changes.save() }) { c.resume(it) }
            }
            return
        }
        if (name != MOZC_FILE) {
            newWords(new, old, PersonalWords.all(context)).takeIf { it.isNotEmpty() }?.let { PersonalWords.add(context, it) }
            return
        }
        val changes = japaneseChanges(ownFile(context), PersonalWords.all(context), new, old)
        if (changes.removed.isNotEmpty()) PersonalWords.delete(context, *changes.removed.toTypedArray())
        if (changes.added.isNotEmpty()) PersonalWords.add(context, changes.added)
        changes.save()
    }
}
