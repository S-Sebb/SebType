package dev.sebb.sebtype

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.net.Uri
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.text.format.DateUtils
import android.util.Log
import dev.sebb.sebtype.data.Backup
import dev.sebb.sebtype.data.ChineseData
import dev.sebb.sebtype.data.ChineseWord
import dev.sebb.sebtype.data.Import
import dev.sebb.sebtype.data.LearnedWords
import dev.sebb.sebtype.data.MozcPos
import dev.sebb.sebtype.data.PersonalWord
import dev.sebb.sebtype.data.PersonalWords
import dev.sebb.sebtype.data.Prefs
import dev.sebb.sebtype.sync.Sync
import dev.sebb.sebtype.sync.SyncAccount
import dev.sebb.sebtype.sync.SyncAccountStore
import dev.sebb.sebtype.sync.unlocked
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.FileNotFoundException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resume
import kotlin.coroutines.suspendCoroutine

/** Shared IPC constants between `:settings` and the main `dev.sebb.sebtype` IME process (#923). */
object SettingsIpc {
    const val ACTION_SETTINGS_CHANGED = "dev.sebb.sebtype.ACTION_SETTINGS_CHANGED"

    fun authority(context: Context): String = "${context.packageName}.settings_ipc"
    fun uri(context: Context): Uri = Uri.parse("content://${authority(context)}")
    fun wordsUri(context: Context, lang: String): Uri =
        Uri.parse("content://${authority(context)}/words/$lang")

    fun call(context: Context, method: String, arg: String? = null, extras: Bundle? = null): Bundle? =
        runCatching {
            context.contentResolver.call(uri(context), method, arg, extras)
        }.onFailure {
            Log.w(Engines.TAG, "SettingsIpc.$method failed", it)
        }.getOrNull()

    fun readWordsJson(context: Context, lang: String): String? =
        runCatching {
            context.contentResolver.openFileDescriptor(wordsUri(context, lang), "r")?.use { pfd ->
                ParcelFileDescriptor.AutoCloseInputStream(pfd).bufferedReader(Charsets.UTF_8).use {
                    it.readText()
                }
            }
        }.onFailure {
            Log.w(Engines.TAG, "SettingsIpc.readWordsJson($lang) failed", it)
        }.getOrNull()

    fun notifyIme(context: Context) {
        runCatching {
            context.sendBroadcast(Intent(ACTION_SETTINGS_CHANGED).setPackage(context.packageName))
        }
    }
}

/**
 * Unexported [ContentProvider] running in the main `dev.sebb.sebtype` IME process so the isolated
 * `:settings` Rune process can read/write `sebtype.conf`, personal words, learned-word clears,
 * sync state, backups, imports, and update checks without loading `libsebtype.so` into `:settings`
 * or racing with running IME engines (#923 Phase 3B).
 *
 * Personal word lists are streamed out-of-band over [openFile] (`ParcelFileDescriptor` pipes) so
 * large dictionaries (10,000+ entries) never exceed Android's ~1 MB Binder transaction cap and
 * routine snapshot refreshes never re-query dictionaries.
 */
class SettingsIpcProvider : ContentProvider() {
    private val pipeExecutor = Executors.newCachedThreadPool()

    override fun onCreate(): Boolean = true

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        val ctx = context?.applicationContext ?: throw FileNotFoundException("No context")
        App.ensureMainInitialized(ctx)
        Engines.configure(ctx)
        val segments = uri.pathSegments
        if (segments.size != 2 || segments[0] != "words") {
            throw FileNotFoundException("Unknown IPC stream: $uri")
        }
        val lang = segments[1]
        val pipe = ParcelFileDescriptor.createPipe()
        val readEnd = pipe[0]
        val writeEnd = pipe[1]
        pipeExecutor.execute {
            runCatching {
                val payload = buildSingleLanguageWordsJson(ctx, lang).toByteArray(Charsets.UTF_8)
                ParcelFileDescriptor.AutoCloseOutputStream(writeEnd).use { out ->
                    out.write(payload)
                    out.flush()
                }
            }.onFailure {
                Log.w(Engines.TAG, "SettingsIpcProvider pipe write failed for $lang", it)
                runCatching { writeEnd.close() }
            }
        }
        return readEnd
    }

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle {
        val ctx = context?.applicationContext ?: return Bundle()
        App.ensureMainInitialized(ctx)
        Engines.configure(ctx)
        val out = Bundle()
        when (method) {
            "snapshot" -> {
                out.putString("json", buildSnapshotJson(ctx))
            }
            "set_languages" -> {
                val order = (arg ?: "").split(',').filter { it.isNotBlank() }
                val ok = if (order.isNotEmpty()) {
                    changeConfBlocking(ctx, "[Languages]\nOrder=${order.joinToString(",")}\n")
                } else {
                    true
                }
                out.putBoolean("ok", ok)
            }
            "set_zh_settings" -> {
                val trad = extras?.getBoolean("traditional", false) ?: false
                val punct = extras?.getBoolean("full_punct", true) ?: true
                val emoji = extras?.getBoolean("emoji", true) ?: true
                val wubiPinyinFallback = extras?.getBoolean("wubi_pinyin_fallback", true) ?: true
                val wubiDynamicFreq = extras?.getBoolean("wubi_dynamic_freq", false) ?: false
                val ok = changeConfBlocking(
                    ctx,
                    "[Chinese]\nTraditional=$trad\nFullWidthPunctuation=$punct\nEmoji=$emoji\n" +
                        "[Wubi]\nPinyinFallback=$wubiPinyinFallback\nDynamicFreq=$wubiDynamicFreq\n",
                )
                out.putBoolean("ok", ok)
            }
            "set_fuzzy" -> {
                val mask = extras?.getInt("mask", 0) ?: 0
                val set = ChineseData.Fuzzy.fromMask(mask)
                runBlocking {
                    Prefs.editAll(ctx) { it[Prefs.FUZZY.key] = ChineseData.Fuzzy.names(set) }
                }
                val latch = CountDownLatch(1)
                ChineseData.setFuzzy(ctx, set) {
                    SettingsIpc.notifyIme(ctx)
                    latch.countDown()
                }
                val ok = latch.await(10, TimeUnit.SECONDS)
                out.putBoolean("ok", ok)
            }
            "set_ja_settings" -> {
                val half = extras?.getBoolean("half_space", false) ?: false
                val ok = changeConfBlocking(ctx, "[Japanese]\nHalfWidthSpace=$half\n")
                out.putBoolean("ok", ok)
            }
            "set_learn" -> {
                val on = extras?.getBoolean("on", true) ?: true
                val ok = changeConfBlocking(ctx, "[Learning]\nOn=$on\n")
                out.putBoolean("ok", ok)
            }
            "set_incognito" -> {
                val on = extras?.getBoolean("on", false) ?: false
                ctx.getSharedPreferences("keyboard", Context.MODE_PRIVATE)
                    .edit().putBoolean("incognito", on).commit()
                SettingsIpc.notifyIme(ctx)
                out.putBoolean("ok", true)
            }
            "open_modes" -> {
                ctx.getSharedPreferences("keyboard", Context.MODE_PRIVATE)
                    .edit().putBoolean("open_modes", true).commit()
                SettingsIpc.notifyIme(ctx)
                out.putBoolean("ok", true)
            }
            "notify_prefs" -> {
                runBlocking { Prefs.snapshot(ctx) }
                SettingsIpc.notifyIme(ctx)
                out.putBoolean("ok", true)
            }
            "add_en_word" -> {
                val word = extras?.getString("word")?.trim().orEmpty()
                if (word.isNotEmpty()) {
                    PersonalWords.add(ctx, listOf(PersonalWord(word, 250, null, 0, null)))
                    SettingsIpc.notifyIme(ctx)
                    out.putString("status", "ok")
                } else {
                    out.putString("status", "failed")
                }
            }
            "edit_en_word" -> {
                val oldWord = extras?.getString("old_word").orEmpty()
                val word = extras?.getString("word")?.trim().orEmpty()
                val existing = englishWordsSorted(ctx)
                val match = existing.firstOrNull { it.word == oldWord }
                if (match != null && word.isNotEmpty()) {
                    val updated = PersonalWords.update(ctx, match, match.copy(word = word))
                    if (updated) {
                        SettingsIpc.notifyIme(ctx)
                        out.putString("status", "ok")
                    } else {
                        out.putString("status", "word_gone")
                    }
                } else {
                    out.putString("status", if (match == null) "word_gone" else "failed")
                }
            }
            "remove_en_word" -> {
                val oldWord = extras?.getString("old_word").orEmpty()
                val match = englishWordsSorted(ctx).firstOrNull { it.word == oldWord }
                if (match != null) {
                    PersonalWords.delete(ctx, match)
                    SettingsIpc.notifyIme(ctx)
                    out.putString("status", "ok")
                } else {
                    out.putString("status", "word_gone")
                }
            }
            "add_zh_word" -> {
                val word = extras?.getString("word")?.trim().orEmpty()
                val code = ChineseData.normalizePinyin(extras?.getString("code").orEmpty())
                val ok = if (ChineseData.isValid(word, code)) {
                    editZhWordsBlocking(ctx) { it + ChineseWord(word, code) }
                } else {
                    false
                }
                if (ok) SettingsIpc.notifyIme(ctx)
                out.putString("status", if (ok) "ok" else "failed")
            }
            "edit_zh_word" -> {
                val oldWord = extras?.getString("old_word").orEmpty()
                val oldCode = extras?.getString("old_code").orEmpty()
                val word = extras?.getString("word")?.trim().orEmpty()
                val code = ChineseData.normalizePinyin(extras?.getString("code").orEmpty())
                val old = ChineseWord(oldWord, oldCode)
                var found = false
                val ok = if (ChineseData.isValid(word, code)) {
                    val next = ChineseWord(word, code)
                    editZhWordsBlocking(ctx) { list ->
                        val idx = list.indexOfFirst { it == old }
                        if (idx >= 0) {
                            found = true
                            list.toMutableList().apply { set(idx, next) }
                        } else {
                            list
                        }
                    }
                } else {
                    false
                }
                if (found && ok) {
                    SettingsIpc.notifyIme(ctx)
                    out.putString("status", "ok")
                } else if (!found) {
                    out.putString("status", "word_gone")
                } else {
                    out.putString("status", "failed")
                }
            }
            "remove_zh_word" -> {
                val oldWord = extras?.getString("old_word").orEmpty()
                val oldCode = extras?.getString("old_code").orEmpty()
                val old = ChineseWord(oldWord, oldCode)
                var found = false
                val ok = editZhWordsBlocking(ctx) { list ->
                    val idx = list.indexOfFirst { it == old }
                    if (idx >= 0) {
                        found = true
                        list.toMutableList().apply { removeAt(idx) }
                    } else {
                        list
                    }
                }
                if (found && ok) {
                    SettingsIpc.notifyIme(ctx)
                    out.putString("status", "ok")
                } else if (!found) {
                    out.putString("status", "word_gone")
                } else {
                    out.putString("status", "failed")
                }
            }
            "add_ja_word" -> {
                val reading = extras?.getString("reading")?.trim().orEmpty()
                val word = extras?.getString("word")?.trim().orEmpty()
                val uiPos = extras?.getInt("pos", 0) ?: 0
                if (reading.isNotEmpty() && word.isNotEmpty()) {
                    PersonalWords.add(ctx, listOf(PersonalWord.japanese(reading, word, uiPosToMozcPos(uiPos))))
                    SettingsIpc.notifyIme(ctx)
                    out.putString("status", "ok")
                } else {
                    out.putString("status", "failed")
                }
            }
            "edit_ja_word" -> {
                val oldReading = extras?.getString("old_reading").orEmpty()
                val oldWord = extras?.getString("old_word").orEmpty()
                val hasRawPos = extras?.containsKey("old_raw_pos") == true
                val oldRawPos = if (hasRawPos) extras!!.getInt("old_raw_pos") else Int.MIN_VALUE
                val reading = extras?.getString("reading")?.trim().orEmpty()
                val word = extras?.getString("word")?.trim().orEmpty()
                val uiPos = extras?.getInt("pos", 0) ?: 0
                val posChanged = extras?.getBoolean("pos_changed", true) ?: true
                val existing = japaneseWordsSorted(ctx)
                val match = existing.firstOrNull {
                    it.reading == oldReading && it.word == oldWord && (!hasRawPos || it.pos == oldRawPos)
                } ?: existing.firstOrNull { it.reading == oldReading && it.word == oldWord }
                if (match != null && reading.isNotEmpty() && word.isNotEmpty()) {
                    // Preserve the original Mozc POS verbatim unless the user explicitly changed it,
                    // so non-top-6 imported POS codes are never clobbered into NOUN.
                    val nextPos = if (posChanged) uiPosToMozcPos(uiPos) else match.pos
                    val updated = PersonalWords.update(ctx, match, PersonalWord.japanese(reading, word, nextPos))
                    if (updated) {
                        SettingsIpc.notifyIme(ctx)
                        out.putString("status", "ok")
                    } else {
                        out.putString("status", "word_gone")
                    }
                } else {
                    out.putString("status", if (match == null) "word_gone" else "failed")
                }
            }
            "remove_ja_word" -> {
                val oldReading = extras?.getString("old_reading").orEmpty()
                val oldWord = extras?.getString("old_word").orEmpty()
                val hasRawPos = extras?.containsKey("old_raw_pos") == true
                val oldRawPos = if (hasRawPos) extras!!.getInt("old_raw_pos") else Int.MIN_VALUE
                val existing = japaneseWordsSorted(ctx)
                val match = existing.firstOrNull {
                    it.reading == oldReading && it.word == oldWord && (!hasRawPos || it.pos == oldRawPos)
                } ?: existing.firstOrNull { it.reading == oldReading && it.word == oldWord }
                if (match != null) {
                    PersonalWords.delete(ctx, match)
                    SettingsIpc.notifyIme(ctx)
                    out.putString("status", "ok")
                } else {
                    out.putString("status", "word_gone")
                }
            }
            "forget" -> {
                val lang = arg ?: "en"
                val latch = CountDownLatch(1)
                var ok = false
                LearnedWords.forget(ctx, lang) {
                    ok = it
                    latch.countDown()
                }
                latch.await(30, TimeUnit.SECONDS)
                SettingsIpc.notifyIme(ctx)
                out.putBoolean("ok", ok)
            }
            "sync_refresh" -> {
                runBlocking {
                    SyncAccountStore.load(ctx)
                    Sync.refresh(ctx)
                }
                if (SyncAccountStore.current.value != null) {
                    Sync.checkConnection(ctx)
                }
                out.putString("json", buildSnapshotJson(ctx))
            }
            "sync_toggle" -> {
                val on = extras?.getBoolean("on", false) ?: false
                val saved = SyncAccountStore.load(ctx)
                if (saved != null) {
                    Sync.setEnabled(ctx, saved, on)
                }
                out.putString("json", buildSnapshotJson(ctx))
            }
            "sync_check_login" -> {
                // Only probe credentials; Rust validates check_gen before emitting SaveLogin so
                // an in-flight check never saves stale credentials if the user edited the fields.
                val rawServer = extras?.getString("server").orEmpty()
                val user = extras?.getString("user").orEmpty()
                val password = extras?.getString("password").orEmpty()
                val url = SyncAccount.normalizeServer(rawServer)
                if (url == null) {
                    out.putString("check", "unreachable")
                } else {
                    val res = runBlocking(Dispatchers.IO) {
                        Sync.check(SyncAccount(url, user, password, enabled = false))
                    }
                    out.putString("check", syncCheckCode(res))
                }
            }
            "sync_save_login" -> {
                val rawServer = extras?.getString("server").orEmpty()
                val user = extras?.getString("user").orEmpty()
                val password = extras?.getString("password").orEmpty()
                val url = SyncAccount.normalizeServer(rawServer)
                if (url != null) {
                    val saved = SyncAccountStore.load(ctx)
                    val account = SyncAccount(url, user, password, enabled = saved?.enabled ?: true)
                    Sync.setEnabled(ctx, account, account.enabled, Sync.Check.Connected)
                }
                out.putString("json", buildSnapshotJson(ctx))
            }
            "sync_check_connection" -> {
                Sync.checkConnection(ctx)
                out.putString("json", buildSnapshotJson(ctx))
            }
            "sync_delete_on_server" -> {
                val latch = CountDownLatch(1)
                var deleted = false
                Sync.deleteOnServer(ctx) {
                    deleted = it
                    latch.countDown()
                }
                latch.await(30, TimeUnit.SECONDS)
                out.putBoolean("ok", deleted)
                out.putString("json", buildSnapshotJson(ctx))
            }
            "backup_export" -> {
                val uriStr = extras?.getString("uri")
                val includeClip = extras?.getBoolean("include_clipboard", false) ?: false
                val ok = if (uriStr != null) {
                    runCatching {
                        val uri = Uri.parse(uriStr)
                        runBlocking {
                            ctx.contentResolver.openOutputStream(uri)!!.use {
                                Backup.export(ctx, it, includeClip)
                            }
                        }
                    }.onFailure { Log.w(Engines.TAG, "Backup export failed", it) }.isSuccess
                } else {
                    false
                }
                out.putBoolean("ok", ok)
            }
            "import_detect" -> {
                val uriStr = extras?.getString("uri")
                val detected = if (uriStr != null) {
                    runCatching {
                        val uri = Uri.parse(uriStr)
                        ctx.contentResolver.openInputStream(uri)!!.use { input ->
                            val buf = ByteArrayOutputStream()
                            val chunk = ByteArray(64 * 1024)
                            while (buf.size() < Import.HEAD_MAX) {
                                val n = input.read(chunk)
                                if (n < 0) break
                                buf.write(chunk, 0, n)
                            }
                            Import.of(buf.toByteArray())
                        }
                    }.getOrNull()
                } else {
                    null
                }
                out.putString("kind", detected?.let { importKindCode(it) })
                out.putString("language", detected?.language ?: "")
            }
            "import_run" -> {
                val uriStr = extras?.getString("uri")
                val name = extras?.getString("name") ?: "import"
                val expectedKind = extras?.getString("expected_kind")
                val ok = if (uriStr != null) {
                    runCatching {
                        val uri = Uri.parse(uriStr)
                        var eof = false
                        val head = ctx.contentResolver.openInputStream(uri)!!.use { input ->
                            val buf = ByteArrayOutputStream()
                            val chunk = ByteArray(64 * 1024)
                            while (buf.size() < Import.HEAD_MAX) {
                                val remaining = Import.HEAD_MAX - buf.size()
                                val n = input.read(chunk, 0, minOf(chunk.size, remaining))
                                if (n < 0) {
                                    eof = true
                                    break
                                }
                                buf.write(chunk, 0, n)
                            }
                            if (!eof && input.read() < 0) {
                                eof = true
                            }
                            buf.toByteArray()
                        }
                        val kind = Import.of(head) ?: throw IllegalArgumentException("Unknown import")
                        if (!expectedKind.isNullOrEmpty() && importKindCode(kind) != expectedKind) {
                            throw IllegalStateException("Import kind changed")
                        }
                        fun open() = if (eof) head.inputStream() else ctx.contentResolver.openInputStream(uri)!!
                        fun readAllBytes() = if (eof) head else ctx.contentResolver.openInputStream(uri)!!.use { it.readBytes() }
                        runBlocking {
                            when (kind) {
                                Import.Backup -> open().use { Backup.import(ctx, it) }
                                Import.RimeWordList -> {
                                    val bytes = readAllBytes()
                                    check(suspendCoroutine { c ->
                                        ChineseData.importWordList(ctx, bytes.inputStream()) { c.resume(it) }
                                    })
                                }
                                Import.RimeLearnedWords -> {
                                    check(open().use { ChineseData.importLearnedWords(ctx, it) })
                                }
                                Import.MozcDictionary -> {
                                    PersonalWords.importJapanese(ctx, name, readAllBytes())
                                }
                                is Import.EnglishWords -> {
                                    val have = PersonalWords.all(ctx).map { it.word to it.locale }.toSet()
                                    PersonalWords.add(ctx, kind.words.filter { (it.word to it.locale) !in have })
                                }
                            }
                        }
                        SettingsIpc.notifyIme(ctx)
                    }.onFailure { Log.w(Engines.TAG, "Import failed", it) }.isSuccess
                } else {
                    false
                }
                out.putBoolean("ok", ok)
            }
            "updates_resumed" -> {
                Updates.onSettingsResumed(ctx)
                out.putString("json", buildSnapshotJson(ctx))
            }
            "updates_paused" -> {
                Updates.onSettingsPaused()
                out.putBoolean("ok", true)
            }
            "updates_refresh" -> {
                Updates.refresh(ctx)
                out.putString("json", buildSnapshotJson(ctx))
            }
            "updates_check_now" -> {
                runBlocking { Updates.check(ctx, notify = false) }
                out.putString("json", buildSnapshotJson(ctx))
            }
            "updates_start_install" -> {
                runBlocking { Updates.awaitRestored() }
                Updates.startInstallFromIpc(ctx)
                out.putString("json", buildSnapshotJson(ctx))
            }
            "updates_first_met" -> {
                out.putBoolean("first_met", Updates.firstMet(ctx))
            }
        }
        return out
    }

    private fun changeConfBlocking(ctx: Context, ini: String): Boolean {
        val latch = CountDownLatch(1)
        Engines.changeSettings(ctx, ini) {
            SettingsIpc.notifyIme(ctx)
            latch.countDown()
        }
        return latch.await(10, TimeUnit.SECONDS)
    }

    private fun editZhWordsBlocking(
        ctx: Context,
        edit: (List<ChineseWord>) -> List<ChineseWord>,
    ): Boolean {
        val latch = CountDownLatch(1)
        var ready = false
        ChineseData.editMyWords(ctx, { edit(it.orEmpty()) }) {
            ready = it
            latch.countDown()
        }
        latch.await(20, TimeUnit.SECONDS)
        return ready
    }

    private fun englishWordsSorted(ctx: Context): List<PersonalWord> =
        PersonalWords.all(ctx).filter { !it.japanese }.sortedBy { it.word.lowercase() }

    private fun japaneseWordsSorted(ctx: Context): List<PersonalWord> =
        PersonalWords.all(ctx).filter { it.japanese }.sortedBy { it.word.lowercase() }

    private fun uiPosToMozcPos(uiPos: Int): Int = when (uiPos) {
        1 -> MozcPos.PROPER_NOUN
        2 -> MozcPos.of("人名")
        3 -> MozcPos.of("地名")
        4 -> MozcPos.of("組織")
        5 -> MozcPos.of("顔文字")
        else -> MozcPos.NOUN
    }

    private fun mozcPosToUiPos(pos: Int): Int = when (pos) {
        MozcPos.PROPER_NOUN -> 1
        MozcPos.of("人名") -> 2
        MozcPos.of("地名") -> 3
        MozcPos.of("組織") -> 4
        MozcPos.of("顔文字") -> 5
        else -> 0
    }

    private fun buildSingleLanguageWordsJson(ctx: Context, lang: String): String {
        val o = JSONObject()
        when (lang) {
            "en" -> o.put("en_words", JSONArray(englishWordsSorted(ctx).map { it.word }))
            "zh" -> o.put(
                "zh_words",
                JSONArray(
                    ChineseData.myWords(ctx).map { w ->
                        JSONObject().put("word", w.word).put("code", w.pinyin)
                    },
                ),
            )
            "ja" -> o.put(
                "ja_words",
                JSONArray(
                    japaneseWordsSorted(ctx).map { w ->
                        JSONObject()
                            .put("reading", w.reading)
                            .put("word", w.word)
                            .put("pos", mozcPosToUiPos(w.pos))
                            .put("raw_pos", w.pos)
                    },
                ),
            )
        }
        return o.toString()
    }

    private fun buildSnapshotJson(ctx: Context): String {
        val prefs = runBlocking { Prefs.snapshot(ctx) }
        val activeLangs = Engines.languages().map { dev.sebb.sebtype.settings.Conf.LANGUAGES[it] }
        val allLangs = activeLangs + dev.sebb.sebtype.settings.Conf.LANGUAGES.filter { it !in activeLangs }
        val fuzzySet = ChineseData.Fuzzy.of(prefs[Prefs.FUZZY.key] ?: Prefs.FUZZY.default)
        val keyboardSp = ctx.getSharedPreferences("keyboard", Context.MODE_PRIVATE)
        val account = SyncAccountStore.current.value ?: if (ctx.unlocked) SyncAccountStore.load(ctx) else null

        val o = JSONObject()
        o.put("version", BuildConfig.VERSION_NAME)
        o.put(
            "langs",
            JSONArray(allLangs.map { id -> JSONObject().put("id", id).put("on", id in activeLangs) }),
        )
        o.put("zh_traditional", Engines.setting("Chinese", "Traditional") ?: false)
        o.put("zh_full_punct", Engines.setting("Chinese", "FullWidthPunctuation") ?: true)
        o.put("zh_emoji", Engines.setting("Chinese", "Emoji") ?: true)
        o.put("wubi_pinyin_fallback", Engines.setting("Wubi", "PinyinFallback") ?: true)
        o.put("wubi_dynamic_freq", Engines.setting("Wubi", "DynamicFreq") ?: false)
        o.put(
            "fuzzy",
            JSONArray(
                ChineseData.Fuzzy.entries.map { mode ->
                    JSONObject().put("label", mode.label).put("on", mode in fuzzySet)
                },
            ),
        )
        o.put("ja_half_space", Engines.setting("Japanese", "HalfWidthSpace") ?: false)
        o.put("learn", Engines.setting("Learning", "On") ?: true)

        o.put(
            "android",
            JSONObject()
                .put("quick_switch", prefs[Prefs.QUICK_SWITCH.key] ?: Prefs.QUICK_SWITCH.default)
                .put("en_layout_9key", (prefs[Prefs.ENGLISH_LAYOUT.key] ?: Prefs.ENGLISH_LAYOUT.default) == Prefs.LAYOUT_9KEY)
                .put("zh_layout_9key", (prefs[Prefs.CHINESE_LAYOUT.key] ?: Prefs.CHINESE_LAYOUT.default) == Prefs.LAYOUT_9KEY)
                .put("autocorrect", prefs[Prefs.AUTOCORRECT.key] ?: Prefs.AUTOCORRECT.default)
                .put("capitalise", prefs[Prefs.CAPITALISE.key] ?: Prefs.CAPITALISE.default)
                .put("double_space_period", prefs[Prefs.DOUBLE_SPACE_PERIOD.key] ?: Prefs.DOUBLE_SPACE_PERIOD.default)
                .put("emoji_suggestions", prefs[Prefs.EMOJI_SUGGESTIONS.key] ?: Prefs.EMOJI_SUGGESTIONS.default)
                .put("number_row", prefs[Prefs.NUMBER_ROW.key] ?: Prefs.NUMBER_ROW.default)
                .put("show_hints", prefs[Prefs.SHOW_HINTS.key] ?: Prefs.SHOW_HINTS.default)
                .put("long_press_ms", prefs[Prefs.LONG_PRESS_MS.key] ?: Prefs.LONG_PRESS_MS.default)
                .put("key_popup", prefs[Prefs.KEY_POPUP.key] ?: Prefs.KEY_POPUP.default)
                .put("vibrate", prefs[Prefs.VIBRATE.key] ?: Prefs.VIBRATE.default)
                .put("vibrate_strength", prefs[Prefs.VIBRATE_STRENGTH.key] ?: Prefs.VIBRATE_STRENGTH.default)
                .put("sound", prefs[Prefs.SOUND.key] ?: Prefs.SOUND.default)
                .put("incognito", keyboardSp.getBoolean("incognito", false))
                .put("clipboard_history", prefs[Prefs.CLIPBOARD_HISTORY.key] ?: Prefs.CLIPBOARD_HISTORY.default),
        )

        // Sync snapshot
        val syncStatus = Sync.status.value
        val (statusCode, atStr) = when (syncStatus) {
            Sync.Status.Off -> "off" to ""
            Sync.Status.NotYet -> "not_yet" to ""
            Sync.Status.Syncing -> "syncing" to ""
            Sync.Status.Offline -> "offline" to ""
            Sync.Status.LoginFailed -> "login_failed" to ""
            is Sync.Status.Synced -> "synced" to DateUtils.formatDateTime(
                ctx,
                syncStatus.atMillis,
                DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME or DateUtils.FORMAT_ABBREV_ALL,
            )
        }
        o.put(
            "sync",
            JSONObject()
                .put("on", account?.enabled == true)
                .put("status", statusCode)
                .put("at", atStr)
                .put("server", account?.server?.removePrefix("https://") ?: "")
                .put("user", account?.user ?: "")
                .put("check", syncCheckCode(Sync.connection.value)),
        )

        // Update snapshot
        val rel = Updates.available.value
        val updStatus = Updates.status.value
        val updObj = JSONObject()
            .put("enabled", Updates.enabled(ctx))
            .put("auto", prefs[Prefs.UPDATE_CHECK.key] ?: Prefs.UPDATE_CHECK.default)
            .put("version", rel?.version ?: "")
            .put("notes_markdown", rel?.notes ?: JSONObject.NULL)
            .put("needs_permission", updStatus == Updates.Status.NeedsPermission)
        when (updStatus) {
            Updates.Status.Idle -> updObj.put("status", if (rel != null) "available" else "none")
            Updates.Status.Checking -> updObj.put("status", "checking")
            Updates.Status.UpToDate -> updObj.put("status", "up_to_date")
            Updates.Status.CheckFailed -> updObj.put("status", "offline")
            Updates.Status.NeedsPermission -> updObj.put("status", "available")
            is Updates.Status.Downloading -> {
                updObj.put("status", "downloading")
                updObj.put("progress", updStatus.percent / 100.0)
                updObj.put("progress_text", "${updStatus.percent}%")
            }
            Updates.Status.Installing -> updObj.put("status", "installing")
            is Updates.Status.Failed -> {
                updObj.put("status", "failed")
                updObj.put("error", ctx.getString(updStatus.text, updStatus.detail))
            }
        }
        o.put("update", updObj)
        return o.toString()
    }

    private fun syncCheckCode(check: Sync.Check?): String = when (check) {
        Sync.Check.Checking -> "checking"
        Sync.Check.Connected -> "connected"
        Sync.Check.LoginFailed -> "login_failed"
        Sync.Check.Unreachable -> "unreachable"
        Sync.Check.NotSebType -> "not_sebtype"
        Sync.Check.Tls -> "tls"
        null -> "none"
    }

    private fun importKindCode(kind: Import): String = when (kind) {
        Import.Backup -> "backup"
        Import.RimeWordList -> "rime_word_list"
        Import.RimeLearnedWords -> "rime_learned_words"
        Import.MozcDictionary -> "mozc_dictionary"
        is Import.EnglishWords -> "english_words"
    }

    override fun query(u: Uri, p: Array<out String>?, s: String?, a: Array<out String>?, o: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0
}
