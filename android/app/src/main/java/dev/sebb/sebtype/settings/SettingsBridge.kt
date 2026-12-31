package dev.sebb.sebtype.settings

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Log
import android.view.inputmethod.InputMethodManager
import android.widget.Toast
import dev.sebb.sebtype.BuildConfig
import dev.sebb.sebtype.R
import dev.sebb.sebtype.SettingsIpc
import dev.sebb.sebtype.data.Backup
import dev.sebb.sebtype.data.Prefs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import java.lang.ref.WeakReference
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.atomic.AtomicLong

/**
 * Isolated `:settings` process bridge to `libsebtype_settings.so` (Rune UI + `sebtype-ui`).
 *
 * Never loads `libsebtype.so`; routes engine/word/sync/backup/update operations through the
 * unexported main-process [dev.sebb.sebtype.SettingsIpcProvider] and persists phone-only prefs via
 * serialized single-key writes to multi-process [Prefs].
 */
object SettingsBridge {
    private const val TAG = "SebTypeSettings"
    private val main = Handler(Looper.getMainLooper())
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    @OptIn(ExperimentalCoroutinesApi::class)
    private val prefsDispatcher = Dispatchers.IO.limitedParallelism(1)

    private data class PendingImport(
        val gen: Long,
        val uri: Uri,
        val name: String,
        val standalone: Boolean,
        val kind: String? = null,
    )

    @Volatile private var loaded = false
    @Volatile private var appContext: Context? = null
    @Volatile private var activityRef: WeakReference<SettingsActivity>? = null
    @Volatile private var pendingImport: PendingImport? = null
    @Volatile private var pendingExportClipboard: Boolean = false
    @Volatile private var fetchedReleasesOnce: Boolean = false
    private val importGenCounter = AtomicLong(0L)

    fun ensureLoaded() {
        if (loaded) return
        synchronized(this) {
            if (!loaded) {
                System.loadLibrary("sebtype_settings")
                loaded = true
            }
        }
    }

    fun attach(activity: SettingsActivity) {
        appContext = activity.applicationContext
        activityRef = WeakReference(activity)
    }

    fun detach(activity: SettingsActivity) {
        if (activityRef?.get() === activity) {
            activityRef = null
        }
    }

    fun onHostFinishing() {
        if (loaded) nativeClearHandle()
    }

    fun onSettingsResumed(context: Context) {
        val app = context.applicationContext
        scope.launch {
            val json = SettingsIpc.call(app, "updates_resumed")?.getString("json")
            if (json != null) nativePushSnapshot(json)
        }
    }

    fun onSettingsPaused(context: Context) {
        val app = context.applicationContext
        scope.launch {
            SettingsIpc.call(app, "updates_paused")
        }
    }

    fun initForLaunch(
        activity: SettingsActivity,
        localeTag: String,
        openPage: String?,
        importUri: Uri?,
        importStandalone: Boolean,
    ) {
        ensureLoaded()
        attach(activity)
        val app = activity.applicationContext
        val creditsTsv = runCatching {
            app.assets.open("credits.tsv").bufferedReader().use { it.readText() }
        }.getOrDefault("")

        val (mode, fileName, importGen) = if (importUri != null) {
            val name = queryDisplayName(app, importUri)
            val gen = importGenCounter.incrementAndGet()
            pendingImport = PendingImport(gen, importUri, name, importStandalone)
            Triple("import", name, gen)
        } else {
            val (saved, todaysApp) = runBlocking { Prefs.setup(app).first() }
            val route = setupRoute(saved, todaysApp, atHome = openPage == null)
            if (route.record != saved) {
                Prefs.set(app, Prefs.SETUP, route.record)
            }
            Triple(if (route.setup) "setup" else "settings", null, 0L)
        }

        val cfg = JSONObject()
            .put("mode", mode)
            .put("locale", localeTag)
            .put("version", BuildConfig.VERSION_NAME)
            .put("updates_enabled", !BuildConfig.DEBUG)
            .put("credits_tsv", creditsTsv)
        if (openPage != null) cfg.put("open_page", openPage)
        if (fileName != null) cfg.put("import_file_name", fileName)
        nativeInit(cfg.toString())

        val (en, ch) = keyboardState(app)
        nativeSetKeyboardState(en, ch)

        if (importUri != null) {
            startDetectImport(app, importGen, importUri, fileName ?: "import")
        } else {
            refreshSnapshot(app)
            if (openPage == "words/en") loadWords(app, "en")
            else if (openPage == "words/zh") loadWords(app, "zh")
            else if (openPage == "words/ja") loadWords(app, "ja")
        }
    }

    fun openImportUri(activity: SettingsActivity, uri: Uri, standalone: Boolean) {
        val app = activity.applicationContext
        val name = queryDisplayName(app, uri)
        val gen = importGenCounter.incrementAndGet()
        pendingImport = PendingImport(gen, uri, name, standalone)
        val snap = JSONObject()
            .put("mode", "import")
            .put(
                "import",
                JSONObject()
                    .put("file_name", name)
                    .put("loading", true)
                    .put("importing", false)
                    .put("language", ""),
            )
        nativePushSnapshot(snap.toString())
        startDetectImport(app, gen, uri, name)
    }

    private fun startDetectImport(app: Context, gen: Long, uri: Uri, name: String) {
        scope.launch {
            val res = SettingsIpc.call(
                app,
                "import_detect",
                extras = Bundle().apply { putString("uri", uri.toString()) },
            )
            val current = pendingImport
            if (current == null || current.gen != gen) return@launch
            val kind = res?.getString("kind")
            val lang = res?.getString("language") ?: ""
            pendingImport = current.copy(kind = kind)
            val snap = JSONObject()
                .put("mode", "import")
                .put(
                    "import",
                    JSONObject()
                        .put("file_name", name)
                        .put("loading", false)
                        .put("importing", false)
                        .put("kind", kind ?: JSONObject.NULL)
                        .put("language", lang),
                )
            nativePushSnapshot(snap.toString())
        }
    }

    fun refreshSnapshot(context: Context) {
        val app = context.applicationContext
        scope.launch {
            val json = SettingsIpc.call(app, "snapshot")?.getString("json") ?: return@launch
            nativePushSnapshot(json)
        }
    }

    private fun loadWords(app: Context, lang: String) {
        scope.launch {
            val json = SettingsIpc.readWordsJson(app, lang) ?: return@launch
            nativePushSnapshot(json)
        }
    }

    fun updateKeyboardState(context: Context) {
        if (!loaded) return
        val (en, ch) = keyboardState(context)
        nativeSetKeyboardState(en, ch)
    }

    fun openPage(page: String) {
        if (!loaded) return
        nativeOpenPage(page)
        val app = appContext ?: return
        when (page) {
            "words/en" -> loadWords(app, "en")
            "words/zh" -> loadWords(app, "zh")
            "words/ja" -> loadWords(app, "ja")
        }
    }

    fun onExportDocumentPicked(uri: Uri?) {
        val app = appContext ?: return
        if (uri == null) return
        val withClipboard = pendingExportClipboard
        scope.launch {
            val ok = SettingsIpc.call(
                app,
                "backup_export",
                extras = Bundle().apply {
                    putString("uri", uri.toString())
                    putBoolean("include_clipboard", withClipboard)
                },
            )?.getBoolean("ok", false) ?: false
            main.post {
                Toast.makeText(
                    app,
                    if (ok) R.string.export_done else R.string.export_failed,
                    Toast.LENGTH_SHORT,
                ).show()
            }
            if (ok) nativeShowToast("exported", "") else nativeShowToast("failed", "")
        }
    }

    fun onImportDocumentPicked(uri: Uri?) {
        val act = activityRef?.get() ?: return
        if (uri == null) return
        openImportUri(act, uri, standalone = false)
    }

    fun onInstallPermissionReturned(activity: SettingsActivity) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            activity.packageManager.canRequestPackageInstalls()
        ) {
            startUpdateInstall(activity.applicationContext)
        } else {
            refreshSnapshot(activity.applicationContext)
        }
    }

    private fun startUpdateInstall(app: Context) {
        scope.launch {
            val json = SettingsIpc.call(app, "updates_start_install")?.getString("json")
            if (json != null) nativePushSnapshot(json)
        }
    }

    private fun fetchReleasesPage(page: Int) {
        fetchedReleasesOnce = true
        scope.launch {
            try {
                val url = "https://api.github.com/repos/S-Sebb/SebType/releases?per_page=10&page=$page"
                val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                    connectTimeout = 15_000
                    readTimeout = 30_000
                    useCaches = false
                    setRequestProperty("User-Agent", "SebType")
                    setRequestProperty("Accept", "application/vnd.github+json")
                }
                val body = try {
                    if (conn.responseCode != 200) throw IllegalStateException("HTTP ${conn.responseCode}")
                    conn.inputStream.bufferedReader().readText()
                } finally {
                    conn.disconnect()
                }
                nativeDeliverReleasesPage(page, body, "")
            } catch (e: Exception) {
                Log.w(TAG, "Fetching release history page $page failed (${e.javaClass.simpleName})")
                nativeDeliverReleasesPage(page, "", e.message ?: "network error")
            }
        }
    }

    private fun queryDisplayName(context: Context, uri: Uri): String =
        runCatching {
            context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
        }.getOrNull() ?: uri.lastPathSegment ?: "?"

    /** Entrypoint invoked from Rust `libsebtype_settings.so` for every user action in `sebtype-ui`. */
    @JvmStatic
    fun onRustAction(json: String) {
        val app = appContext ?: return
        val obj = runCatching { JSONObject(json) }.getOrNull() ?: return
        when (obj.optString("type")) {
            "opened_sync_page" -> {
                scope.launch {
                    val snap = SettingsIpc.call(app, "sync_refresh")?.getString("json")
                    if (snap != null) nativePushSnapshot(snap)
                }
            }
            "opened_about_page" -> {
                val autoFetch = obj.optBoolean("auto_fetch_releases", false)
                scope.launch {
                    val snap = SettingsIpc.call(app, "updates_refresh")?.getString("json")
                    if (snap != null) nativePushSnapshot(snap)
                    val firstMet = SettingsIpc.call(app, "updates_first_met")?.getBoolean("first_met", false) ?: false
                    if (firstMet && Prefs[Prefs.UPDATE_CHECK]) {
                        main.post { activityRef?.get()?.requestNotificationsPermissionIfNeeded() }
                    }
                }
                if (autoFetch) {
                    fetchReleasesPage(1)
                }
            }
            "set_languages" -> {
                val arr = obj.optJSONArray("order") ?: return
                val order = (0 until arr.length()).map { arr.getString(it) }.joinToString(",")
                scope.launch(prefsDispatcher) {
                    SettingsIpc.call(app, "set_languages", arg = order)
                }
            }
            "set_zh_settings" -> {
                val b = Bundle().apply {
                    putBoolean("traditional", obj.optBoolean("traditional", false))
                    putBoolean("full_punct", obj.optBoolean("full_punct", true))
                    putBoolean("emoji", obj.optBoolean("emoji", true))
                    putBoolean("wubi_pinyin_fallback", obj.optBoolean("wubi_pinyin_fallback", true))
                    putBoolean("wubi_dynamic_freq", obj.optBoolean("wubi_dynamic_freq", false))
                }
                scope.launch(prefsDispatcher) { SettingsIpc.call(app, "set_zh_settings", extras = b) }
            }
            "set_fuzzy" -> {
                val mask = obj.optInt("mask", 0)
                scope.launch(prefsDispatcher) {
                    SettingsIpc.call(app, "set_fuzzy", extras = Bundle().apply { putInt("mask", mask) })
                }
            }
            "set_ja_settings" -> {
                val half = obj.optBoolean("half_space", false)
                scope.launch(prefsDispatcher) {
                    SettingsIpc.call(app, "set_ja_settings", extras = Bundle().apply { putBoolean("half_space", half) })
                }
            }
            "set_learn" -> {
                val on = obj.optBoolean("on", true)
                scope.launch(prefsDispatcher) {
                    SettingsIpc.call(app, "set_learn", extras = Bundle().apply { putBoolean("on", on) })
                }
            }
            "set_android_pref" -> {
                val key = obj.optString("key")
                val hasBool = obj.has("bool_val") && !obj.isNull("bool_val")
                val hasInt = obj.has("int_val") && !obj.isNull("int_val")
                val boolVal = if (hasBool) obj.optBoolean("bool_val") else false
                val intVal = if (hasInt) obj.optInt("int_val") else 0
                if (key == "export_clipboard") {
                    pendingExportClipboard = boolVal
                    return
                }
                scope.launch(prefsDispatcher) {
                    if (key == "incognito") {
                        SettingsIpc.call(app, "set_incognito", extras = Bundle().apply { putBoolean("on", boolVal) })
                        return@launch
                    }
                    Prefs.editAll(app) { e ->
                        when (key) {
                            "quick_switch" -> e[Prefs.QUICK_SWITCH.key] = boolVal
                            "en_layout_9key" -> e[Prefs.ENGLISH_LAYOUT.key] =
                                if (boolVal) Prefs.LAYOUT_9KEY else Prefs.LAYOUT_QWERTY
                            "zh_layout_9key" -> e[Prefs.CHINESE_LAYOUT.key] =
                                if (boolVal) Prefs.LAYOUT_9KEY else Prefs.LAYOUT_QWERTY
                            "autocorrect" -> e[Prefs.AUTOCORRECT.key] = boolVal
                            "capitalise" -> e[Prefs.CAPITALISE.key] = boolVal
                            "double_space_period" -> e[Prefs.DOUBLE_SPACE_PERIOD.key] = boolVal
                            "emoji_suggestions" -> e[Prefs.EMOJI_SUGGESTIONS.key] = boolVal
                            "number_row" -> e[Prefs.NUMBER_ROW.key] = boolVal
                            "show_hints" -> e[Prefs.SHOW_HINTS.key] = boolVal
                            "long_press_ms" -> e[Prefs.LONG_PRESS_MS.key] = intVal
                            "key_popup" -> e[Prefs.KEY_POPUP.key] = boolVal
                            "vibrate" -> e[Prefs.VIBRATE.key] = boolVal
                            "vibrate_strength" -> e[Prefs.VIBRATE_STRENGTH.key] = intVal
                            "sound" -> e[Prefs.SOUND.key] = boolVal
                            "clipboard_history" -> e[Prefs.CLIPBOARD_HISTORY.key] = boolVal
                        }
                    }
                    SettingsIpc.call(app, "notify_prefs")
                }
            }
            "load_words" -> {
                val lang = obj.optString("language")
                if (lang in listOf("en", "zh", "ja")) {
                    loadWords(app, lang)
                }
            }
            "open_keyboard_modes" -> {
                scope.launch { SettingsIpc.call(app, "open_modes") }
            }
            "add_en_word" -> {
                val word = obj.optString("word")
                scope.launch {
                    val status = SettingsIpc.call(app, "add_en_word", extras = Bundle().apply { putString("word", word) })?.getString("status")
                    loadWords(app, "en")
                    if (status == "failed") nativeShowToast("failed", "")
                }
            }
            "edit_en_word" -> {
                val oldWord = obj.optString("old_word")
                val word = obj.optString("word")
                scope.launch {
                    val status = SettingsIpc.call(app, "edit_en_word", extras = Bundle().apply {
                        putString("old_word", oldWord); putString("word", word)
                    })?.getString("status")
                    loadWords(app, "en")
                    if (status == "word_gone" || status == "words_changed") nativeShowToast(status, "")
                }
            }
            "remove_en_word" -> {
                val oldWord = obj.optString("old_word")
                scope.launch {
                    val status = SettingsIpc.call(app, "remove_en_word", extras = Bundle().apply {
                        putString("old_word", oldWord)
                    })?.getString("status")
                    loadWords(app, "en")
                    if (status == "word_gone" || status == "words_changed") nativeShowToast(status, "")
                }
            }
            "add_zh_word" -> {
                val word = obj.optString("word")
                val code = obj.optString("code")
                scope.launch {
                    val status = SettingsIpc.call(app, "add_zh_word", extras = Bundle().apply {
                        putString("word", word); putString("code", code)
                    })?.getString("status")
                    loadWords(app, "zh")
                    if (status == "ok") nativeShowToast("saved_zh", "")
                    else nativeShowToast("failed", "")
                }
            }
            "edit_zh_word" -> {
                val oldWord = obj.optString("old_word")
                val oldCode = obj.optString("old_code")
                val word = obj.optString("word")
                val code = obj.optString("code")
                scope.launch {
                    val status = SettingsIpc.call(app, "edit_zh_word", extras = Bundle().apply {
                        putString("old_word", oldWord); putString("old_code", oldCode)
                        putString("word", word); putString("code", code)
                    })?.getString("status")
                    loadWords(app, "zh")
                    when (status) {
                        "ok" -> nativeShowToast("saved_zh", "")
                        "word_gone", "words_changed" -> nativeShowToast(status, "")
                        else -> nativeShowToast("failed", "")
                    }
                }
            }
            "remove_zh_word" -> {
                val oldWord = obj.optString("old_word")
                val oldCode = obj.optString("old_code")
                scope.launch {
                    val status = SettingsIpc.call(app, "remove_zh_word", extras = Bundle().apply {
                        putString("old_word", oldWord); putString("old_code", oldCode)
                    })?.getString("status")
                    loadWords(app, "zh")
                    when (status) {
                        "ok" -> nativeShowToast("deleted_zh", "")
                        "word_gone", "words_changed" -> nativeShowToast(status, "")
                        else -> nativeShowToast("failed", "")
                    }
                }
            }
            "add_ja_word" -> {
                val reading = obj.optString("reading")
                val word = obj.optString("word")
                val pos = obj.optInt("pos", 0)
                scope.launch {
                    val status = SettingsIpc.call(app, "add_ja_word", extras = Bundle().apply {
                        putString("reading", reading); putString("word", word); putInt("pos", pos)
                    })?.getString("status")
                    loadWords(app, "ja")
                    if (status == "ok") nativeShowToast("saved_ja", "")
                    else nativeShowToast("failed", "")
                }
            }
            "edit_ja_word" -> {
                val oldReading = obj.optString("old_reading")
                val oldWord = obj.optString("old_word")
                val hasRawPos = obj.has("old_raw_pos") && !obj.isNull("old_raw_pos")
                val oldRawPos = if (hasRawPos) obj.optInt("old_raw_pos") else 0
                val reading = obj.optString("reading")
                val word = obj.optString("word")
                val pos = obj.optInt("pos", 0)
                val posChanged = obj.optBoolean("pos_changed", true)
                scope.launch {
                    val status = SettingsIpc.call(app, "edit_ja_word", extras = Bundle().apply {
                        putString("old_reading", oldReading); putString("old_word", oldWord)
                        if (hasRawPos) putInt("old_raw_pos", oldRawPos)
                        putString("reading", reading); putString("word", word)
                        putInt("pos", pos); putBoolean("pos_changed", posChanged)
                    })?.getString("status")
                    loadWords(app, "ja")
                    when (status) {
                        "ok" -> nativeShowToast("saved_ja", "")
                        "word_gone", "words_changed" -> nativeShowToast(status, "")
                        else -> nativeShowToast("failed", "")
                    }
                }
            }
            "remove_ja_word" -> {
                val oldReading = obj.optString("old_reading")
                val oldWord = obj.optString("old_word")
                val hasRawPos = obj.has("old_raw_pos") && !obj.isNull("old_raw_pos")
                val oldRawPos = if (hasRawPos) obj.optInt("old_raw_pos") else 0
                scope.launch {
                    val status = SettingsIpc.call(app, "remove_ja_word", extras = Bundle().apply {
                        putString("old_reading", oldReading); putString("old_word", oldWord)
                        if (hasRawPos) putInt("old_raw_pos", oldRawPos)
                    })?.getString("status")
                    loadWords(app, "ja")
                    when (status) {
                        "ok" -> nativeShowToast("deleted", "")
                        "word_gone", "words_changed" -> nativeShowToast(status, "")
                        else -> nativeShowToast("failed", "")
                    }
                }
            }
            "import_ja_dict_file" -> {
                main.post { activityRef?.get()?.launchOpenDocument(arrayOf("text/*", "application/octet-stream")) }
            }
            "forget" -> {
                val lang = obj.optString("language", "en")
                scope.launch {
                    val ok = SettingsIpc.call(app, "forget", arg = lang)?.getBoolean("ok", false) ?: false
                    nativeShowToast(if (ok) "forgotten" else "failed", "")
                }
            }
            "sync_toggled" -> {
                val on = obj.optBoolean("on", false)
                scope.launch {
                    val snap = SettingsIpc.call(app, "sync_toggle", extras = Bundle().apply { putBoolean("on", on) })?.getString("json")
                    if (snap != null) nativePushSnapshot(snap)
                }
            }
            "check_login" -> {
                val server = obj.optString("server")
                val user = obj.optString("user")
                val password = obj.optString("password")
                val target = obj.optString("target", "login")
                val checkGen = obj.optLong("check_gen", 0L)
                scope.launch {
                    val res = SettingsIpc.call(app, "sync_check_login", extras = Bundle().apply {
                        putString("server", server); putString("user", user); putString("password", password)
                    })
                    val check = res?.getString("check") ?: "unreachable"
                    nativeSyncCheckResult(target, check, checkGen)
                }
            }
            "save_login" -> {
                val server = obj.optString("server")
                val user = obj.optString("user")
                val password = obj.optString("password")
                scope.launch {
                    val snap = SettingsIpc.call(app, "sync_save_login", extras = Bundle().apply {
                        putString("server", server); putString("user", user); putString("password", password)
                    })?.getString("json")
                    if (snap != null) nativePushSnapshot(snap)
                }
            }
            "check_connection" -> {
                scope.launch {
                    val snap = SettingsIpc.call(app, "sync_check_connection")?.getString("json")
                    if (snap != null) nativePushSnapshot(snap)
                }
            }
            "delete_on_server" -> {
                scope.launch {
                    val res = SettingsIpc.call(app, "sync_delete_on_server")
                    val ok = res?.getBoolean("ok", false) ?: false
                    res?.getString("json")?.let { nativePushSnapshot(it) }
                    nativeShowToast(if (ok) "sync_deleted" else "sync_delete_failed", "")
                }
            }
            "export_settings" -> {
                pendingExportClipboard = obj.optBoolean("include_clipboard", false)
                main.post {
                    activityRef?.get()?.launchCreateDocument(Backup.fileName(System.currentTimeMillis()))
                }
            }
            "import_settings" -> {
                main.post { activityRef?.get()?.launchOpenDocument(arrayOf("*/*")) }
            }
            "open_help" -> {
                openExternalUrl(app, "https://github.com/S-Sebb/SebType/issues")
            }
            "open_url" -> {
                val url = obj.optString("url")
                if (url.isNotBlank()) openExternalUrl(app, url)
            }
            "load_license" -> {
                val files = obj.optJSONArray("files") ?: JSONArray()
                scope.launch {
                    val out = JSONArray()
                    for (i in 0 until files.length()) {
                        val path = files.getString(i)
                        val title = path.substringAfterLast('/')
                        val text = runCatching {
                            app.assets.open(path).bufferedReader().use { it.readText() }
                        }.getOrDefault("(Unable to read $path)")
                        out.put(JSONArray().put(title).put(text))
                    }
                    nativeDeliverLicense(out.toString())
                }
            }
            "update_auto_changed" -> {
                val auto = obj.optBoolean("auto", true)
                scope.launch(prefsDispatcher) {
                    Prefs.editAll(app) { it[Prefs.UPDATE_CHECK.key] = auto }
                    SettingsIpc.call(app, "notify_prefs")
                }
                if (auto) {
                    main.post { activityRef?.get()?.requestNotificationsPermissionIfNeeded() }
                }
            }
            "check_updates" -> {
                scope.launch {
                    val snap = SettingsIpc.call(app, "updates_check_now")?.getString("json")
                    if (snap != null) nativePushSnapshot(snap)
                }
                if (!fetchedReleasesOnce) {
                    fetchReleasesPage(1)
                }
            }
            "install_update" -> {
                main.post {
                    val act = activityRef?.get() ?: return@post
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                        !act.packageManager.canRequestPackageInstalls()
                    ) {
                        act.requestInstallPackagesPermission()
                    } else {
                        startUpdateInstall(app)
                    }
                }
            }
            "load_more_releases" -> {
                val page = obj.optInt("page", 1).coerceAtLeast(1)
                fetchReleasesPage(page)
            }
            "setup_enable_keyboard" -> {
                main.post {
                    runCatching {
                        app.startActivity(
                            Intent(Settings.ACTION_INPUT_METHOD_SETTINGS)
                                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                        )
                    }
                }
            }
            "setup_choose_keyboard" -> {
                main.post {
                    runCatching {
                        app.getSystemService(InputMethodManager::class.java)?.showInputMethodPicker()
                    }
                }
            }
            "setup_finish" -> {
                scope.launch(prefsDispatcher) {
                    Prefs.editAll(app) { it[Prefs.SETUP.key] = Prefs.SETUP_DONE }
                    SettingsIpc.call(app, "notify_prefs")
                }
            }
            "import_confirm" -> {
                val current = pendingImport ?: return
                val expectedKind = current.kind ?: return
                scope.launch {
                    val ok = SettingsIpc.call(
                        app,
                        "import_run",
                        extras = Bundle().apply {
                            putString("uri", current.uri.toString())
                            putString("name", current.name)
                            putString("expected_kind", expectedKind)
                        },
                    )?.getBoolean("ok", false) ?: false
                    if (pendingImport?.gen == current.gen) {
                        pendingImport = null
                    }
                    main.post {
                        Toast.makeText(
                            app,
                            if (ok) R.string.import_done else R.string.import_failed,
                            Toast.LENGTH_SHORT,
                        ).show()
                        if (current.standalone) {
                            activityRef?.get()?.finish()
                        } else {
                            nativeCloseImport()
                            refreshSnapshot(app)
                            if (expectedKind == "rime_word_list" || expectedKind == "rime_learned_words") {
                                loadWords(app, "zh")
                            } else if (expectedKind == "mozc_dictionary") {
                                loadWords(app, "ja")
                            } else if (expectedKind == "english_words") {
                                loadWords(app, "en")
                            }
                        }
                    }
                }
            }
            "import_cancel" -> {
                val current = pendingImport
                importGenCounter.incrementAndGet()
                pendingImport = null
                main.post {
                    if (current?.standalone == true) {
                        activityRef?.get()?.finish()
                    } else {
                        nativeCloseImport()
                    }
                }
            }
        }
    }

    private fun openExternalUrl(context: Context, url: String) {
        main.post {
            runCatching {
                context.startActivity(
                    Intent(Intent.ACTION_VIEW, Uri.parse(url))
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                )
            }
        }
    }

    @JvmStatic private external fun nativeInit(configJson: String): Boolean
    @JvmStatic private external fun nativeClearHandle()
    @JvmStatic private external fun nativePushSnapshot(snapshotJson: String)
    @JvmStatic private external fun nativeSetKeyboardState(enabled: Boolean, chosen: Boolean)
    @JvmStatic private external fun nativeOpenPage(page: String)
    @JvmStatic private external fun nativeCloseImport()
    @JvmStatic private external fun nativeDeliverLicense(filesJson: String)
    @JvmStatic private external fun nativeDeliverReleasesPage(page: Int, rawJson: String, error: String)
    @JvmStatic private external fun nativeShowToast(msgKey: String, arg: String)
    @JvmStatic private external fun nativeSyncCheckResult(target: String, checkCode: String, checkGen: Long)
}
