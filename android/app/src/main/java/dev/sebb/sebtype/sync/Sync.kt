package dev.sebb.sebtype.sync

import android.content.Context
import android.os.SystemClock
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONException
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.KeyStore
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicLong
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLException
import kotlin.io.encoding.Base64
import kotlin.io.encoding.ExperimentalEncodingApi
import dev.sebb.sebtype.Engines
import dev.sebb.sebtype.core.ChineseWordSync
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.data.ChineseData
import dev.sebb.sebtype.data.JapaneseData
import dev.sebb.sebtype.data.RimeMigration
import android.os.UserManager
import java.util.UUID

/** The user's own sync server and login (#12, Decisions #2: bring your own server, its own login). */
data class SyncAccount(val server: String, val user: String, val password: String, val enabled: Boolean) {
    companion object {
        /** "host", "host:port/path" or "https://…" as an https URL without a trailing slash; null for anything else. */
        fun normalizeServer(text: String): String? {
            val t = text.trim().trimEnd('/')
            val url = if("://" in t) t else "https://$t"
            return url.takeIf {
                it.startsWith("https://") && runCatching { URL(it).host.isNotEmpty() }.getOrDefault(false)
            }
        }
    }
}

/**
 * The account, encrypted with a key that never leaves the Android Keystore, in no-backup storage: out of
 * backups, device transfer and settings exports (H10, #26), as nothing else touches that file.
 */
object SyncAccountStore {
    private const val KEY_ALIAS = "sebtype_sync_account"
    /** The account as last loaded or saved, for the settings screen. */
    val current = MutableStateFlow<SyncAccount?>(null)
    private fun file(context: Context) = File(context.noBackupFilesDir, "sync/account")

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build())
        }.generateKey()
    }

    @Synchronized
    fun load(context: Context): SyncAccount? = read(context).also { current.value = it }

    private fun read(context: Context): SyncAccount? {
        val bytes = file(context).takeIf { it.isFile }?.readBytes() ?: return null
        return try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, 12))
            val json = JSONObject(String(cipher.doFinal(bytes, 12, bytes.size - 12)))
            SyncAccount(json.getString("server"), json.getString("user"), json.getString("password"),
                json.getBoolean("enabled"))
        } catch(e: Exception) {
            // The key is gone (app data cleared on some phones, a restored file): the login is entered again.
            Log.w(TAG, "Can't read the sync account (${e.javaClass.simpleName})")
            null
        }
    }

    @Synchronized
    fun save(context: Context, account: SyncAccount?) {
        val file = file(context)
        current.value = account
        if(account == null) { file.delete(); return }
        val json = JSONObject().put("server", account.server).put("user", account.user)
            .put("password", account.password).put("enabled", account.enabled)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.iv + cipher.doFinal(json.toString().toByteArray())
        file.parentFile!!.mkdirs()
        val tmp = File(file.path + ".tmp")
        tmp.writeBytes(sealed)
        if(!tmp.renameTo(file)) throw IOException("Can't save the sync account")
    }

    private const val TAG = "SebType sync"
}

class SyncLoginFailed : IOException("login failed")

/** The server answered with an error status other than a login failure. */
class SyncHttpError(val code: Int) : IOException("HTTP $code")

/**
 * SebType's network client for the user's sync server (H10, #26) and its crash reports (#33); the only other
 * is the update check on GitHub ([dev.sebb.sebtype.Updates]). HTTPS only (the app's
 * network security config forbids cleartext too), Basic auth, the API of `sync-server/sebtype_sync.py`.
 */
@OptIn(ExperimentalEncodingApi::class)
class SyncServer(
    private val account: SyncAccount,
    // The tests' seam: a local plain-HTTP server stands in for the HTTPS one.
    private val open: (URL) -> HttpURLConnection = { it.openConnection() as HttpsURLConnection },
) {
    data class RemoteFile(val device: String, val name: String, val sha256: String, val size: Long = 0)

    private val auth = "Basic " + Base64.encode("${account.user}:${account.password}".toByteArray())

    private fun <T> request(method: String, path: String, body: ByteArray? = null, read: (HttpURLConnection) -> T): T {
        val url = URL(account.server + path)
        if(url.protocol != "https") throw IOException("not https")
        val c = open(url)
        try {
            c.requestMethod = method
            c.connectTimeout = 15_000
            c.readTimeout = 30_000
            c.useCaches = false
            c.instanceFollowRedirects = false // the login goes to the configured server only
            c.setRequestProperty("Authorization", auth)
            if(body != null) {
                c.doOutput = true
                c.setFixedLengthStreamingMode(body.size)
                c.outputStream.use { it.write(body) }
            }
            when(c.responseCode) {
                in 200..299 -> return read(c)
                401, 403 -> throw SyncLoginFailed()
                else -> throw SyncHttpError(c.responseCode)
            }
        } finally {
            c.disconnect()
        }
    }

    fun list(): List<RemoteFile> = request("GET", "/v1/files") { c ->
        val files = JSONObject(c.inputStream.bufferedReader().readText()).getJSONArray("files")
        (0 until files.length()).map { files.getJSONObject(it) }.map {
            RemoteFile(it.getString("device"), it.getString("name"), it.getString("sha256"), it.optLong("size"))
        }
    }

    fun download(file: RemoteFile): ByteArray =
        request("GET", "/v1/files/${file.device}/${file.name}") { c -> c.inputStream.use { it.readBytes() } }

    /** [download], or null past [max] bytes. */
    fun download(file: RemoteFile, max: Long): ByteArray? =
        request("GET", "/v1/files/${file.device}/${file.name}") { c -> c.inputStream.use { MozcLearnedSync.readAtMost(it, max) } }

    fun upload(device: String, name: String, bytes: ByteArray) = request("PUT", "/v1/files/$device/$name", bytes) {}

    fun uploadCrashReport(name: String, bytes: ByteArray) = request("PUT", "/v1/crashes/$name", bytes) {}

    fun deleteAll() = request("DELETE", "/v1/files") {}
}

/** False until the phone is first unlocked after a restart: the app's files can't be read yet. */
val Context.unlocked get() = getSystemService(UserManager::class.java).isUserUnlocked

/**
 * Syncs 中文's learned words with the user's server (#12) through Rime's sync folder,
 * `<user dir>/sync/<installation id>/`: each device writes only its own folder and merges in the
 * others' (study report on #3, section 6). A sync downloads the other devices' changed snapshots,
 * lets Rime merge them and write this phone's, and uploads that; Rime runs only when something
 * changed. The same folders carry the Japanese and English personal dictionaries
 * ([PersonalDictionarySync], #14), and the conversions picked in 日本語 ([MozcLearnedSync], #409). It runs in the background while the keyboard is hidden: when it
 * hides (at most once a minute) and every half hour. Offline, Rime keeps learning as always and the
 * next sync takes everything along.
 */
object Sync {
    private const val TAG = "SebType sync"
    private const val TIMER_MS = 30 * 60_000L
    // Hiding the keyboard syncs at most this often: one small request when nothing changed.
    private const val RETRY_MS = 60_000L
    private val FILE = Regex("[A-Za-z0-9][A-Za-z0-9._-]{0,99}\\.userdb\\.txt")
    private val DEVICE = Regex("[A-Za-z0-9][A-Za-z0-9._-]{0,63}")
    /**
     * SebType's PinyinEngine learned-words sync file: uploaded under `.userdb.txt` so existing sync servers
     * accept it unchanged (just like [ChineseWordSync.FILE]), and stored locally as `sync/<dev>/zh_learned.txt`
     * where `core/src/pinyin_store.cpp` reads it. A Rime-compatible `rime_ice.userdb.txt` snapshot is also
     * uploaded alongside it so PCs still running Rime receive Android's newly learned words during the platform
     * rollout (deletions stay on PinyinEngine peers due to librime's `|ours| < |theirs|` merge rule).
     */
    internal const val ZH_LEARNED_REMOTE = "zh_learned.userdb.txt"
    internal const val ZH_LEARNED_LOCAL = "zh_learned.txt"
    /**
     * SebType's WubiEngine learned-words sync file: uploaded under `.userdb.txt` so existing sync servers
     * accept it unchanged, and stored locally as `sync/<dev>/wb86_learned.txt` where `WubiStore` reads it.
     */
    internal const val WB_LEARNED_REMOTE = "wb86_learned.userdb.txt"
    internal const val WB_LEARNED_LOCAL = "wb86_learned.txt"
    private const val LEGACY_RIME_LEARNED = "rime_ice.userdb.txt"
    /**
     * SebType's KanaKanjiEngine learned-words sync file: uploaded under `.userdb.txt` so existing sync servers
     * accept it unchanged, and stored locally as `japanese/ja_learned/<dev>.tsv` where `core/src/ja_store.cpp`
     * reads it. A v0.3.x-compatible `mozc_learned.txt` is also uploaded alongside it so peers still running Mozc
     * receive Android's newly learned conversions during the rollout.
     */
    internal const val JA_LEARNED_REMOTE = "ja_learned.userdb.txt"

    sealed interface Status {
        data object Off : Status
        data object NotYet : Status
        data object Syncing : Status
        data class Synced(val atMillis: Long) : Status
        data object Offline : Status
        data object LoginFailed : Status
    }

    private val mutableStatus = MutableStateFlow<Status>(Status.Off)
    val status: StateFlow<Status> = mutableStatus

    /** What a connection check found (#452): the address and the login, apart from the last sync's outcome. */
    enum class Check { Checking, Connected, LoginFailed, Unreachable, NotSebType, Tls }

    private val mutableConnection = MutableStateFlow<Check?>(null)
    /** The saved account's last check, for the Sync page; null before one. */
    val connection: StateFlow<Check?> = mutableConnection

    /** One list of the files, the lightest request that needs the login; never retried or redirected. */
    fun check(server: SyncServer): Check = try {
        server.list()
        Check.Connected
    } catch(e: SyncLoginFailed) {
        Check.LoginFailed
    } catch(e: SSLException) {
        Check.Tls
    } catch(e: SyncHttpError) {
        Check.NotSebType // another server, or a redirect elsewhere
    } catch(e: JSONException) {
        Check.NotSebType
    } catch(e: IOException) {
        Check.Unreachable
    }

    /** Checks [account] off the main thread. */
    suspend fun check(account: SyncAccount): Check = withContext(Dispatchers.IO) { check(SyncServer(account)) }

    /** Checks the saved account in the background, shown by [connection]; nothing without one. */
    fun checkConnection(context: Context) {
        val app = context.applicationContext
        if(mutableConnection.value == Check.Checking) return
        mutableConnection.value = Check.Checking
        scope.launch {
            val account = if(app.unlocked) SyncAccountStore.load(app) else null
            mutableConnection.value = account?.let { check(SyncServer(it)) }
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mutex = Mutex()
    @Volatile private var keyboardShown = false
    private val lastTry = AtomicLong(0L)
    private var timerStarted = false

    private fun stateFile(context: Context) = File(context.noBackupFilesDir, "sync/last-merge")

    /** Starts the half-hourly sync, once per process. */
    @Synchronized
    fun start(context: Context) {
        if(timerStarted) return
        timerStarted = true
        val app = context.applicationContext
        scope.launch { refresh(app) }
        scope.launch {
            while(true) {
                delay(TIMER_MS)
                if(!keyboardShown) sync(app)
            }
        }
    }

    @Volatile private var mozcReplay: MozcLearnedSync.Replay? = null

    // Reloaded through the keys' thread when hidden, so it lands between this keyboard's keys and the next one's;
    // KanaKanjiEngine reloads `ja_learned/*.tsv` and `mozc_learned/*.txt` in place via deploy().
    private fun replay(context: Context) = mozcReplay ?: synchronized(this) {
        val app = context.applicationContext
        mozcReplay ?: MozcLearnedSync.Replay(lazy { File(app.noBackupFilesDir, "sync/mozc-restart") }, { NativeCore.post { it() } }) {
            if(NativeCore.running(NativeCore.JAPANESE)) {
                NativeCore.save(NativeCore.JAPANESE)
                NativeCore.deploy(NativeCore.JAPANESE)
            }
        }.also { mozcReplay = it }
    }

    fun onKeyboardShown(context: Context) {
        keyboardShown = true
        replay(context).shown(true)
    }

    fun onKeyboardHidden(context: Context) {
        keyboardShown = false
        if(context.unlocked) replay(context).shown(false)
        val app = context.applicationContext
        val now = SystemClock.elapsedRealtime()
        val last = lastTry.get()
        if(now - last < RETRY_MS || !lastTry.compareAndSet(last, now)) return
        scope.launch { sync(app) }
    }

    /** The status from the saved account and the last merge, for a new process (the settings screen). */
    suspend fun refresh(context: Context) = withContext(Dispatchers.IO) {
        if(!context.unlocked) return@withContext
        val account = SyncAccountStore.load(context)
        if(account?.enabled != true) mutableStatus.value = Status.Off
        else if(mutableStatus.value == Status.Off) mutableStatus.value =
            stateFile(context).takeIf { it.isFile }?.lastModified()?.let { Status.Synced(it) } ?: Status.NotYet
    }

    private fun user(context: Context) = Engines.userDir(context)

    // Set while Pinyin has something to merge: a commit it may have learned from, or a download. A file,
    // so a commit before the process ends is still synced.
    private fun mergeFile(context: Context) = File(context.noBackupFilesDir, "sync/merge-needed")
    @Volatile private var mergeMarked = false

    private fun markMerge(context: Context) {
        mergeMarked = true
        mergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
    }

    /** 中文 (拼音) committed text where PinyinEngine learns: the next sync merges. */
    fun onChineseCommit(context: Context) {
        if(mergeMarked) return
        val app = context.applicationContext
        mergeMarked = true
        scope.launch { markMerge(app) }
    }

    // Set while Wubi has something to merge: a commit it may have learned from, forget, or a download.
    private fun wubiMergeFile(context: Context) = File(context.noBackupFilesDir, "sync/wb-merge-needed")
    @Volatile private var wubiMergeMarked = false

    private fun markWubiMerge(context: Context) {
        wubiMergeMarked = true
        wubiMergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
    }

    /** 中文 (五笔) committed text (or forgot learned words): the next sync compacts and reloads Wubi. */
    fun onWubiCommit(context: Context) {
        if(wubiMergeMarked) return
        val app = context.applicationContext
        wubiMergeMarked = true
        scope.launch { markWubiMerge(app) }
    }

    /** Returns this device's sync ID from `installation.yaml`, generating one on fresh installs without Rime. */
    internal fun ensureInstallationId(userDir: File): String {
        RimeMigration.readInstallationId(userDir)?.let { return it }
        val id = UUID.randomUUID().toString()
        ChineseWordSync.replace(File(userDir, "installation.yaml"), "installation_id: \"$id\"\n".toByteArray())
        return id
    }

    private fun sha256(bytes: ByteArray) =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    suspend fun sync(context: Context): Unit = withContext(Dispatchers.IO) {
        if(!context.unlocked) return@withContext
        mutex.withLock {
            val account = SyncAccountStore.load(context)
            if(account?.enabled != true) { mutableStatus.value = Status.Off; return@withLock }
            val previous = mutableStatus.value
            mutableStatus.value = Status.Syncing
            mutableStatus.value = try {
                val server = SyncServer(account)
                syncWith(context, server).also { CrashReports.upload(context, server) }
            } catch(e: SyncLoginFailed) {
                Status.LoginFailed
            } catch(e: IOException) {
                // No address, port or words in the log (H10): only what kind of failure it was.
                Log.w(TAG, "Sync failed (${e.javaClass.simpleName})")
                Status.Offline
            } ?: previous
        }
    }

    /** One sync; null if Rime was busy (the keyboard came up), so it is left for the next one. */
    private suspend fun syncWith(context: Context, server: SyncServer): Status? {
        val sync = File(user(context), "sync")
        val jaDir = Engines.japaneseDir(context)
        val legacyMozcDir = Engines.mozcDir(context)
        var remote = server.list()
        val own = ensureInstallationId(user(context))
        PersonalDictionarySync.dropOldChineseCopies(context, sync)
        val mine = MozcLearnedSync.ownIds(jaDir, legacyMozcDir)
        // Devices that already publish SebType's native formats supersede their legacy Rime/Mozc files.
        val hasNewZh = remote.filter { it.name == ZH_LEARNED_REMOTE }.map { it.device }.toSet()
        val hasNewJa = remote.filter { it.name == JA_LEARNED_REMOTE }.map { it.device }.toSet()
        for(file in remote) {
            val dictionary = file.name in PersonalDictionarySync.FILES
            val jaLearned = file.name == JA_LEARNED_REMOTE
            val legacyJaPicks = file.name == MozcLearnedSync.FILE
            val picks = jaLearned || legacyJaPicks
            val zhLearned = file.name == ZH_LEARNED_REMOTE
            val wbLearned = file.name == WB_LEARNED_REMOTE
            if(file.device == own || !DEVICE.matches(file.device) || !(dictionary || picks || FILE.matches(file.name))) continue
            // Skip legacy Rime snapshot once a peer publishes zh_learned.userdb.txt.
            if(file.name == LEGACY_RIME_LEARNED && file.device in hasNewZh) {
                File(sync, "${file.device}/$LEGACY_RIME_LEARNED").delete()
                continue
            }
            // Skip legacy mozc_learned.txt once a peer publishes ja_learned.userdb.txt.
            if(legacyJaPicks && file.device in hasNewJa) {
                File(jaDir, "${JapaneseData.LEGACY_LEARNED_SYNC_DIR}/${file.device}.txt").delete()
                continue
            }
            if(picks && (file.size > MozcLearnedSync.MAX_BYTES || file.device in mine)) continue
            val local = when {
                jaLearned -> File(jaDir, "${JapaneseData.LEARNED_SYNC_DIR}/${file.device}.tsv")
                legacyJaPicks -> File(jaDir, "${JapaneseData.LEGACY_LEARNED_SYNC_DIR}/${file.device}.txt")
                zhLearned -> File(sync, "${file.device}/$ZH_LEARNED_LOCAL")
                wbLearned -> File(sync, "${file.device}/$WB_LEARNED_LOCAL")
                else -> File(sync, "${file.device}/${file.name}")
            }
            val old = local.takeIf { it.isFile }?.readBytes()
            if(old != null && sha256(old) == file.sha256) continue
            // Bounded too, for a server that sends more than its list said.
            val bytes = if(picks) server.download(file, MozcLearnedSync.MAX_BYTES) ?: continue else server.download(file)
            // The copy kept here is what the next download is compared with, so it is saved after the words.
            if(dictionary) PersonalDictionarySync.takeIn(context, file.name, bytes, old)
            local.parentFile!!.mkdirs()
            val tmp = File(local.path + ".tmp")
            tmp.writeBytes(bytes)
            if(!tmp.renameTo(local)) throw IOException("can't save a download")
            if(jaLearned) File(jaDir, "${JapaneseData.LEGACY_LEARNED_SYNC_DIR}/${file.device}.txt").delete()
            when {
                picks -> replay(context).mark()
                wbLearned -> markWubiMerge(context)
                !dictionary -> markMerge(context)
            }
        }
        // Also one left pending by an earlier sync that failed after its download.
        replay(context).arrange()

        if(mergeFile(context).exists() || remote.none { it.device == own }) {
            if(keyboardShown) return null
            // Cleared first: a commit during the merge marks it again.
            mergeMarked = false
            mergeFile(context).delete()
            if(!Engines.syncChinese(context)) { markMerge(context); return null }
            stateFile(context).apply { parentFile!!.mkdirs(); writeText("") }
        }

        val hasOwnWubiData = File(user(context), ChineseData.WUBI_LEARNED).isFile ||
            File(user(context), "wb86_learned.wal").isFile
        if(wubiMergeFile(context).exists() || (hasOwnWubiData && remote.none { it.device == own && it.name == WB_LEARNED_REMOTE })) {
            if(keyboardShown) return null
            wubiMergeMarked = false
            wubiMergeFile(context).delete()
            if(!Engines.syncWubi(context)) { markWubiMerge(context); return null }
            stateFile(context).apply { parentFile!!.mkdirs(); writeText("") }
        }

        if(RimeMigration.migrateIfNeeded(context) == RimeMigration.MigrationResult.FAILED) {
            markMerge(context)
            return null
        }

        val uploaded = remote.filter { it.device == own }.associate { it.name to it.sha256 }
        Engines.saveJapaneseSync(context)
        val jaEntries = JapaneseData.readOwnLearned(jaDir, legacyMozcDir)
        val jaUploads = LinkedHashMap<String, ByteArray>()
        if(jaEntries.isNotEmpty() || JA_LEARNED_REMOTE in uploaded) {
            jaUploads[JA_LEARNED_REMOTE] = JapaneseData.formatLearnedTsv(jaEntries).toByteArray()
        }
        if(jaEntries.isNotEmpty() || MozcLearnedSync.FILE in uploaded) {
            jaUploads[MozcLearnedSync.FILE] = JapaneseData.formatMozcLearnedTxt(jaEntries).toByteArray()
        }
        if(jaUploads.isNotEmpty()) MozcLearnedSync.keepOwnId(jaDir, own)
        val zhFile = File(user(context), ChineseData.LEARNED)
        val zhEntries = if(zhFile.isFile) RimeMigration.parseLearnedTsv(zhFile.readText()) else emptyList()
        val zhUploads = LinkedHashMap<String, ByteArray>()
        if(zhEntries.isNotEmpty() || ZH_LEARNED_REMOTE in uploaded) {
            zhUploads[ZH_LEARNED_REMOTE] = RimeMigration.formatLearnedTsv(zhEntries).toByteArray()
        }
        // Also upload a Rime-compatible snapshot so PCs still on librime receive new Android picks during the
        // rollout (and forget() clears any previously uploaded rime_ice.userdb.txt on the server).
        if(zhEntries.isNotEmpty() || LEGACY_RIME_LEARNED in uploaded) {
            zhUploads[LEGACY_RIME_LEARNED] = RimeMigration.formatRimeUserdbSnapshot(zhEntries).toByteArray()
        }
        val wbFile = File(user(context), ChineseData.WUBI_LEARNED)
        val wbEntries = if(wbFile.isFile) ChineseData.parseWubiLearnedTsv(wbFile.readText()) else emptyList()
        val wbUploads = LinkedHashMap<String, ByteArray>()
        if(wbEntries.isNotEmpty() || WB_LEARNED_REMOTE in uploaded) {
            wbUploads[WB_LEARNED_REMOTE] = ChineseData.formatWubiLearnedTsv(wbEntries).toByteArray()
        }
        val files = zhUploads + wbUploads + jaUploads
        MozcLearnedSync.uploadAll((files + PersonalDictionarySync.snapshots(context)).filter { (name, bytes) -> uploaded[name] != sha256(bytes) }) { name, bytes ->
            server.upload(own, name, bytes)
        }
        return Status.Synced(System.currentTimeMillis())
    }

    /** Saves the account with sync on or off, in the background, and syncs at once when on. */
    fun setEnabled(context: Context, account: SyncAccount, enabled: Boolean, checked: Check? = null) {
        if(checked != null) mutableConnection.value = checked
        val app = context.applicationContext
        scope.launch {
            SyncAccountStore.save(app, account.copy(enabled = enabled))
            mutableStatus.value = if(enabled) Status.NotYet else Status.Off
            if(enabled) sync(app)
        }
    }

    /**
     * Deletes the learned words stored on the server (Decisions #2, #73) and turns sync off, so this
     * phone doesn't upload its own again until sync is turned back on. The phone's learned words stay.
     * [onDone] runs on the main thread with whether it worked.
     */
    fun deleteOnServer(context: Context, onDone: (Boolean) -> Unit) {
        val app = context.applicationContext
        scope.launch {
            val deleted = mutex.withLock {
                val account = SyncAccountStore.load(app) ?: return@withLock false
                try {
                    SyncServer(account).deleteAll()
                } catch(e: IOException) {
                    Log.w(TAG, "Deleting on the server failed (${e.javaClass.simpleName})")
                    return@withLock false
                }
                SyncAccountStore.save(app, account.copy(enabled = false))
                mutableStatus.value = Status.Off
                true
            }
            withContext(Dispatchers.Main) { onDone(deleted) }
        }
    }
}
