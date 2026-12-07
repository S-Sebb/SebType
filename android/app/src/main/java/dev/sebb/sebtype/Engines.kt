package dev.sebb.sebtype

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.core.NativeCore.CHINESE
import dev.sebb.sebtype.core.NativeCore.JAPANESE
import dev.sebb.sebtype.data.RimeMigration
import java.io.File
import java.io.IOException
import java.util.concurrent.Executors

/**
 * The engines behind English, 中文 and 日本語, in core/ ([NativeCore]): their files, sebtype.conf (the
 * settings the phone shares with the PCs), Chinese's dictionary/migration setup, English's, 中文's and 日本語's
 * models copied out of the APK, and stopping an engine nobody has used for a while. Setup and engine starts run
 * on background threads, one per engine, so 日本語 never waits behind 中文's setup; typing calls [NativeCore] on
 * its engine thread ([NativeCore.post]).
 */
object Engines {
    const val TAG = "SebType"

    /** An engine stops this long after its language was last in use (#56), and starts again when needed. */
    private const val IDLE_MS = 3 * 60_000L

    private const val ENGLISH_MODEL = "english/english.gguf"
    private const val CHINESE_DICT = "chinese/zh.dict"
    private const val CHINESE_MODEL = "chinese/chinese.gguf"
    private const val JAPANESE_DICT = "japanese/ja.dict"
    private const val JAPANESE_MODEL = "japanese/japanese.gguf"

    enum class Chinese { PREPARING, READY, FAILED }

    @Volatile var chinese = Chinese.PREPARING
        private set

    /** Called on the main thread when [chinese] changes */
    var onChange: (() -> Unit)? = null

    /** Called on the main thread when [prepareJapanese] finishes starting 日本語 */
    var onJapanesePrepared: (() -> Unit)? = null

    private val worker = Executors.newSingleThreadExecutor { Thread(it, "SebType 中文") }
    private val japanese = Executors.newSingleThreadExecutor { Thread(it, "SebType 日本語") }
    private val english = Executors.newSingleThreadExecutor { Thread(it, "SebType English") }
    private val main = Handler(Looper.getMainLooper())
    @Volatile private var appContext: Context? = null
    private var configured = false
    private var japaneseStopped = false
    @Volatile private var japaneseInUse = false
    @Volatile private var pendingJapaneseModel: String? = null

    /** User data directory for 中文 (`zh_learned.tsv`, `zh_my_words.tsv`, `zh_user_words.tsv`, `sync/`, `installation.yaml`). */
    fun userDir(context: Context) = File(context.filesDir, "rime/user")
    /** User data directory for 日本語 (`ja_learned.tsv`, `ja_my_words.tsv`, `ja_imported/`, `ja_bigrams.tsv`). */
    fun japaneseDir(context: Context) = File(context.filesDir, "japanese")
    private fun mozcProfile(context: Context) = File(context.applicationInfo.dataDir, ".mozc")
    private fun confFile(context: Context) = File(context.filesDir, "sebtype.conf")

    /**
     * sebtype.conf as last saved, for [setting] and [languages]: NativeCore's own copy takes its one lock,
     * and the keyboard reads these on the main thread (#351).
     */
    @Volatile private var conf = ""

    /** NativeCore's settings, into sebtype.conf and [conf]. */
    private fun save(app: Context) {
        conf = NativeCore.settings()
        write(confFile(app), conf)
    }

    /** Sets up [NativeCore] once per process with sebtype.conf, which it writes the first time. */
    @Synchronized
    fun configure(context: Context) {
        if (configured) return
        val app = context.applicationContext
        appContext = app
        val file = confFile(app)
        val saved = if (file.isFile) file.readText() else ""
        NativeCore.configure(
            userDir(app).apply { mkdirs() }.path,
            japaneseDir(app).apply { mkdirs() }.path,
            mozcProfile(app).path,
            saved,
        )
        if (file.isFile) conf = NativeCore.settings() else save(app)
        // 中文's binary lexicon maps straight out of the APK, where it is stored uncompressed.
        app.assets.openFd(CHINESE_DICT).use {
            NativeCore.setChineseDict(app.applicationInfo.sourceDir, it.startOffset, it.length)
        }
        // 日本語's binary lexicon maps straight out of the APK, where it is stored uncompressed.
        app.assets.openFd(JAPANESE_DICT).use {
            NativeCore.setJapaneseDict(app.applicationInfo.sourceDir, it.startOffset, it.length)
        }
        configured = true
        prepareEnglish(app)
        prepareChineseModel(app)
        prepareJapaneseModel(app)
    }

    /**
     * A model in the APK's assets ([asset]) copied out once per install or update (llama.cpp maps a file of
     * its own) to the same path under noBackupFilesDir, on [on]: whether it is there already, and [copied]
     * on [on] once it is.
     */
    private fun copyModel(app: Context, asset: String, on: java.util.concurrent.Executor, copied: () -> Unit): Boolean {
        val installed = app.packageManager.getPackageInfo(app.packageName, 0).lastUpdateTime.toString()
        val model = File(app.noBackupFilesDir, asset)
        val marker = File(model.path + ".installed")
        if (marker.isFile && marker.readText() == installed && model.isFile) return true
        on.execute {
            val t0 = SystemClock.elapsedRealtime()
            model.parentFile!!.mkdirs()
            marker.delete()
            val part = File(model.path + ".part")
            app.assets.open(asset).use { input -> part.outputStream().use { input.copyTo(it, 1 shl 16) } }
            if (!part.renameTo(model)) throw IOException("Can't write ${model.path}")
            marker.writeText(installed)
            Log.w(TAG, "Copied $asset in ${SystemClock.elapsedRealtime() - t0} ms")
            copied()
        }
        return false
    }

    /**
     * English reads its dictionary straight out of the APK. Until its model is copied out English runs without
     * it, as before its first letter (it loads only once a letter is typed, Decisions #2).
     */
    private fun prepareEnglish(app: Context) {
        val model = File(app.noBackupFilesDir, ENGLISH_MODEL)
        fun setPaths(withModel: Boolean) = app.assets.openFd("english/en_US.dict").use {
            NativeCore.setEnglishPaths(app.applicationInfo.sourceDir, it.startOffset, it.length,
                if (withModel) model.path else "", File(app.filesDir, "english").apply { mkdirs() }.path)
        }
        setPaths(copyModel(app, ENGLISH_MODEL, english) { main.post { setPaths(true) } })
    }

    /**
     * 中文's model (#264) loads with PinyinEngine and stops with it. It is copied on 中文's own thread, ahead of
     * the setup's start of 中文, so a first start doesn't restart it; until it is there PinyinEngine runs alone.
     * Traditional/Simplified and character readings come directly from `zh.dict`.
     */
    private fun prepareChineseModel(app: Context) {
        val model = File(app.noBackupFilesDir, CHINESE_MODEL).path
        if (copyModel(app, CHINESE_MODEL, worker) { NativeCore.setChineseModel(model) })
            NativeCore.setChineseModel(model)
    }

    /**
     * 日本語's model (#565) loads with KanaKanjiEngine and stops with it. It is copied on 日本語's own thread,
     * ahead of its first start, so a first start doesn't restart it; until it is there KanaKanjiEngine runs alone.
     * If the copy finishes while 日本語 is actively in use, attaching the model waits until 日本語 leaves use so
     * an active composition is never reset mid-word.
     */
    private fun prepareJapaneseModel(app: Context) {
        val model = File(app.noBackupFilesDir, JAPANESE_MODEL).path
        if (copyModel(app, JAPANESE_MODEL, japanese) {
                if (!NativeCore.running(JAPANESE) || !japaneseInUse) {
                    pendingJapaneseModel = null
                    NativeCore.setJapaneseModel(model)
                } else {
                    pendingJapaneseModel = model
                }
            }) {
            pendingJapaneseModel = null
            NativeCore.setJapaneseModel(model)
        }
    }

    /** Saves the words English learned (AOSP's user history, in its files). */
    fun saveEnglish() = english.execute { if (NativeCore.running(NativeCore.ENGLISH)) NativeCore.save(NativeCore.ENGLISH) }

    private fun hasPendingChineseWal(context: Context): Boolean =
        File(userDir(context), "zh_learned.wal").let { it.isFile && it.length() > 0L }

    /** Compacts 中文's learned-word WAL into `zh_learned.tsv` asynchronously when WAL writes are pending. */
    fun saveChinese(context: Context) {
        val app = context.applicationContext
        worker.execute {
            if (NativeCore.running(CHINESE) && hasPendingChineseWal(app)) NativeCore.save(CHINESE)
        }
    }

    /** Compacts 中文's learned-word WAL into `zh_learned.tsv` and waits until written (for backups). */
    fun saveChineseSync(context: Context) {
        val app = context.applicationContext
        worker.submit {
            if (NativeCore.running(CHINESE) && hasPendingChineseWal(app)) NativeCore.save(CHINESE)
        }.get()
    }

    /** sebtype.conf's raw string value for `[section] key=...`, or null if absent. */
    fun settingValue(section: String, key: String): String? {
        var current = ""
        var found: String? = null
        conf.lineSequence().forEach { line ->
            if (line.startsWith("[") && line.endsWith("]")) current = line.substring(1, line.length - 1)
            else if (current == section && line.startsWith("$key=")) found = line.substringAfter('=')
        }
        return found
    }

    /** sebtype.conf's boolean options, as core/ normalised them. */
    fun setting(section: String, key: String): Boolean? = settingValue(section, key)?.let { it == "true" }

    fun setSetting(context: Context, section: String, key: String, on: Boolean) {
        NativeCore.setSettings("${NativeCore.settings()}[$section]\n$key=$on\n")
        save(context.applicationContext)
    }

    /** The languages 🌐 goes through, in order (sebtype.conf's [Languages] Order). */
    fun languages(): List<Int> =
        conf.lineSequence().firstOrNull { it.startsWith("Order=") }?.substringAfter('=')
            ?.split(',')?.mapNotNull { mapOf("en" to NativeCore.ENGLISH, "zh" to CHINESE, "ja" to JAPANESE)[it] }
            ?.ifEmpty { null } ?: listOf(NativeCore.ENGLISH, CHINESE, JAPANESE)

    private fun write(file: File, text: String) {
        val written = File(file.path + ".new")
        written.writeText(text)
        if (!written.renameTo(file)) throw IOException("Can't write ${file.path}")
    }

    /** Gets 中文 ready in the background, unless it is or is being made ready. */
    fun prepareChinese(context: Context) {
        val app = context.applicationContext
        if (chinese == Chinese.READY) return
        worker.execute { if (chinese != Chinese.READY) setUpChinese(app) }
    }

    /**
     * Runs one-time upgrade migration from Rime ahead of 中文's first use without starting the engine
     * unnecessarily when the user is typing in English (#351).
     */
    fun setUpChineseAhead(context: Context) {
        val app = context.applicationContext
        worker.execute {
            val t0 = SystemClock.elapsedRealtime()
            configure(app)
            RimeMigration.migrateIfNeeded(app)
            Log.w(TAG, "Prepared pinyin ahead in ${SystemClock.elapsedRealtime() - t0} ms")
        }
    }

    /** Tries again after a failure. */
    fun retryChinese(context: Context) {
        val app = context.applicationContext
        setChinese(Chinese.PREPARING)
        worker.execute { setUpChinese(app) }
    }

    /**
     * Runs one-time Rime migration if needed, starts SebType's PinyinEngine over mmapped `zh.dict`, and
     * self-tests it: `ranh` → `然后` / `然後`.
     */
    private fun setUpChinese(context: Context) {
        val t0 = SystemClock.elapsedRealtime()
        setChinese(Chinese.PREPARING)
        configure(context)
        val migration = RimeMigration.migrateIfNeeded(context)
        if (migration == RimeMigration.MigrationResult.FAILED) {
            Log.w(TAG, "Set up pinyin aborted after ${SystemClock.elapsedRealtime() - t0} ms: Rime migration failed")
            setChinese(Chinese.FAILED)
            return
        }
        val wasRunning = NativeCore.running(CHINESE)
        val started = NativeCore.start(CHINESE)
        if (started && wasRunning && migration == RimeMigration.MigrationResult.MIGRATED) {
            NativeCore.deploy(CHINESE)
        }
        val ok = started && NativeCore.running(CHINESE) &&
            NativeCore.tryTyping(CHINESE, "ranh").any { it == "然后" || it == "然後" }
        // Timings only, never typed text. Log.w: release builds keep it.
        Log.w(TAG, "Set up pinyin in ${SystemClock.elapsedRealtime() - t0} ms, self-test ${if (ok) "passed" else "failed"}")
        setChinese(if (ok) Chinese.READY else Chinese.FAILED)
    }

    private fun setChinese(state: Chinese) {
        chinese = state
        main.post { onChange?.invoke() }
    }

    /** Starts 日本語 in the background, so its first key doesn't wait for KanaKanjiEngine + model to load. */
    fun prepareJapanese(context: Context) {
        val app = context.applicationContext
        japanese.execute {
            configure(app)
            if (NativeCore.running(JAPANESE)) return@execute
            pendingJapaneseModel?.let {
                pendingJapaneseModel = null
                NativeCore.setJapaneseModel(it)
            }
            val t0 = SystemClock.elapsedRealtime()
            val started = NativeCore.start(JAPANESE)
            if (japaneseStopped) Log.w(TAG, "Japanese loaded again in ${SystemClock.elapsedRealtime() - t0} ms")
            if (started) main.post { onJapanesePrepared?.invoke() }
        }
    }

    private val idleStops = HashMap<Int, Runnable>()
    private val using = HashSet<Int>()

    /** [lang] is in use (true), or was left (false): an engine left alone for [IDLE_MS] stops. */
    fun inUse(lang: Int, used: Boolean) {
        if (lang == NativeCore.ENGLISH) return
        idleStops.remove(lang)?.let { main.removeCallbacks(it) }
        if (used) using += lang else using -= lang
        if (lang == JAPANESE) {
            japaneseInUse = used
            if (!used && pendingJapaneseModel != null) {
                japanese.execute {
                    val model = pendingJapaneseModel
                    if (model != null && !japaneseInUse) {
                        pendingJapaneseModel = null
                        if (NativeCore.running(JAPANESE)) NativeCore.save(JAPANESE)
                        NativeCore.setJapaneseModel(model)
                    }
                }
            }
        }
        if (used) return
        val stop = Runnable {
            idleStops.remove(lang)
            (if (lang == CHINESE) worker else japanese).execute {
                if (!NativeCore.running(lang)) return@execute
                if (lang == CHINESE) {
                    // Not ready first, so no key starts 中文 again before the next setup.
                    setChinese(Chinese.PREPARING)
                    if (appContext?.let { hasPendingChineseWal(it) } != false) NativeCore.save(CHINESE)
                    NativeCore.stop(CHINESE)
                    Log.w(TAG, "Chinese unloaded")
                } else {
                    NativeCore.save(JAPANESE)
                    NativeCore.stop(JAPANESE)
                    japaneseStopped = true
                    Log.w(TAG, "Japanese unloaded")
                }
            }
        }
        idleStops[lang] = stop
        main.postDelayed(stop, IDLE_MS)
    }

    /** Compacts 日本語's learned-word WAL and saves bigrams asynchronously. */
    fun saveJapanese() = japanese.execute { if (NativeCore.running(JAPANESE)) NativeCore.save(JAPANESE) }

    /** Compacts 日本語's learned-word WAL and saves bigrams synchronously (for backups and sync). */
    fun saveJapaneseSync(context: Context) {
        val app = context.applicationContext
        japanese.submit {
            configure(app)
            if (NativeCore.running(JAPANESE)) NativeCore.save(JAPANESE)
        }.get()
    }

    /**
     * Forgets 日本語's learned words through KanaKanjiEngine (`ja_learned.forgotten` watermarks + deleting
     * `ja_learned.tsv`/`.wal` and `ja_bigrams.tsv`), preserving `ja_my_words.tsv` and `ja_imported/`.
     */
    fun forgetJapanese(context: Context, done: (Boolean) -> Unit = {}) {
        val app = context.applicationContext
        japanese.execute {
            var ok = false
            try {
                configure(app)
                val wasRunning = NativeCore.running(JAPANESE)
                if (NativeCore.start(JAPANESE)) {
                    // Reload any newly downloaded peer snapshots before computing forget watermarks so
                    // pending sync files cannot resurrect forgotten words on the next reload.
                    if (wasRunning) NativeCore.deploy(JAPANESE)
                    NativeCore.forget(JAPANESE)
                    val err = NativeCore.forgetError(JAPANESE)
                    if (err.isNotEmpty()) {
                        Log.w(TAG, "Forgetting 日本語's learned words failed: $err")
                    } else {
                        ok = true
                    }
                }
                if (!wasRunning) NativeCore.stop(JAPANESE)
            } catch (e: Exception) {
                Log.w(TAG, "Forgetting 日本語's learned words failed", e)
            } finally {
                main.post { done(ok) }
            }
        }
    }

    // --- For the settings and the sync (#254) ---

    /** Runs [block] on [lang]'s engine thread (English: 中文's), after what is queued there. */
    fun onThread(lang: Int, block: () -> Unit) = (if (lang == JAPANESE) japanese else worker).execute(block)

    /**
     * Changes 中文's files with 中文 stopped (My words, imports, backup restore), then sets 中文 up again.
     * [done] gets on the main thread whether 中文 is ready, false too when [block] or the setup threw.
     */
    fun whileChineseStopped(context: Context, block: () -> Unit, done: (Boolean) -> Unit = {}) {
        val app = context.applicationContext
        worker.execute {
            // done always runs: a caller may be waiting for it (Backup's restore).
            var ready = false
            try {
                setChinese(Chinese.PREPARING)
                configure(app)
                if (NativeCore.running(CHINESE) && hasPendingChineseWal(app)) NativeCore.save(CHINESE)
                NativeCore.stop(CHINESE)
                try {
                    block()
                } finally {
                    setUpChinese(app)
                }
                ready = chinese == Chinese.READY
            } catch (e: Exception) {
                Log.w(TAG, "Changing 中文's files failed", e)
                if (chinese != Chinese.READY) setChinese(Chinese.FAILED) // the setup itself didn't finish
            } finally {
                main.post { done(ready) }
            }
        }
    }

    /**
     * Forgets 中文's learned words through PinyinEngine (`zh_learned.forgotten` watermarks + deleting
     * `zh_learned.tsv`/`.wal`), runs [cleanup] for any legacy files, and preserves `zh_my_words.tsv` and
     * `zh_user_words.tsv`.
     */
    fun forgetChinese(context: Context, cleanup: () -> Unit = {}, done: (Boolean) -> Unit = {}) {
        val app = context.applicationContext
        worker.execute {
            var ok = false
            try {
                configure(app)
                RimeMigration.migrateIfNeeded(app)
                val wasRunning = NativeCore.running(CHINESE)
                if (NativeCore.start(CHINESE)) {
                    NativeCore.forget(CHINESE)
                    val err = NativeCore.forgetError(CHINESE)
                    if (err.isNotEmpty()) {
                        Log.w(TAG, "Forgetting 中文's learned words failed: $err")
                    } else {
                        ok = true
                    }
                }
                if (ok) cleanup()
                if (!wasRunning) NativeCore.stop(CHINESE)
            } catch (e: Exception) {
                Log.w(TAG, "Forgetting 中文's learned words failed", e)
            } finally {
                main.post { done(ok) }
            }
        }
    }

    /**
     * Flushes 中文's learned words (`zh_learned.wal` -> `zh_learned.tsv`) and reloads synced files from
     * `sync/<other>/` into a running engine. Blocks until done.
     */
    fun syncChinese(context: Context): Boolean = worker.submit<Boolean> {
        val app = context.applicationContext
        configure(app)
        val migration = RimeMigration.migrateIfNeeded(app)
        if (migration == RimeMigration.MigrationResult.FAILED) {
            Log.w(TAG, "Synced 中文's learned words deferred: Rime migration failed")
            return@submit false
        }
        val t0 = SystemClock.elapsedRealtime()
        val wasRunning = NativeCore.running(CHINESE)
        val ok = if (wasRunning) {
            if (migration == RimeMigration.MigrationResult.MIGRATED) {
                // Reload newly migrated zh_learned.tsv before any save so in-memory state never overwrites it.
                NativeCore.deploy(CHINESE)
            } else {
                if (hasPendingChineseWal(app)) NativeCore.save(CHINESE)
                NativeCore.deploy(CHINESE) // PinyinEngine::deploy() reloads zh_learned.tsv + sync/*/
            }
            true
        } else {
            val started = NativeCore.start(CHINESE)
            if (started && hasPendingChineseWal(app)) NativeCore.save(CHINESE)
            NativeCore.stop(CHINESE)
            started
        }
        Log.w(TAG, "Synced 中文's learned words in ${SystemClock.elapsedRealtime() - t0} ms, ${if (ok) "done" else "failed"}")
        ok
    }.get()

    fun mozcDir(context: Context) = mozcProfile(context.applicationContext)

    /**
     * Adds [ini] (sebtype.conf lines, the last of a key winning) to the settings and saves them, on the engine
     * thread after the keys typed before (#241); [afterSave] runs on the engine thread once saved, and [done]
     * runs on the main thread after.
     */
    fun changeSettings(context: Context, ini: String, afterSave: () -> Unit = {}, done: () -> Unit = {}) {
        val app = context.applicationContext
        NativeCore.post {
            configure(app)
            setSettings(settings() + ini)
            save(app)
            afterSave()
            main.post(done)
        }
    }

    /** As [changeSettings], into sebtype.conf itself before [configure] reads it (the app's start); written when it returns. */
    fun addSettingsAtStart(context: Context, ini: String) {
        check(!configured)
        val file = confFile(context.applicationContext)
        write(file, (if (file.isFile) file.readText() else "") + ini)
    }

    /** sebtype.conf as a whole, for a backup; [replaceSettings] takes one back. */
    fun settingsFile(context: Context) = confFile(context.applicationContext)

    /** As [changeSettings], with [ini] as the whole of them; blocks until they are written, and throws if they can't be. Not from the main thread, which NativeCore's waits for. */
    fun replaceSettings(context: Context, ini: String) {
        val app = context.applicationContext
        val task = java.util.concurrent.FutureTask<Unit> {
            configure(app)
            NativeCore.setSettings(ini)
            save(app)
        }
        // On NativeCore's thread itself a post would wait for this call to end.
        if (NativeCore.onEngineThread()) task.run() else NativeCore.post { task.run() }
        try {
            task.get()
        } catch (e: java.util.concurrent.ExecutionException) {
            throw e.cause ?: e
        }
    }
}
