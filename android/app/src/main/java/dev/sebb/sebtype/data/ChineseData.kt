package dev.sebb.sebtype.data

import android.content.Context
import dev.sebb.sebtype.Engines
import dev.sebb.sebtype.core.ChineseWordSync
import dev.sebb.sebtype.sync.Sync
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.util.concurrent.CountDownLatch

/** One of the user's own 中文 words: the word and the pinyin that brings it up first. */
data class ChineseWord(val word: String, val pinyin: String)

/**
 * 中文's user data in [Engines.userDir] (`zh_my_words.tsv`, `zh_user_words.tsv`, `zh_learned.tsv`, #564).
 */
object ChineseData {
    const val MY_WORDS = "zh_my_words.tsv"
    const val USER_WORDS = "zh_user_words.tsv"
    const val LEARNED = "zh_learned.tsv"
    const val WUBI_LEARNED = "wb86_learned.tsv"
    const val WUBI_LEARNED_HEADER = "# SebType wb86_learned 1\n"
    private const val LEGACY_PHRASES = "custom_phrase.txt"
    private val PINYIN = Regex("[a-z]+")
    private val WUBI_CODE = Regex("[a-y]{1,4}")

    /** Lower-case letters only, so "Xiao Ming" and "xiao'ming" both type it. */
    fun normalizePinyin(text: String) = text.lowercase().filter { it in 'a'..'z' }

    fun isValid(word: String, pinyin: String) = word.isNotBlank() && '\t' !in word && '\n' !in word && PINYIN.matches(pinyin)

    fun myWords(context: Context): List<ChineseWord> = savedWords(context).orEmpty()

    /** The words, or null before they were first saved here (the sync then has none to tell, #272). */
    fun savedWords(context: Context): List<ChineseWord>? {
        val dir = Engines.userDir(context)
        val file = File(dir, MY_WORDS)
        if (file.isFile) {
            return file.readLines().mapNotNull { raw ->
                val line = raw.trimEnd('\r')
                if (line.isBlank() || line.startsWith("#")) return@mapNotNull null
                val f = line.split('\t')
                if (f.size >= 2 && f[0].isNotBlank() && f[1].isNotBlank()) ChineseWord(f[0].trim(), f[1].trim()) else null
            }
        }
        // Fallback before one-time migration finishes on first launch after upgrade.
        val legacy = File(dir, LEGACY_PHRASES).takeIf { it.isFile } ?: return null
        return RimeMigration.parseLegacyCustomPhrases(legacy.readText())
    }

    /**
     * Changes the words as they are now, on 中文's one engine thread with 中文 stopped: [change] gets them
     * ([savedWords]) and returns the new ones, or null to keep them; then [after] runs. The settings screen
     * and the sync each read and write the whole list, so one in the middle of the other would lose a word (#272).
     */
    fun editMyWords(
        context: Context, change: (List<ChineseWord>?) -> List<ChineseWord>?, after: () -> Unit = {}, done: (Boolean) -> Unit = {},
    ) = Engines.whileChineseStopped(context, block = {
        RimeMigration.migrateIfNeeded(context)
        change(savedWords(context))?.let { words ->
            ChineseWordSync.replace(File(Engines.userDir(context), MY_WORDS), RimeMigration.formatMyWords(words).toByteArray())
        }
        after()
    }, done = done)

    /**
     * Forgets what 中文 learned (`zh_learned.tsv`/`.wal` + CRDT watermarks in `zh_learned.forgotten`, plus any
     * legacy Rime userdb files); the user's own words (`zh_my_words.tsv`, `zh_user_words.tsv` and sync copies) stay.
     */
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

    /**
     * Forgets what 中文 (五笔) learned (`wb86_learned.tsv`/`.wal` + CRDT watermarks in `wb86_learned.forgotten`);
     * Pinyin's learned words and shared `zh_my_words.tsv` stay untouched.
     */
    fun forgetWubi(context: Context, done: (Boolean) -> Unit = {}) {
        val app = context.applicationContext
        Engines.forgetWubi(app) { ok ->
            if (ok) Sync.onWubiCommit(app)
            done(ok)
        }
    }

    /** Parses SebType's `wb86_learned.tsv` format (matching `crates/sebtype-wubi/src/store.rs`). */
    fun parseWubiLearnedTsv(content: String): List<RimeMigration.LearnedEntry> {
        val out = ArrayList<RimeMigration.LearnedEntry>()
        for (rawLine in content.lineSequence()) {
            val line = rawLine.trimEnd('\r')
            if (line.isEmpty() || line[0] == '#') continue
            val f = line.split('\t')
            if (f.size != 5) continue
            val code = f[0].trim()
            val text = f[1]
            val commits = f[2].toLongOrNull() ?: continue
            val lastTime = f[3].toLongOrNull() ?: continue
            val del = f[4].toLongOrNull() ?: continue
            if (!WUBI_CODE.matches(code) || text.isEmpty() || text.any { it.code < 0x20 || it.code == 0x7f }) continue
            out += RimeMigration.LearnedEntry(
                code = code,
                text = text,
                commits = commits.coerceIn(0L, Int.MAX_VALUE.toLong()).toInt(),
                lastTime = lastTime,
                deleted = del != 0L,
            )
        }
        return out
    }

    /** Formats [entries] in `WubiStore`'s canonical sorted `wb86_learned.tsv` format. */
    fun formatWubiLearnedTsv(entries: Collection<RimeMigration.LearnedEntry>): String = buildString {
        append(WUBI_LEARNED_HEADER)
        entries.sortedWith(compareBy<RimeMigration.LearnedEntry>({ it.code }, { it.text })).forEach { e ->
            append(e.code).append('\t')
                .append(e.text).append('\t')
                .append(e.commits).append('\t')
                .append(e.lastTime).append('\t')
                .append(if (e.deleted) '1' else '0').append('\n')
        }
    }

    /**
     * Fuzzy pinyin's pairs: sounds that may be typed for one another, matching `core/src/core.cpp`'s
     * `[Chinese] Fuzzy=...` keys.
     */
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
            /** Parses comma-separated fuzzy pair names (case-insensitive, works for both [Prefs.FUZZY] and `sebtype.conf`). */
            fun of(names: String) = names.split(",").mapNotNull { n ->
                val clean = n.trim()
                entries.find { it.name.equals(clean, ignoreCase = true) }
            }.toSet()

            fun names(fuzzy: Set<Fuzzy>) = entries.filter { it in fuzzy }.joinToString(",") { it.name }

            fun confValue(fuzzy: Set<Fuzzy>) = entries.filter { it in fuzzy }.joinToString(",") { it.confName }
        }
    }

    /** Applies [fuzzy] directly to `sebtype.conf` (`[Chinese] Fuzzy=...`), taking effect immediately in `PinyinEngine`. */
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

    /** Replaces the user's imported word list (`zh_user_words.tsv`); 中文 reloads it as it comes back. */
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

    /**
     * Merges learned words exported from Rime (`rime_ice.userdb.txt`) or SebType (`zh_learned.tsv`) into
     * this device's `zh_learned.tsv` and reloads 中文. Blocks until finished.
     */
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
