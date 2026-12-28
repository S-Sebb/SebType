package dev.sebb.sebtype.sync

import android.content.Context
import android.os.SystemClock
import android.os.UserManager
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import dev.sebb.sebtype.Engines
import dev.sebb.sebtype.core.ChineseWordSync
import dev.sebb.sebtype.core.NativeClient
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.core.NativeHttpTransport
import dev.sebb.sebtype.data.ChineseData
import dev.sebb.sebtype.data.RimeMigration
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
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.KeyStore
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLException
import kotlin.io.encoding.Base64
import kotlin.io.encoding.ExperimentalEncodingApi

/** The user's own sync server and login (#12, Decisions #2: bring your own server, its own login). */
data class SyncAccount(val server: String, val user: String, val password: String, val enabled: Boolean) {
    companion object {
        /** "host", "host:port/path" or "https://…" as an https URL without a trailing slash; null for anything else. */
        fun normalizeServer(text: String): String? = NativeClient.normalizeServer(text)
    }
}

/**
 * The account, encrypted with a key that never leaves the Android Keystore, in no-backup storage: out of
 * backups, device transfer and settings exports (H10, #26), as nothing else touches that file.
 */
object SyncAccountStore {
    private const val KEY_ALIAS = "sebtype_sync_account"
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
        } catch (e: Exception) {
            Log.w(TAG, "Can't read the sync account (${e.javaClass.simpleName})")
            null
        }
    }

    @Synchronized
    fun save(context: Context, account: SyncAccount?) {
        val file = file(context)
        current.value = account
        if (account == null) { file.delete(); return }
        val json = JSONObject().put("server", account.server).put("user", account.user)
            .put("password", account.password).put("enabled", account.enabled)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key()) }
        val sealed = cipher.iv + cipher.doFinal(json.toString().toByteArray())
        ChineseWordSync.replace(file, sealed)
    }

    private const val TAG = "SebType sync"
}

class SyncLoginFailed : IOException("login failed")

/** The server answered with an error status other than a login failure. */
class SyncHttpError(val code: Int) : IOException("HTTP $code")

/**
 * Thin Android `HttpURLConnection`-backed [NativeHttpTransport] passed into Rust `sebtype-client`
 * via JNI (`NativeClient`), honoring Android system proxy, TLS, and `NetworkSecurityConfig` without
 * bundling curl/native-tls in `libsebtype.so` (#923 Phase 3A).
 */
@OptIn(ExperimentalEncodingApi::class)
class SyncServer(
    private val account: SyncAccount,
    private val open: (URL) -> HttpURLConnection = { it.openConnection() as HttpsURLConnection },
) : NativeHttpTransport {
    data class RemoteFile(val device: String, val name: String, val sha256: String, val size: Long = 0)

    private val auth = "Basic " + Base64.encode("${account.user}:${account.password}".toByteArray())

    override fun request(method: String, path: String, body: ByteArray?, maxResponseBytes: Long): ByteArray {
        val url = try {
            URL(account.server + path)
        } catch (e: IOException) {
            return NativeHttpTransport.ioError(e.message ?: "bad url")
        }
        if (url.protocol != "https") return NativeHttpTransport.ioError("not https")
        val c = try {
            open(url)
        } catch (e: SSLException) {
            return NativeHttpTransport.tlsError(e.message ?: "TLS error")
        } catch (e: IOException) {
            return NativeHttpTransport.ioError(e.message ?: "open failed")
        }
        try {
            c.requestMethod = method
            c.connectTimeout = 15_000
            c.readTimeout = 30_000
            c.useCaches = false
            c.instanceFollowRedirects = false // credentials stay on the configured server only
            c.setRequestProperty("Authorization", auth)
            if (body != null) {
                c.doOutput = true
                c.setFixedLengthStreamingMode(body.size)
                c.outputStream.use { it.write(body) }
            }
            val code = c.responseCode
            // Never read response bodies on PUT/DELETE: avoids buffering arbitrary server responses
            // or failing on stream reads after the server already committed the mutation.
            if (code !in 200..299 || method == "PUT" || method == "DELETE") {
                return NativeHttpTransport.ok(code, ByteArray(0))
            }
            val respBody = c.inputStream.use { stream ->
                if (maxResponseBytes >= 0) {
                    MozcLearnedSync.readAtMost(stream, maxResponseBytes) ?: return NativeHttpTransport.tooLarge()
                } else {
                    stream.readBytes()
                }
            }
            return NativeHttpTransport.ok(code, respBody)
        } catch (e: SSLException) {
            return NativeHttpTransport.tlsError(e.message ?: "TLS error")
        } catch (e: IOException) {
            return NativeHttpTransport.ioError(e.message ?: "network error")
        } finally {
            c.disconnect()
        }
    }

    private fun throwFromStatus(rc: Int) {
        when {
            rc == 0 -> return
            rc == -1 -> throw SyncLoginFailed()
            rc > 0 -> throw SyncHttpError(rc)
            else -> throw IOException("sync error ($rc)")
        }
    }

    internal fun throwFromPackedError(packed: ByteArray): Nothing {
        when (packed.firstOrNull()?.toInt() ?: 3) {
            1 -> throw SyncLoginFailed()
            2 -> {
                val code = if (packed.size >= 3) ((packed[1].toInt() and 0xFF) shl 8) or (packed[2].toInt() and 0xFF) else 500
                throw SyncHttpError(code)
            }
            4 -> throw JSONException("not a SebType sync server")
            6 -> throw SSLException(String(packed, 1, packed.size - 1, Charsets.UTF_8))
            else -> throw IOException(if (packed.size > 1) String(packed, 1, packed.size - 1, Charsets.UTF_8) else "network error")
        }
    }

    fun list(): List<RemoteFile> {
        val packed = NativeClient.syncListFiles(this)
        if (packed.isEmpty() || packed[0] != 0.toByte()) throwFromPackedError(packed)
        val arr = JSONArray(String(packed, 1, packed.size - 1, Charsets.UTF_8))
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            RemoteFile(o.getString("device"), o.getString("name"), o.getString("sha256"), o.optLong("size"))
        }
    }

    fun download(file: RemoteFile): ByteArray {
        val packed = NativeClient.syncDownload(this, file.device, file.name, -1L)
        if (packed.isEmpty() || packed[0] != 0.toByte()) throwFromPackedError(packed)
        return packed.copyOfRange(1, packed.size)
    }

    fun download(file: RemoteFile, max: Long): ByteArray? {
        val packed = NativeClient.syncDownload(this, file.device, file.name, max)
        if (packed.isNotEmpty() && packed[0] == 5.toByte()) return null
        if (packed.isEmpty() || packed[0] != 0.toByte()) throwFromPackedError(packed)
        return packed.copyOfRange(1, packed.size)
    }

    fun upload(device: String, name: String, bytes: ByteArray) =
        throwFromStatus(NativeClient.syncUpload(this, device, name, bytes))

    fun uploadCrashReport(name: String, bytes: ByteArray) =
        throwFromStatus(NativeClient.syncUploadCrashReport(this, name, bytes))

    fun deleteAll() = throwFromStatus(NativeClient.syncDeleteAll(this))
}

/** False until the phone is first unlocked after a restart: the app's files can't be read yet. */
val Context.unlocked get() = getSystemService(UserManager::class.java).isUserUnlocked

/**
 * Thin Android lifecycle/scheduling shim over Rust `sebtype-client::sync_client` (`NativeClient`)
 * for background sync of 中文 (拼音/五笔), 日本語, and English personal dictionaries (#12, #14, #409, #923 Phase 3A).
 */
object Sync {
    private const val TAG = "SebType sync"
    private const val TIMER_MS = 30 * 60_000L
    private const val RETRY_MS = 60_000L
    internal const val ZH_LEARNED_REMOTE = "zh_learned.userdb.txt"
    internal const val ZH_LEARNED_LOCAL = "zh_learned.txt"
    internal const val WB_LEARNED_REMOTE = "wb86_learned.userdb.txt"
    internal const val WB_LEARNED_LOCAL = "wb86_learned.txt"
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

    enum class Check { Checking, Connected, LoginFailed, Unreachable, NotSebType, Tls }

    private val mutableConnection = MutableStateFlow<Check?>(null)
    val connection: StateFlow<Check?> = mutableConnection

    fun check(server: SyncServer): Check = when (NativeClient.syncCheck(server)) {
        0 -> Check.Connected
        1 -> Check.LoginFailed
        3 -> Check.NotSebType
        4 -> Check.Tls
        else -> Check.Unreachable
    }

    suspend fun check(account: SyncAccount): Check = withContext(Dispatchers.IO) { check(SyncServer(account)) }

    fun checkConnection(context: Context) {
        val app = context.applicationContext
        if (mutableConnection.value == Check.Checking) return
        setConnection(app, Check.Checking)
        scope.launch {
            val account = if (app.unlocked) SyncAccountStore.load(app) else null
            setConnection(app, account?.let { check(SyncServer(it)) })
        }
    }

    const val ACTION_SYNC_STATE = "dev.sebb.sebtype.ACTION_SYNC_STATE"

    private fun broadcastSyncState(context: Context) {
        runCatching {
            context.sendBroadcast(
                android.content.Intent(ACTION_SYNC_STATE).setPackage(context.packageName),
            )
        }
    }

    private fun setStatus(context: Context, next: Status) {
        mutableStatus.value = next
        broadcastSyncState(context)
    }

    private fun setConnection(context: Context, next: Check?) {
        mutableConnection.value = next
        broadcastSyncState(context)
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mutex = Mutex()
    @Volatile private var keyboardShown = false
    private val lastTry = AtomicLong(0L)
    private var timerStarted = false

    private fun stateFile(context: Context) = File(context.noBackupFilesDir, "sync/last-merge")

    @Synchronized
    fun start(context: Context) {
        if (timerStarted) return
        timerStarted = true
        val app = context.applicationContext
        scope.launch { refresh(app) }
        scope.launch {
            while (true) {
                delay(TIMER_MS)
                if (!keyboardShown) sync(app)
            }
        }
    }

    @Volatile private var mozcReplay: MozcLearnedSync.Replay? = null
    private fun mozcRestartFile(context: Context) = File(context.noBackupFilesDir, "sync/mozc-restart")

    private fun replay(context: Context) = mozcReplay ?: synchronized(this) {
        val app = context.applicationContext
        mozcReplay ?: MozcLearnedSync.Replay(lazy { mozcRestartFile(app) }, { NativeCore.post { it() } }) {
            if (NativeCore.running(NativeCore.JAPANESE)) {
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
        if (context.unlocked) replay(context).shown(false)
        val app = context.applicationContext
        val now = SystemClock.elapsedRealtime()
        val last = lastTry.get()
        if (now - last < RETRY_MS || !lastTry.compareAndSet(last, now)) return
        scope.launch { sync(app) }
    }

    suspend fun refresh(context: Context) = withContext(Dispatchers.IO) {
        if (!context.unlocked) return@withContext
        val account = SyncAccountStore.load(context)
        if (account?.enabled != true) setStatus(context, Status.Off)
        else if (mutableStatus.value == Status.Off) setStatus(
            context,
            stateFile(context).takeIf { it.isFile }?.lastModified()?.let { Status.Synced(it) } ?: Status.NotYet,
        )
    }

    private fun user(context: Context) = Engines.userDir(context)
    private fun mergeFile(context: Context) = File(context.noBackupFilesDir, "sync/merge-needed")
    private val chineseCommitGen = AtomicLong(0L)
    private val chineseSyncedGen = AtomicLong(0L)
    private val chineseMarkerLock = Any()
    private val chineseMarkerPending = AtomicBoolean(false)

    private fun markMerge(context: Context) {
        chineseCommitGen.incrementAndGet()
        synchronized(chineseMarkerLock) {
            mergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
            chineseMarkerPending.set(true)
        }
    }

    fun onChineseCommit(context: Context) {
        chineseCommitGen.incrementAndGet()
        if (!chineseMarkerPending.compareAndSet(false, true)) return
        val app = context.applicationContext
        scope.launch {
            synchronized(chineseMarkerLock) {
                if (chineseCommitGen.get() != chineseSyncedGen.get()) {
                    mergeFile(app).apply { parentFile!!.mkdirs(); createNewFile() }
                } else {
                    chineseMarkerPending.set(false)
                    if (chineseCommitGen.get() != chineseSyncedGen.get() &&
                        chineseMarkerPending.compareAndSet(false, true)
                    ) {
                        mergeFile(app).apply { parentFile!!.mkdirs(); createNewFile() }
                    }
                }
            }
        }
    }

    private fun wubiMergeFile(context: Context) = File(context.noBackupFilesDir, "sync/wb-merge-needed")
    private val wubiCommitGen = AtomicLong(0L)
    private val wubiSyncedGen = AtomicLong(0L)
    private val wubiMarkerLock = Any()
    private val wubiMarkerPending = AtomicBoolean(false)

    private fun markWubiMerge(context: Context) {
        wubiCommitGen.incrementAndGet()
        synchronized(wubiMarkerLock) {
            wubiMergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
            wubiMarkerPending.set(true)
        }
    }

    fun onWubiCommit(context: Context) {
        wubiCommitGen.incrementAndGet()
        if (!wubiMarkerPending.compareAndSet(false, true)) return
        val app = context.applicationContext
        scope.launch {
            synchronized(wubiMarkerLock) {
                if (wubiCommitGen.get() != wubiSyncedGen.get()) {
                    wubiMergeFile(app).apply { parentFile!!.mkdirs(); createNewFile() }
                } else {
                    wubiMarkerPending.set(false)
                    if (wubiCommitGen.get() != wubiSyncedGen.get() &&
                        wubiMarkerPending.compareAndSet(false, true)
                    ) {
                        wubiMergeFile(app).apply { parentFile!!.mkdirs(); createNewFile() }
                    }
                }
            }
        }
    }

    internal fun ensureInstallationId(userDir: File): String =
        NativeClient.rimeEnsureInstallationId(userDir.path) ?: throw IOException("can't ensure installation_id")

    suspend fun sync(context: Context): Unit = withContext(Dispatchers.IO) {
        if (!context.unlocked) return@withContext
        mutex.withLock {
            val account = SyncAccountStore.load(context)
            if (account?.enabled != true) { setStatus(context, Status.Off); return@withLock }
            val previous = mutableStatus.value
            setStatus(context, Status.Syncing)
            val next = try {
                val server = SyncServer(account)
                syncWith(context, server).also { CrashReports.upload(context, server) }
            } catch (e: SyncLoginFailed) {
                Status.LoginFailed
            } catch (e: IOException) {
                Log.w(TAG, "Sync failed (${e.javaClass.simpleName})")
                Status.Offline
            } ?: previous
            setStatus(context, next)
        }
    }

    private class PendingDict(val name: String, val localPath: String, val newBytes: ByteArray, val oldBytes: ByteArray?)

    private suspend fun syncWith(context: Context, server: SyncServer): Status? {
        val userDir = user(context)
        val jaDir = Engines.japaneseDir(context)
        val legacyMozcDir = Engines.mozcDir(context)
        val ownZhFile = File(context.noBackupFilesDir, "sync/${ChineseWordSync.FILE}")

        // android_pull persists each pending-merge/replay marker immediately after committing its
        // downloaded learned snapshot, so a mid-pull failure, PersonalDictionarySync.takeIn error,
        // or process kill never strands learned words on disk without scheduling a merge/replay.
        val pullPacked = NativeClient.syncAndroidPull(
            server,
            userDir.path,
            jaDir.path,
            legacyMozcDir.path,
            ownZhFile.path,
            mergeFile(context).path,
            wubiMergeFile(context).path,
            mozcRestartFile(context).path,
        )
        if (pullPacked.isEmpty() || pullPacked[0] != 0.toByte()) server.throwFromPackedError(pullPacked)

        val din = DataInputStream(pullPacked.inputStream(1, pullPacked.size - 1))
        val flags = din.readUnsignedByte()
        fun readBytes(): ByteArray = ByteArray(din.readInt()).also { din.readFully(it) }
        val ownId = String(readBytes(), Charsets.UTF_8)
        val remoteFilesJson = String(readBytes(), Charsets.UTF_8)
        val pendingCount = din.readInt()
        val pendingDicts = List(pendingCount) {
            val name = String(readBytes(), Charsets.UTF_8)
            val localPath = String(readBytes(), Charsets.UTF_8)
            val newBytes = readBytes()
            val oldBytes = if (din.readUnsignedByte() != 0) readBytes() else null
            PendingDict(name, localPath, newBytes, oldBytes)
        }

        if ((flags and 1) != 0) {
            chineseCommitGen.incrementAndGet()
            chineseMarkerPending.set(true)
        }
        if ((flags and 2) != 0) {
            wubiCommitGen.incrementAndGet()
            wubiMarkerPending.set(true)
        }
        val hasOwnRemote = (flags and 8) != 0
        val hasOwnWbRemote = (flags and 16) != 0

        // Apply personal dictionary merges BEFORE saving their local diff-baseline copies so a
        // crash or failure mid-merge retries the file on the next sync rather than skipping it.
        for (d in pendingDicts) {
            PersonalDictionarySync.takeIn(context, d.name, d.newBytes, d.oldBytes)
            ChineseWordSync.replace(File(d.localPath), d.newBytes)
        }

        replay(context).arrange()

        val zhGen = chineseCommitGen.get()
        val zhNeedsMerge = zhGen != chineseSyncedGen.get() ||
            synchronized(chineseMarkerLock) { mergeFile(context).exists() } ||
            !hasOwnRemote
        if (zhNeedsMerge) {
            if (keyboardShown) return null
            if (!Engines.syncChinese(context)) { markMerge(context); return null }
            synchronized(chineseMarkerLock) {
                if (chineseCommitGen.get() == zhGen) {
                    chineseSyncedGen.set(zhGen)
                    mergeFile(context).delete()
                    chineseMarkerPending.set(false)
                    if (chineseCommitGen.get() != zhGen &&
                        chineseMarkerPending.compareAndSet(false, true)
                    ) {
                        mergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
                    }
                } else {
                    mergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
                    chineseMarkerPending.set(true)
                }
            }
            stateFile(context).apply { parentFile!!.mkdirs(); writeText("") }
        }

        val hasOwnWubiData = File(userDir, ChineseData.WUBI_LEARNED).isFile ||
            File(userDir, "wb86_learned.wal").isFile
        val wbGen = wubiCommitGen.get()
        val wbNeedsMerge = wbGen != wubiSyncedGen.get() ||
            synchronized(wubiMarkerLock) { wubiMergeFile(context).exists() } ||
            (hasOwnWubiData && !hasOwnWbRemote)
        if (wbNeedsMerge) {
            if (keyboardShown) return null
            if (!Engines.syncWubi(context)) { markWubiMerge(context); return null }
            synchronized(wubiMarkerLock) {
                if (wubiCommitGen.get() == wbGen) {
                    wubiSyncedGen.set(wbGen)
                    wubiMergeFile(context).delete()
                    wubiMarkerPending.set(false)
                    if (wubiCommitGen.get() != wbGen &&
                        wubiMarkerPending.compareAndSet(false, true)
                    ) {
                        wubiMergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
                    }
                } else {
                    wubiMergeFile(context).apply { parentFile!!.mkdirs(); createNewFile() }
                    wubiMarkerPending.set(true)
                }
            }
            stateFile(context).apply { parentFile!!.mkdirs(); writeText("") }
        }

        if (RimeMigration.migrateIfNeeded(context) == RimeMigration.MigrationResult.FAILED) {
            markMerge(context)
            return null
        }

        Engines.saveJapaneseSync(context)
        val dictSnapshots = PersonalDictionarySync.snapshots(context)
        val packedDicts = ByteArrayOutputStream().apply {
            val dout = DataOutputStream(this)
            dout.writeInt(dictSnapshots.size)
            for ((name, bytes) in dictSnapshots) {
                val nb = name.toByteArray(Charsets.UTF_8)
                dout.writeInt(nb.size); dout.write(nb)
                dout.writeInt(bytes.size); dout.write(bytes)
            }
        }.toByteArray()

        val pushRc = NativeClient.syncAndroidPush(
            server,
            ownId,
            remoteFilesJson,
            userDir.path,
            jaDir.path,
            legacyMozcDir.path,
            packedDicts,
        )
        when {
            pushRc >= 0 -> return Status.Synced(System.currentTimeMillis())
            pushRc == -1 -> throw SyncLoginFailed()
            pushRc <= -1000 -> throw SyncHttpError(-(pushRc + 1000))
            else -> throw IOException("sync push failed ($pushRc)")
        }
    }

    fun setEnabled(context: Context, account: SyncAccount, enabled: Boolean, checked: Check? = null) {
        val app = context.applicationContext
        if (checked != null) setConnection(app, checked)
        scope.launch {
            SyncAccountStore.save(app, account.copy(enabled = enabled))
            setStatus(app, if (enabled) Status.NotYet else Status.Off)
            if (enabled) sync(app)
        }
    }

    fun deleteOnServer(context: Context, onDone: (Boolean) -> Unit) {
        val app = context.applicationContext
        scope.launch {
            val deleted = mutex.withLock {
                val account = SyncAccountStore.load(app) ?: return@withLock false
                try {
                    SyncServer(account).deleteAll()
                } catch (e: IOException) {
                    Log.w(TAG, "Deleting on the server failed (${e.javaClass.simpleName})")
                    return@withLock false
                }
                SyncAccountStore.save(app, account.copy(enabled = false))
                setStatus(app, Status.Off)
                true
            }
            withContext(Dispatchers.Main) { onDone(deleted) }
        }
    }
}
