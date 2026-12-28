package dev.sebb.sebtype

import android.app.Activity
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.IntentCompat
import dev.sebb.sebtype.core.NativeClient
import dev.sebb.sebtype.data.Prefs
import dev.sebb.sebtype.settings.SettingsActivity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runInterruptible
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.lang.ref.WeakReference
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.TimeUnit

/**
 * SebType's own update check and install (#422): the latest GitHub release of S-Sebb/SebType, once a day
 * ([UpdateJob]) while Settings › About's switch is on, and from that screen's "Check for updates". The
 * request carries nothing but itself: no login, no device ID, and SebType's own User-Agent instead of
 * Android's, which names the phone's model. A newer release shows in the settings and as a notification;
 * tapping either downloads its APK into the cache and hands it to Android's installer, which only takes an
 * APK signed with SebType's key.
 */
object Updates {
    /** A release newer than this app: its version (x.y.z), its arm64 APK's URL, and its release notes (markdown, if any) */
    data class Release(val version: String, val apk: String, val notes: String? = null)

    /** One published release entry in the paginated "What's new" history feed (Phase 3B). */
    data class ReleaseEntry(val version: String, val notes: String)

    /** One page of GitHub `/releases?per_page=N&page=P` parsed by `sebtype-client`. */
    data class ReleasesPage(val entries: List<ReleaseEntry>, val rawCount: Int)

    /** One styled run inside a release-notes line */
    data class NoteSpan(val text: String, val bold: Boolean = false, val code: Boolean = false)

    /** One block of a GitHub release's body, parsed without HTML (#428) */
    sealed interface NoteLine {
        data class Heading(val text: String) : NoteLine
        data class Bullet(val spans: List<NoteSpan>) : NoteLine
        data class Text(val spans: List<NoteSpan>) : NoteLine
    }

    sealed interface Status {
        data object Idle : Status
        data object Checking : Status
        data object UpToDate : Status
        data object CheckFailed : Status
        data class Downloading(val percent: Int) : Status
        /** Sent to Android's "Install unknown apps" for SebType; coming back goes on ([resumed]) */
        data object NeedsPermission : Status
        data object Installing : Status
        /** [text]: a string resource, formatted with [detail] */
        data class Failed(val text: Int, val detail: String = "") : Status
    }

    /** What the settings show while a check or an install runs */
    val status = MutableStateFlow<Status>(Status.Idle)
    /** The newer release found last, kept across restarts until it is installed */
    val available = MutableStateFlow<Release?>(null)

    /** The settings' intent extra that installs [available], from the notification */
    const val EXTRA_INSTALL = "dev.sebb.sebtype.INSTALL_UPDATE"
    private const val JOB = 422
    private const val CHANNEL = "updates"
    private const val TAG = "SebType updates"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    // [available] as saved, read by [start]: a notification tapped after the process died waits for it.
    private val restored = CompletableDeferred<Unit>()
    private val installLock = Any()
    private var foregroundActivity: WeakReference<Activity>? = null
    private var activeAttempt: InstallAttempt? = null
    private var lastSessionId: Int = PackageInstaller.SessionInfo.INVALID_ID
    private var watchdogJob: Job? = null
    private var checkJob: Job? = null
    private var installJob: Job? = null
    private var fetchGeneration: Long = 0L
    private var appliedGeneration: Long = 0L

    // Mutable internal timeouts and [resetForTest] exist for unit tests.
    internal var commitTimeoutMs = 20_000L
    internal var launchTimeoutMs = 15_000L
    internal var reconcilePollMs = 1_000L
    internal var resumeStallTimeoutMs = 15_000L
    internal var installTimeoutMs = 60_000L

    internal data class SessionState(val progress: Float)

    internal interface InstallHost {
        fun sessionState(sessionId: Int): SessionState?
        fun abandonSession(sessionId: Int)
        fun launchConfirmation(intent: Intent)
    }

    internal data class InstallAttempt(
        val sessionId: Int,
        val pendingConfirmation: Intent? = null,
        val confirmationLaunched: Boolean = false,
        val sawPauseAfterLaunch: Boolean = false,
    )

    internal sealed interface InstallRefresh {
        data class Ready(val release: Release) : InstallRefresh
        data object UpToDate : InstallRefresh
        data object Failed : InstallRefresh
    }

    suspend fun awaitRestored() = restored.await()

    private fun store(context: Context) = context.getSharedPreferences("updates", Context.MODE_PRIVATE)

    /** True the first time the settings show the daily check's switch */
    fun firstMet(context: Context): Boolean {
        val p = store(context)
        if (p.getBoolean("met", false)) return false
        p.edit().putBoolean("met", true).apply()
        return true
    }

    /** Whether this build checks: a release build always, a debug build only for a test release ([updateSource]) */
    fun enabled(context: Context) = updateSource(context) != null

    /** From [App]: the release found last, and the daily check scheduled while its switch is on. */
    fun start(context: Context) {
        val app = context.applicationContext
        scope.launch {
            val on = enabled(app)
            if (on) available.value = saved(app)
            restored.complete(Unit)
            if (!on) return@launch
            Prefs.flow(app, Prefs.UPDATE_CHECK).distinctUntilChanged().collect { schedule(app, it) }
        }
    }

    private fun schedule(context: Context, on: Boolean) {
        val jobs = context.getSystemService(JobScheduler::class.java)
        if (!on) return jobs.cancel(JOB)
        // Not persisted, which would need RECEIVE_BOOT_COMPLETED: the keyboard starts this process after a reboot.
        if (jobs.getPendingJob(JOB) != null) return
        jobs.schedule(JobInfo.Builder(JOB, ComponentName(context, UpdateJob::class.java))
            .setPeriodic(TimeUnit.DAYS.toMillis(1))
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
            .build())
    }

    /**
     * Whether [version] (plain x.y.z) is newer than the installed [versionName], delegated to
     * pure-Rust `sebtype-client::update::newer_android_version` via [NativeClient].
     */
    fun newer(version: String, versionName: String): Boolean =
        NativeClient.updateNewerAndroid(version, versionName)

    /** GitHub's latest release ([json]), if its tag v<x.y.z> is newer than [versionName] and it has its arm64 APK. */
    fun release(json: String, versionName: String): Release? {
        val raw = NativeClient.updateParseAndroidRelease(json, versionName) ?: return null
        if (raw.startsWith("ERR:")) throw IOException(raw.removePrefix("ERR:"))
        val o = JSONObject(raw)
        val notes = if (o.isNull("notes")) null else o.optString("notes").trim().ifEmpty { null }
        return Release(o.getString("version"), o.getString("apk"), notes)
    }

    /** Parses a paginated GitHub `/releases?per_page=N&page=P` JSON array via `sebtype-client`. */
    fun parseReleasesPage(json: String): ReleasesPage {
        val raw = NativeClient.updateParseReleasesPage(json)
        if (raw.startsWith("ERR:")) throw IOException(raw.removePrefix("ERR:"))
        val o = JSONObject(raw)
        val arr = o.getJSONArray("entries")
        val entries = List(arr.length()) { i ->
            val e = arr.getJSONObject(i)
            ReleaseEntry(e.getString("version"), e.optString("notes", ""))
        }
        return ReleasesPage(entries, o.optInt("raw_count", 0))
    }

    /** Parses GitHub release notes markdown via pure-Rust `sebtype-client::update::parse_notes`. */
    fun parseNotes(markdown: String?): List<NoteLine> {
        if (markdown.isNullOrBlank()) return emptyList()
        val arr = JSONArray(NativeClient.updateParseNotes(markdown))
        fun spans(a: JSONArray) = List(a.length()) { i ->
            val s = a.getJSONObject(i)
            NoteSpan(s.getString("text"), bold = s.optBoolean("bold"), code = s.optBoolean("code"))
        }
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            when (o.getString("kind")) {
                "heading" -> NoteLine.Heading(o.getString("value"))
                "bullet" -> NoteLine.Bullet(spans(o.getJSONArray("value")))
                else -> NoteLine.Text(spans(o.getJSONArray("value")))
            }
        }
    }

    private fun saved(context: Context): Release? {
        val p = store(context)
        val release = Release(
            p.getString("version", null) ?: return null,
            p.getString("apk", null) ?: return null,
            p.getString("notes", null)?.trim()?.ifEmpty { null },
        )
        if (newer(release.version, BuildConfig.VERSION_NAME)) return release
        p.edit().remove("version").remove("apk").remove("notes").apply() // installed since
        return null
    }

    private fun nextFetchGeneration(): Long = synchronized(installLock) { ++fetchGeneration }

    internal fun shouldApplyGeneration(generation: Long): Boolean = synchronized(installLock) {
        if (generation < appliedGeneration) return false
        appliedGeneration = generation
        true
    }

    internal fun completeCheckGeneration(
        generation: Long,
        notify: Boolean,
        release: Release?,
        persist: (Release?) -> Unit,
    ): Boolean = synchronized(installLock) {
        if (isInstallActive() || installJob?.isActive == true) {
            false
        } else if (generation < appliedGeneration) {
            if (!notify && status.value == Status.Checking) {
                status.value = if (available.value == null) Status.UpToDate else Status.Idle
            }
            false
        } else {
            appliedGeneration = generation
            persist(release)
            if (!notify) status.value = if (release == null) Status.UpToDate else Status.Idle
            true
        }
    }

    internal fun failCheckGeneration(generation: Long, notify: Boolean) {
        synchronized(installLock) {
            if (!notify && !isInstallActive() && installJob?.isActive != true) {
                if (generation >= appliedGeneration) status.value = Status.CheckFailed
                else if (status.value == Status.Checking) {
                    status.value = if (available.value == null) Status.UpToDate else Status.Idle
                }
            }
        }
    }

    private fun persistReleaseIfLatest(context: Context, generation: Long, release: Release?): Boolean =
        synchronized(installLock) {
            if (generation < appliedGeneration) return false
            appliedGeneration = generation
            persistRelease(context, release)
            true
        }

    private fun persistRelease(context: Context, release: Release?) {
        store(context).edit().apply {
            if (release == null) remove("version").remove("apk").remove("notes")
            else {
                putString("version", release.version).putString("apk", release.apk)
                if (release.notes == null) remove("notes") else putString("notes", release.notes)
            }
        }.apply()
        available.value = release
    }

    private fun isInstallActive(): Boolean {
        val s = status.value
        return s is Status.Downloading || s == Status.Installing || s == Status.NeedsPermission
    }

    /**
     * GitHub's answer ([fetch], blocking) as a newer release. A check whose job was stopped (its switch turned off)
     * ends here with a CancellationException, even if its request ignored the interrupt and finished.
     */
    internal suspend fun fetchRelease(fetch: () -> String, versionName: String): Release? {
        val json = runInterruptible(Dispatchers.IO) { fetch() }
        currentCoroutineContext().ensureActive()
        return release(json, versionName)
    }

    /** Refreshes the latest release right before downloading so a stale cached APK is never installed (#765). */
    internal suspend fun resolveForInstall(
        fetch: () -> String,
        versionName: String,
        onResolved: (Release?) -> Unit,
    ): InstallRefresh {
        val fresh = try {
            fetchRelease(fetch, versionName)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w(TAG, "Update refresh before install failed (${e.javaClass.simpleName})")
            return InstallRefresh.Failed
        }
        onResolved(fresh)
        return if (fresh != null) InstallRefresh.Ready(fresh) else InstallRefresh.UpToDate
    }

    /** Runs a silent background refresh only when automatic checks are enabled (#765). */
    internal suspend fun runBackgroundRefresh(
        autoCheckEnabled: suspend () -> Boolean,
        fetch: () -> String,
        versionName: String,
        onResolved: (Long, Release?) -> Unit,
    ): Boolean {
        if (!autoCheckEnabled()) return false
        val gen = nextFetchGeneration()
        val release = try {
            fetchRelease(fetch, versionName)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w(TAG, "Background update refresh failed (${e.javaClass.simpleName})")
            return false
        }
        onResolved(gen, release)
        return true
    }

    /** Silent background refresh when opening Settings › About (#765): updates cached release/notes only if auto-check is on. */
    fun refresh(context: Context) {
        val app = context.applicationContext
        if (!enabled(app)) return
        synchronized(installLock) {
            if (isInstallActive() || installJob?.isActive == true || checkJob?.isActive == true) return
            checkJob = scope.launch {
                val url = updateSource(app) ?: return@launch
                runBackgroundRefresh(
                    autoCheckEnabled = { Prefs.flow(app, Prefs.UPDATE_CHECK).first() },
                    fetch = { get(url) },
                    versionName = BuildConfig.VERSION_NAME,
                ) { gen, release ->
                    completeCheckGeneration(gen, notify = true, release = release) { persistRelease(app, it) }
                    broadcastUpdateState(app)
                }
            }
        }
    }

    fun checkNow(context: Context) {
        val app = context.applicationContext
        synchronized(installLock) {
            if (isInstallActive() || installJob?.isActive == true) return
            if (status.value == Status.Checking && checkJob?.isActive == true) return
            checkJob?.cancel()
            status.value = Status.Checking
            checkJob = scope.launch { check(app, notify = false) }
        }
    }

    /**
     * Asks GitHub for the latest release. [notify]: the daily check, which leaves [status] to the settings and
     * notifies of each release once. False if GitHub couldn't be reached.
     */
    suspend fun check(context: Context, notify: Boolean): Boolean = withContext(Dispatchers.IO) {
        val url = updateSource(context) ?: return@withContext true
        val gen = nextFetchGeneration()
        if (!notify) status.value = Status.Checking
        val release = try {
            fetchRelease({ get(url) }, BuildConfig.VERSION_NAME)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) { // the network, or a page that isn't GitHub's JSON
            Log.w(TAG, "Update check failed (${e.javaClass.simpleName})")
            failCheckGeneration(gen, notify)
            return@withContext false
        }
        val applied = completeCheckGeneration(gen, notify, release) { persistRelease(context, it) }
        broadcastUpdateState(context)
        // Not once the switch is off: turning it off stops the job, but its request may have finished already.
        val p = store(context)
        if (applied && notify && release != null && p.getString("notified", null) != release.version &&
            Prefs.flow(context, Prefs.UPDATE_CHECK).first() && notifyOf(context, release)
        ) {
            p.edit().putString("notified", release.version).apply()
        }
        true
    }

    private fun open(url: String) = (URL(url).openConnection() as HttpURLConnection).apply {
        connectTimeout = 15_000
        readTimeout = 30_000
        useCaches = false
        setRequestProperty("User-Agent", "SebType")
    }

    private fun get(url: String): String {
        val c = open(url)
        try {
            c.setRequestProperty("Accept", "application/vnd.github+json")
            if (c.responseCode != 200) throw IOException("HTTP ${c.responseCode}")
            return c.inputStream.bufferedReader().readText()
        } finally {
            c.disconnect()
        }
    }

    /** Opens the settings on About and installs [available] */
    fun installIntent(context: Context): Intent = Intent(context, SettingsActivity::class.java)
        .putExtra(EXTRA_INSTALL, true)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)

    /** False where SebType may not notify (Android 13+ asks first, Settings › About) */
    private fun notifyOf(context: Context, release: Release): Boolean =
        postUpdateNotification(
            context,
            context.getString(R.string.update_available, release.version),
            context.getString(R.string.update_tap),
        )

    /** Notifies the user to return to Settings when the install prompt arrived while the app was backgrounded (#768). */
    private fun notifyReadyToInstall(context: Context): Boolean {
        val title = available.value?.let { context.getString(R.string.update_available, it.version) }
            ?: context.getString(R.string.update_channel)
        return postUpdateNotification(context, title, context.getString(R.string.update_tap))
    }

    private fun postUpdateNotification(context: Context, title: String, text: String): Boolean {
        val nm = NotificationManagerCompat.from(context)
        if (!nm.areNotificationsEnabled()) return false
        nm.createNotificationChannel(NotificationChannelCompat.Builder(CHANNEL, NotificationManagerCompat.IMPORTANCE_DEFAULT)
            .setName(context.getString(R.string.update_channel)).build())
        val open = PendingIntent.getActivity(context, 0, installIntent(context),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val notification = NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(open)
            .setAutoCancel(true)
            .build()
        return try {
            nm.notify(JOB, notification)
            true
        } catch (e: SecurityException) {
            false
        }
    }

    /** Broadcast emitted to `:settings` whenever update download/install state changes (#923). */
    const val ACTION_UPDATE_STATE = "dev.sebb.sebtype.ACTION_UPDATE_STATE"
    const val EXTRA_CONFIRM_INTENT = "confirm_intent"

    private var settingsForeground = false

    private fun ipcInstallHost(app: Context) = object : InstallHost {
        override fun sessionState(sessionId: Int) = sessionState(app, sessionId)
        override fun abandonSession(sessionId: Int) = abandonSession(app, sessionId)
        override fun launchConfirmation(intent: Intent) {
            NotificationManagerCompat.from(app).cancel(JOB)
            broadcastUpdateState(app, confirmIntent = intent)
        }
    }

    /** Starts an update download & PackageInstaller commit from IPC (`:settings` process). */
    fun startInstallFromIpc(context: Context) {
        val app = context.applicationContext
        if (status.value == Status.Installing) {
            val fg = synchronized(installLock) { settingsForeground }
            if (fg) reconcileInstalling(ipcInstallHost(app))
        }
        if (available.value == null) return
        val now = status.value
        if (now is Status.Downloading || now == Status.Installing) return
        if (Build.VERSION.SDK_INT >= 26 && !app.packageManager.canRequestPackageInstalls()) {
            status.value = Status.NeedsPermission
            broadcastUpdateState(app)
            return
        }
        val url = updateSource(app) ?: return
        synchronized(installLock) {
            if (installJob?.isActive == true) return
            checkJob?.cancel()
            val gen = ++fetchGeneration
            status.value = Status.Downloading(0)
            broadcastUpdateState(app)
            installJob = scope.launch {
                val observer = launch {
                    status.collect { broadcastUpdateState(app) }
                }
                try {
                    when (val refreshed = resolveForInstall({ get(url) }, BuildConfig.VERSION_NAME) {
                        persistReleaseIfLatest(app, gen, it)
                    }) {
                        is InstallRefresh.Ready -> download(app, refreshed.release)
                        InstallRefresh.UpToDate -> status.value = Status.UpToDate
                        InstallRefresh.Failed -> status.value = Status.Failed(R.string.update_check_failed)
                    }
                } finally {
                    broadcastUpdateState(app)
                    observer.cancel()
                }
            }
        }
    }

    /** Called over IPC when `:settings` [SettingsActivity] resumes (#768, #923). */
    fun onSettingsResumed(context: Context) {
        val app = context.applicationContext
        synchronized(installLock) {
            settingsForeground = true
        }
        if (status.value == Status.NeedsPermission) {
            if (Build.VERSION.SDK_INT >= 26 && app.packageManager.canRequestPackageInstalls()) {
                startInstallFromIpc(app)
            } else {
                status.value = Status.Idle
                broadcastUpdateState(app)
            }
            return
        }
        if (status.value == Status.Installing) {
            reconcileInstalling(ipcInstallHost(app))
            broadcastUpdateState(app)
        }
    }

    /** Called over IPC when `:settings` [SettingsActivity] pauses (#768, #923). */
    fun onSettingsPaused() {
        synchronized(installLock) {
            settingsForeground = false
            val cur = activeAttempt
            if (cur != null && cur.confirmationLaunched && !cur.sawPauseAfterLaunch) {
                activeAttempt = cur.copy(sawPauseAfterLaunch = true)
                watchdogJob?.cancel()
                watchdogJob = null
            }
        }
    }

    private fun broadcastUpdateState(context: Context, confirmIntent: Intent? = null) {
        val intent = Intent(ACTION_UPDATE_STATE).setPackage(context.packageName)
        if (confirmIntent != null) intent.putExtra(EXTRA_CONFIRM_INTENT, confirmIntent)
        runCatching { context.sendBroadcast(intent) }
    }

    /** From in-process tests / activity onResume: continues after permission, launches queued confirmation, or reconciles a finished session. */
    fun resumed(activity: Activity) {
        synchronized(installLock) {
            foregroundActivity = WeakReference(activity)
        }
        if (status.value == Status.NeedsPermission) {
            if (Build.VERSION.SDK_INT >= 26 && activity.packageManager.canRequestPackageInstalls()) {
                startInstallFromIpc(activity.applicationContext)
            } else {
                status.value = Status.Idle
            }
            return
        }
        if (status.value == Status.Installing) {
            reconcileInstalling(activityHost(activity))
        }
    }

    /** From the settings' onPause: drops foreground activity reference and marks confirmation as shown if launched. */
    fun paused(activity: Activity) {
        synchronized(installLock) {
            if (foregroundActivity?.get() === activity) foregroundActivity = null
            val cur = activeAttempt
            if (cur != null && cur.confirmationLaunched && !cur.sawPauseAfterLaunch) {
                activeAttempt = cur.copy(sawPauseAfterLaunch = true)
                watchdogJob?.cancel()
                watchdogJob = null
            }
        }
    }

    private fun sessionState(context: Context, sessionId: Int): SessionState? =
        context.packageManager.packageInstaller.getSessionInfo(sessionId)?.let { SessionState(it.progress) }

    private fun abandonSession(context: Context, sessionId: Int) {
        runCatching { context.packageManager.packageInstaller.abandonSession(sessionId) }
    }

    private fun activityHost(activity: Activity) = object : InstallHost {
        override fun sessionState(sessionId: Int) = sessionState(activity, sessionId)
        override fun abandonSession(sessionId: Int) = abandonSession(activity, sessionId)
        override fun launchConfirmation(intent: Intent) {
            NotificationManagerCompat.from(activity).cancel(JOB)
            activity.startActivity(intent)
        }
    }

    private fun failedStatus(detail: String): Status.Failed {
        val trimmed = detail.trim()
        return if (trimmed.isEmpty()) Status.Failed(R.string.update_install_failed_generic)
        else Status.Failed(R.string.update_install_failed, trimmed)
    }

    private fun clearAttemptIfSame(
        sessionId: Int,
        nextStatus: Status,
        cancelWatchdog: Boolean = true,
        predicate: (InstallAttempt) -> Boolean = { true },
    ): Boolean =
        synchronized(installLock) {
            val cur = activeAttempt
            if (cur == null || cur.sessionId != sessionId || status.value != Status.Installing || !predicate(cur)) {
                return false
            }
            activeAttempt = null
            val job = watchdogJob
            watchdogJob = null
            if (cancelWatchdog) job?.cancel()
            status.value = nextStatus
            true
        }

    private fun cancelAttemptIfSame(sessionId: Int) {
        synchronized(installLock) {
            val cur = activeAttempt
            if (cur == null || cur.sessionId != sessionId) return
            activeAttempt = null
            watchdogJob?.cancel()
            watchdogJob = null
        }
    }

    internal fun beginCommit(
        sessionId: Int,
        sessionState: (Int) -> SessionState?,
    ) {
        synchronized(installLock) {
            watchdogJob?.cancel()
            lastSessionId = sessionId
            activeAttempt = InstallAttempt(sessionId = sessionId)
            status.value = Status.Installing
            watchdogJob = scope.launch { watchCommit(sessionId, sessionState) }
        }
    }

    private suspend fun watchCommit(
        sessionId: Int,
        sessionState: (Int) -> SessionState?,
    ) {
        val isWaitingForPrompt: (InstallAttempt) -> Boolean = {
            !it.confirmationLaunched && it.pendingConfirmation == null
        }
        delay(commitTimeoutMs)
        val waiting = synchronized(installLock) {
            val cur = activeAttempt
            cur != null && cur.sessionId == sessionId && status.value == Status.Installing && isWaitingForPrompt(cur)
        }
        if (!waiting) return
        val state = runCatching { sessionState(sessionId) }.getOrNull()
        val next = if (state == null) Status.Idle else Status.Failed(R.string.update_install_failed_generic)
        // Reset UI so the user can retry without abandoning a session that may still be verifying or installing.
        clearAttemptIfSame(sessionId, next, cancelWatchdog = false, predicate = isWaitingForPrompt)
    }

    private suspend fun watchUnpausedLaunch(
        sessionId: Int,
        sessionState: (Int) -> SessionState?,
    ) {
        val isUnpausedLaunch: (InstallAttempt) -> Boolean = {
            it.confirmationLaunched && !it.sawPauseAfterLaunch
        }
        val initial = runCatching { sessionState(sessionId) }.getOrNull()
        var lastProgress = initial?.progress ?: 0f
        var stalledMs = 0L
        var totalMs = 0L
        val pollMs = minOf(reconcilePollMs, launchTimeoutMs).coerceAtLeast(1L)
        while (totalMs < installTimeoutMs) {
            delay(pollMs)
            totalMs += pollMs
            val stillUnpaused = synchronized(installLock) {
                val cur = activeAttempt
                cur != null && cur.sessionId == sessionId && status.value == Status.Installing && isUnpausedLaunch(cur)
            }
            if (!stillUnpaused) return
            val state = runCatching { sessionState(sessionId) }.getOrNull()
            if (state == null) {
                clearAttemptIfSame(sessionId, Status.Idle, cancelWatchdog = false, predicate = isUnpausedLaunch)
                return
            }
            if (state.progress > lastProgress) {
                lastProgress = state.progress
                stalledMs = 0L
            } else {
                stalledMs += pollMs
            }
            if (stalledMs >= launchTimeoutMs) {
                clearAttemptIfSame(
                    sessionId,
                    Status.Failed(R.string.update_install_failed_generic),
                    cancelWatchdog = false,
                    predicate = isUnpausedLaunch,
                )
                return
            }
        }
        clearAttemptIfSame(
            sessionId,
            Status.Failed(R.string.update_install_failed_generic),
            cancelWatchdog = false,
            predicate = isUnpausedLaunch,
        )
    }

    private suspend fun watchResumedSession(
        sessionId: Int,
        initial: SessionState,
        sessionState: (Int) -> SessionState?,
    ) {
        val isLaunched: (InstallAttempt) -> Boolean = { it.confirmationLaunched }
        var lastProgress = initial.progress
        var stalledMs = 0L
        var totalMs = 0L
        while (totalMs < installTimeoutMs) {
            delay(reconcilePollMs)
            totalMs += reconcilePollMs
            val stillSame = synchronized(installLock) {
                val cur = activeAttempt
                cur != null && cur.sessionId == sessionId && status.value == Status.Installing && isLaunched(cur)
            }
            if (!stillSame) return
            val state = runCatching { sessionState(sessionId) }.getOrNull()
            if (state == null) {
                clearAttemptIfSame(sessionId, Status.Idle, cancelWatchdog = false, predicate = isLaunched)
                return
            }
            if (state.progress > lastProgress) {
                lastProgress = state.progress
                stalledMs = 0L
            } else {
                stalledMs += reconcilePollMs
            }
            if (stalledMs >= resumeStallTimeoutMs) {
                // Only reset the UI so retries work; never abandon a user-approved install that may still be scanning/dexopting.
                clearAttemptIfSame(sessionId, Status.Idle, cancelWatchdog = false, predicate = isLaunched)
                return
            }
        }
        clearAttemptIfSame(sessionId, Status.Idle, cancelWatchdog = false, predicate = isLaunched)
    }

    internal fun onInstallerBroadcast(
        context: Context,
        sessionId: Int,
        resultStatus: Int,
        confirmIntent: Intent?,
        message: String,
    ) {
        val app = context.applicationContext
        val (activity, isSettingsFg) = synchronized(installLock) {
            foregroundActivity?.get()?.takeIf { !it.isFinishing && !it.isDestroyed } to settingsForeground
        }
        // Only pass a foreground host when SettingsActivity is genuinely resumed; when backgrounded
        // or closed, pass null so onInstallerResult queues pendingConfirmation and posts the
        // notification fallback (#768).
        val host: InstallHost? = activity?.let { activityHost(it) }
            ?: if (isSettingsFg) ipcInstallHost(app) else null
        onInstallerResult(
            sessionId = sessionId,
            resultStatus = resultStatus,
            confirmIntent = confirmIntent,
            message = message,
            foregroundHost = host,
            sessionState = { sessionState(app, it) },
            abandon = { abandonSession(app, it) },
            onPromptQueued = { notifyReadyToInstall(app) },
        )
        broadcastUpdateState(app)
    }

    private fun launchAndWatchConfirmation(
        sessionId: Int,
        confirmIntent: Intent,
        host: InstallHost,
        sessionState: (Int) -> SessionState?,
        abandon: (Int) -> Unit,
    ) {
        try {
            host.launchConfirmation(confirmIntent)
        } catch (e: RuntimeException) {
            Log.w(TAG, "Update confirmation launch failed (${e.javaClass.simpleName})")
            if (clearAttemptIfSame(sessionId, failedStatus(e.message.orEmpty())) &&
                sessionId != PackageInstaller.SessionInfo.INVALID_ID) {
                abandon(sessionId)
            }
            return
        }
        if (sessionId != PackageInstaller.SessionInfo.INVALID_ID) {
            synchronized(installLock) {
                val cur = activeAttempt
                if (cur != null && cur.sessionId == sessionId && cur.confirmationLaunched &&
                    !cur.sawPauseAfterLaunch && status.value == Status.Installing) {
                    watchdogJob = scope.launch { watchUnpausedLaunch(sessionId, sessionState) }
                }
            }
        }
    }

    internal fun onInstallerResult(
        sessionId: Int,
        resultStatus: Int,
        confirmIntent: Intent?,
        message: String,
        foregroundHost: InstallHost?,
        sessionState: (Int) -> SessionState?,
        abandon: (Int) -> Unit,
        onPromptQueued: () -> Unit = {},
    ) {
        val cur = synchronized(installLock) {
            val attempt = activeAttempt
            if (attempt != null && sessionId != PackageInstaller.SessionInfo.INVALID_ID && attempt.sessionId != sessionId) {
                return
            }
            if (attempt == null) {
                val lateForLast = resultStatus == PackageInstaller.STATUS_PENDING_USER_ACTION &&
                    sessionId != PackageInstaller.SessionInfo.INVALID_ID &&
                    sessionId == lastSessionId &&
                    installJob?.isActive != true &&
                    status.value !is Status.Downloading &&
                    status.value != Status.NeedsPermission
                if (!lateForLast && status.value != Status.Installing) return
                if (lateForLast) status.value = Status.Installing
            }
            attempt
        }
        val id = cur?.sessionId ?: sessionId
        when (resultStatus) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                if (confirmIntent == null) {
                    synchronized(installLock) {
                        activeAttempt = null
                        if (lastSessionId == id) lastSessionId = PackageInstaller.SessionInfo.INVALID_ID
                        watchdogJob?.cancel()
                        watchdogJob = null
                        status.value = failedStatus(message)
                    }
                    if (id != PackageInstaller.SessionInfo.INVALID_ID) abandon(id)
                    return
                }
                if (foregroundHost != null) {
                    synchronized(installLock) {
                        watchdogJob?.cancel()
                        watchdogJob = null
                        activeAttempt = (cur ?: InstallAttempt(id)).copy(
                            pendingConfirmation = null,
                            confirmationLaunched = true,
                            sawPauseAfterLaunch = false,
                        )
                    }
                    launchAndWatchConfirmation(id, confirmIntent, foregroundHost, sessionState, abandon)
                } else {
                    synchronized(installLock) {
                        watchdogJob?.cancel()
                        watchdogJob = null
                        activeAttempt = (cur ?: InstallAttempt(id)).copy(
                            pendingConfirmation = confirmIntent,
                            confirmationLaunched = false,
                            sawPauseAfterLaunch = false,
                        )
                    }
                    onPromptQueued()
                }
            }
            PackageInstaller.STATUS_SUCCESS, PackageInstaller.STATUS_FAILURE_ABORTED -> {
                synchronized(installLock) {
                    activeAttempt = null
                    if (lastSessionId == id) lastSessionId = PackageInstaller.SessionInfo.INVALID_ID
                    watchdogJob?.cancel()
                    watchdogJob = null
                    status.value = Status.Idle
                }
            }
            else -> {
                synchronized(installLock) {
                    activeAttempt = null
                    if (lastSessionId == id) lastSessionId = PackageInstaller.SessionInfo.INVALID_ID
                    watchdogJob?.cancel()
                    watchdogJob = null
                    status.value = failedStatus(message)
                }
            }
        }
    }

    internal fun reconcileInstalling(host: InstallHost) {
        val attempt = synchronized(installLock) {
            if (status.value != Status.Installing) return
            val a = activeAttempt
            if (a == null) {
                if (installJob?.isActive == true) return
                watchdogJob?.cancel()
                watchdogJob = null
                status.value = Status.Idle
                return
            }
            a
        }
        val state = if (attempt.sessionId != PackageInstaller.SessionInfo.INVALID_ID) {
            runCatching { host.sessionState(attempt.sessionId) }.getOrNull()
        } else null

        if (attempt.pendingConfirmation != null) {
            if (attempt.sessionId != PackageInstaller.SessionInfo.INVALID_ID && state == null) {
                clearAttemptIfSame(attempt.sessionId, Status.Idle)
                return
            }
            val toLaunch = synchronized(installLock) {
                val cur = activeAttempt
                if (cur == null || cur.sessionId != attempt.sessionId || cur.pendingConfirmation == null) return
                watchdogJob?.cancel()
                watchdogJob = null
                activeAttempt = cur.copy(
                    pendingConfirmation = null,
                    confirmationLaunched = true,
                    sawPauseAfterLaunch = false,
                )
                cur.pendingConfirmation
            }
            launchAndWatchConfirmation(attempt.sessionId, toLaunch, host, host::sessionState, host::abandonSession)
            return
        }

        if (attempt.confirmationLaunched) {
            if (attempt.sessionId == PackageInstaller.SessionInfo.INVALID_ID || state == null) {
                clearAttemptIfSame(attempt.sessionId, Status.Idle)
                return
            }
            synchronized(installLock) {
                val cur = activeAttempt
                if (cur != null && cur.sessionId == attempt.sessionId && status.value == Status.Installing) {
                    watchdogJob?.cancel()
                    watchdogJob = scope.launch {
                        watchResumedSession(attempt.sessionId, state, host::sessionState)
                    }
                }
            }
            return
        }

        if (attempt.sessionId != PackageInstaller.SessionInfo.INVALID_ID && state == null) {
            clearAttemptIfSame(attempt.sessionId, Status.Idle)
        }
    }

    internal fun resetForTest() {
        synchronized(installLock) {
            foregroundActivity = null
            activeAttempt = null
            lastSessionId = PackageInstaller.SessionInfo.INVALID_ID
            watchdogJob?.cancel()
            watchdogJob = null
            checkJob?.cancel()
            checkJob = null
            installJob?.cancel()
            installJob = null
            fetchGeneration = 0L
            appliedGeneration = 0L
            status.value = Status.Idle
            available.value = null
            commitTimeoutMs = 20_000L
            launchTimeoutMs = 15_000L
            reconcilePollMs = 1_000L
            resumeStallTimeoutMs = 15_000L
            installTimeoutMs = 60_000L
        }
    }

    private fun download(context: Context, release: Release) {
        val apk = File(context.cacheDir, "update/SebType.apk")
        try {
            apk.parentFile!!.mkdirs()
            val c = open(release.apk) // GitHub redirects to its file host, over HTTPS too
            try {
                if (c.responseCode != 200) throw IOException("HTTP ${c.responseCode}")
                val size = c.contentLengthLong
                c.inputStream.use { input ->
                    apk.outputStream().use { out ->
                        val buffer = ByteArray(64 * 1024)
                        var done = 0L
                        while (true) {
                            val n = input.read(buffer)
                            if (n < 0) break
                            out.write(buffer, 0, n)
                            done += n
                            if (size > 0) status.value = Status.Downloading((done * 100 / size).toInt())
                        }
                    }
                }
            } finally {
                c.disconnect()
            }
            // An APK of this app; Android checks that SebType's key signed it.
            if (context.packageManager.getPackageArchiveInfo(apk.path, 0)?.packageName != context.packageName) {
                status.value = Status.Failed(R.string.update_not_sebtype)
                return
            }
            status.value = Status.Installing
            hand(context, apk)
        } catch (e: IOException) { // the download, or writing it into the installer's session (storage full)
            Log.w(TAG, "Update download or handoff failed (${e.javaClass.simpleName})")
            status.value = Status.Failed(R.string.update_download_failed)
        } catch (e: RuntimeException) { // the installer refused the session
            Log.w(TAG, "Update handoff failed (${e.javaClass.simpleName})")
            status.value = failedStatus(e.message.orEmpty())
        } finally {
            apk.delete()
        }
    }

    private fun hand(context: Context, apk: File) {
        val installer = context.packageManager.packageInstaller
        val previousId = synchronized(installLock) {
            val old = activeAttempt?.sessionId ?: lastSessionId
            activeAttempt = null
            lastSessionId = PackageInstaller.SessionInfo.INVALID_ID
            watchdogJob?.cancel()
            watchdogJob = null
            old
        }
        if (previousId != PackageInstaller.SessionInfo.INVALID_ID) {
            abandonSession(context, previousId)
        }
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
            .apply { setAppPackageName(context.packageName) }
        val id = installer.createSession(params)
        try {
            // Mutable: the installer adds its status and, for the user's confirmation, its own screen
            val flags = PendingIntent.FLAG_UPDATE_CURRENT or if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
            val answers = PendingIntent.getBroadcast(context, id, Intent(context, UpdateInstalled::class.java), flags)
            val session = installer.openSession(id)
            handOff(object : InstallSession {
                override fun write(apk: File) = session.openWrite("SebType.apk", 0, apk.length()).use { out ->
                    apk.inputStream().use { it.copyTo(out) }
                    session.fsync(out)
                }
                override fun commit() {
                    beginCommit(id) { sessionState(context, it) }
                    session.commit(answers.intentSender)
                }
                override fun abandon() = session.abandon()
                override fun close() = session.close()
            }, apk)
        } catch (e: Exception) {
            cancelAttemptIfSame(id)
            abandonSession(context, id)
            throw e
        }
    }

    /** What [handOff] does with a PackageInstaller session; a fake in the unit tests */
    internal interface InstallSession : java.io.Closeable {
        fun write(apk: File)
        fun commit()
        fun abandon()
    }

    /** Writes [apk] into [session] and commits it; a failure before the commit abandons the session, not leaving it behind. */
    internal fun handOff(session: InstallSession, apk: File) {
        try {
            try {
                session.write(apk)
            } catch (e: Exception) {
                session.abandon()
                throw e
            }
            session.commit()
        } finally {
            session.close()
        }
    }
}

/** The daily check, scheduled by [Updates.start] */
class UpdateJob : JobService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var running: Job? = null

    override fun onStartJob(params: JobParameters): Boolean {
        running = scope.launch { jobFinished(params, !Updates.check(this@UpdateJob, notify = true)) }
        return true
    }

    /** The switch turned off (which cancels the job) or the network lost: the check stops and notifies of nothing. */
    override fun onStopJob(params: JobParameters): Boolean {
        running?.cancel()
        return true
    }
}

/** Android's installer answering [Updates]' install */
class UpdateInstalled : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val sessionId = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, PackageInstaller.SessionInfo.INVALID_ID)
        val resultStatus = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
        val confirmIntent = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_INTENT, Intent::class.java)
        val message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE).orEmpty()
        Updates.onInstallerBroadcast(context, sessionId, resultStatus, confirmIntent, message)
    }
}
