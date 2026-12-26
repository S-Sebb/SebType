package dev.sebb.sebtype.data

import android.content.Context
import dev.sebb.sebtype.Engines
import dev.sebb.sebtype.core.ChineseWordSync
import dev.sebb.sebtype.core.NativeClient
import dev.sebb.sebtype.sync.Sync
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.util.concurrent.CountDownLatch

/** One of the user's own 中文 words: the word and the pinyin that brings it up first. */
data class ChineseWord(val word: String, val pinyin: String)

/**
 * Thin Kotlin shim over Rust `sebtype-client` (`NativeClient`) for 中文's user data in
 * [Engines.userDir] (`zh_my_words.tsv`, `zh_user_words.tsv`, `zh_learned.tsv`, `wb86_learned.tsv`, #564).
 */
object ChineseData {
    const val MY_WORDS = "zh_my_words.tsv"
    const val USER_WORDS = "zh_user_words.tsv"
    const val LEARNED = "zh_learned.tsv"
    const val WUBI_LEARNED = "wb86_learned.tsv"
    const val WUBI_LEARNED_HEADER = "# SebType wb86_learned 1\n"
    private const val LEGACY_PHRASES = "custom_phrase.txt"

    fun normalizePinyin(text: String) = NativeClient.rimeNormalizePinyin(text)

    fun isValid(word: String, pinyin: String) = NativeClient.rimeIsValidWord(word, pinyin)

    fun myWords(context: Context): List<ChineseWord> = savedWords(context).orEmpty()

    /** The words, or null before they were first saved here (the sync then has none to tell, #272). */
    fun savedWords(context: Context): List<ChineseWord>? {
        val dir = Engines.userDir(context)
        val file = File(dir, MY_WORDS)
        if (file.isFile) {
            return RimeMigration.decodeChineseWords(NativeClient.rimeParseMyWordsTsv(file.readText()))
        }
        val legacy = File(dir, LEGACY_PHRASES).takeIf { it.isFile } ?: return null
        return RimeMigration.parseLegacyCustomPhrases(legacy.readText())
    }

    fun editMyWords(
        context: Context, change: (List<ChineseWord>?) -> List<ChineseWord>?, after: () -> Unit = {}, done: (Boolean) -> Unit = {},
    ) = Engines.whileChineseStopped(context, block = {
        RimeMigration.migrateIfNeeded(context)
        change(savedWords(context))?.let { words ->
            ChineseWordSync.replace(File(Engines.userDir(context), MY_WORDS), RimeMigration.formatMyWords(words).toByteArray())
        }
        after()
    }, done = done)

    fun forget(context: Context, done: (Boolean) -> Unit = {}) {
        val app = context.applicationContext
        Engines.forgetChinese(app, cleanup = {
            Engines.userDir(app).walkBottomUp()
                .filter {
                    it.name.endsWith(".userdb") ||
                        it.name.endsWith(".migrated") ||
                        (it.name.endsWith(".userdb.txt") && it.name != ChineseWordSync.FILE)
                }
                .forEach { it.deleteRecursively() }
            Sync.onChineseCommit(app)
        }, done = done)
    }

    fun forgetWubi(context: Context, done: (Boolean) -> Unit = {}) {
        val app = context.applicationContext
        Engines.forgetWubi(app) { ok ->
            if (ok) Sync.onWubiCommit(app)
            done(ok)
        }
    }

    fun parseWubiLearnedTsv(content: String): List<RimeMigration.LearnedEntry> =
        RimeMigration.decodeLearnedEntries(NativeClient.rimeParseWubiLearnedTsv(content))

    fun formatWubiLearnedTsv(entries: Collection<RimeMigration.LearnedEntry>): String =
        NativeClient.rimeFormatWubiLearnedTsv(RimeMigration.encodeLearnedEntries(entries))

    /** Fuzzy pinyin pairs matching `sebtype-client::rime::FUZZY_NAMES`. */
    enum class Fuzzy(val label: String) {
        Z_ZH("z = zh"),
        C_CH("c = ch"),
        S_SH("s = sh"),
        L_N("l = n"),
        F_H("f = h"),
        R_L("r = l"),
        K_G("k = g"),
        AN_ANG("an = ang"),
        EN_ENG("en = eng"),
        IN_ING("in = ing"),
        IAN_IANG("ian = iang"),
        UAN_UANG("uan = uang");

        val confName: String get() = name.lowercase()

        companion object {
            internal fun fromMask(mask: Int): Set<Fuzzy> =
                entries.filterIndexed { i, _ -> (mask and (1 shl i)) != 0 }.toSet()

            private fun toMask(fuzzy: Set<Fuzzy>): Int =
                entries.foldIndexed(0) { i, acc, f -> if (f in fuzzy) acc or (1 shl i) else acc }

            fun of(names: String): Set<Fuzzy> = fromMask(NativeClient.rimeParseFuzzyNames(names))
            fun names(fuzzy: Set<Fuzzy>): String = NativeClient.rimeFormatFuzzyNames(toMask(fuzzy), true)
            fun confValue(fuzzy: Set<Fuzzy>): String = NativeClient.rimeFormatFuzzyNames(toMask(fuzzy), false)
        }
    }

    fun setFuzzy(context: Context, fuzzy: Set<Fuzzy>, done: (Boolean) -> Unit = {}) {
        val app = context.applicationContext
        Engines.changeSettings(
            app,
            "[Chinese]\nFuzzy=${Fuzzy.confValue(fuzzy)}\n",
            afterSave = {
                val userDir = Engines.userDir(app)
                File(userDir, "rime_ice.custom.yaml").delete()
                runCatching { ChineseWordSync.replace(File(userDir, RimeMigration.FUZZY_MARKER), "1\n".toByteArray()) }
            },
        ) { done(true) }
    }

    fun importWordList(context: Context, list: InputStream, done: (Boolean) -> Unit = {}) {
        val raw = list.bufferedReader(Charsets.UTF_8).readText()
        Engines.whileChineseStopped(context, block = {
            val text = RimeMigration.convertWordList(raw)
            if (RimeMigration.migrateIfNeeded(context) == RimeMigration.MigrationResult.FAILED) {
                throw IOException("Rime migration failed")
            }
            ChineseWordSync.replace(File(Engines.userDir(context), USER_WORDS), text.toByteArray(Charsets.UTF_8))
        }, done = done)
    }

    fun importLearnedWords(context: Context, snapshot: InputStream): Boolean {
        val text = snapshot.bufferedReader(Charsets.UTF_8).readText().removePrefix("\uFEFF")
        val nowSec = System.currentTimeMillis() / 1000L
        val incoming = if (text.startsWith("# SebType zh_learned 1")) {
            RimeMigration.parseLearnedTsv(text)
        } else {
            RimeMigration.parseRimeUserdbText(text, nowSec)
        }
        val app = context.applicationContext
        val done = CountDownLatch(1)
        var ok = false
        Engines.whileChineseStopped(app, block = {
            if (RimeMigration.migrateIfNeeded(app) == RimeMigration.MigrationResult.FAILED) {
                throw IOException("Rime migration failed")
            }
            val file = File(Engines.userDir(app), LEARNED)
            val existing = if (file.isFile) RimeMigration.parseLearnedTsv(file.readText()) else emptyList()
            val merged = RimeMigration.mergeLearnedEntries(existing, incoming, overwriteExisting = true, nowSec = nowSec)
            ChineseWordSync.replace(file, RimeMigration.formatLearnedTsv(merged).toByteArray(Charsets.UTF_8))
            Sync.onChineseCommit(app)
        }, done = { ready ->
            ok = ready
            done.countDown()
        })
        done.await()
        return ok
    }
}
