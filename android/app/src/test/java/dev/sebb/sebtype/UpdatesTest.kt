package dev.sebb.sebtype

import android.content.Intent
import android.content.pm.PackageInstaller
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Test
import java.io.File
import java.io.IOException
import java.util.concurrent.CountDownLatch

class UpdatesTest {
    @After
    fun tearDown() {
        Updates.resetForTest()
    }
    /** GitHub's latest release as its API answers, cut to what the check reads */
    private fun latest(tag: String, vararg assets: String, body: Any? = null): String {
        val o = JSONObject()
            .put("tag_name", tag)
            .put("html_url", "https://github.com/S-Sebb/SebType/releases/tag/$tag")
            .put("assets", JSONArray(assets.map {
                JSONObject().put("name", it).put("browser_download_url", "https://github.com/S-Sebb/SebType/releases/download/$tag/$it")
            }))
        if (body != null) o.put("body", body)
        return o.toString()
    }

    @Test
    fun newerReleaseOffersItsArm64Apk() {
        val json = latest("v0.2.0", "SebType-setup-0.2.0.exe", "SebType-0.2.0-arm64-v8a.apk", "sebtype-0.2.0-1.fc44.x86_64.rpm")
        assertEquals(
            Updates.Release("0.2.0", "https://github.com/S-Sebb/SebType/releases/download/v0.2.0/SebType-0.2.0-arm64-v8a.apk"),
            Updates.release(json, "0.1.0"),
        )
        assertNull("the same version", Updates.release(json, "0.2.0"))
        assertNull("an older one", Updates.release(json, "0.10.0"))
        assertNull("a release without the APK", Updates.release(latest("v0.2.0", "SebType-setup-0.2.0.exe"), "0.1.0"))
    }

    /** The releases before 0.1.0 were v0.1.30-sebtype.N: never newer than 0.1.0, though 0.1.30 > 0.1.0 */
    @Test
    fun oldSebtypeTagsAreNeverNewer() {
        assertNull(Updates.release(latest("v0.1.30-sebtype.412", "SebType-0.1.30-sebtype.412-arm64-v8a.apk"), "0.1.0"))
        for (tag in listOf("0.1.30-sebtype.412", "1.0.0-rc.1", "1.0.0+5", "01.2.3", "1.2", "v1.2.3.4", "latest")) {
            assertFalse(tag, Updates.newer(tag, "0.1.0"))
        }
    }

    @Test
    fun versionsCompareAsNumbers() {
        assertTrue(Updates.newer("0.1.10", "0.1.9"))
        assertTrue(Updates.newer("1.0.0", "0.99.99"))
        assertFalse(Updates.newer("0.1.9", "0.1.10"))
        // A build from before 0.1.0 reads as 0.1.30; a debug build named "dev" is offered nothing
        assertTrue(Updates.newer("0.2.0", "0.1.30-sebtype.412"))
        assertFalse(Updates.newer("0.1.0", "0.1.30-sebtype.412"))
        assertFalse(Updates.newer("9.9.9", "dev"))
    }

    /**
     * Turning the daily check's switch off stops its job mid-request: even when the request ignores the
     * interrupt and finishes, the check posts nothing.
     */
    @Test
    fun cancelledCheckPostsNothing() = runBlocking {
        val asking = CountDownLatch(1)
        val answer = CountDownLatch(1)
        val posted = mutableListOf<Updates.Release>()
        val check = launch(Dispatchers.IO) {
            Updates.fetchRelease({
                asking.countDown()
                while (true) try { answer.await(); break } catch (e: InterruptedException) {} // ignores the interrupt
                latest("v0.2.0", "SebType-0.2.0-arm64-v8a.apk")
            }, "0.1.0")?.let { posted += it }
        }
        asking.await()
        check.cancel()
        answer.countDown()
        check.join()
        assertTrue(posted.isEmpty())
        // Not cancelled, the same answer is a release to post
        assertEquals("0.2.0", Updates.fetchRelease({ latest("v0.2.0", "SebType-0.2.0-arm64-v8a.apk") }, "0.1.0")?.version)
    }

    private class FakeSession(val failWrite: Boolean) : Updates.InstallSession {
        val calls = mutableListOf<String>()
        override fun write(apk: File) {
            calls += "write"
            if (failWrite) throw IOException("No space left on device")
        }
        override fun commit() { calls += "commit" }
        override fun abandon() { calls += "abandon" }
        override fun close() { calls += "close" }
    }

    /** Storage full while the APK goes into the installer's session: the session is abandoned, not left behind. */
    @Test
    fun failedHandoffAbandonsTheSession() {
        val full = FakeSession(failWrite = true)
        assertTrue(runCatching { Updates.handOff(full, File("SebType.apk")) }.exceptionOrNull() is IOException)
        assertEquals(listOf("write", "abandon", "close"), full.calls)
        val ok = FakeSession(failWrite = false)
        Updates.handOff(ok, File("SebType.apk"))
        assertEquals(listOf("write", "commit", "close"), ok.calls)
    }

    @Test
    fun releaseParsesBodyAndIgnoresBlankOrMissingBody() {
        val withBody = latest("v0.2.0", "SebType-0.2.0-arm64-v8a.apk", body = "\n  ### New\n- **Updates.** Checks daily.\n  ")
        assertEquals("### New\n- **Updates.** Checks daily.", Updates.release(withBody, "0.1.0")?.notes)

        val missing = latest("v0.2.0", "SebType-0.2.0-arm64-v8a.apk")
        assertNull(Updates.release(missing, "0.1.0")?.notes)

        val empty = latest("v0.2.0", "SebType-0.2.0-arm64-v8a.apk", body = "   \n\t  ")
        assertNull(Updates.release(empty, "0.1.0")?.notes)

        val jsonNull = latest("v0.2.0", "SebType-0.2.0-arm64-v8a.apk", body = JSONObject.NULL)
        assertNull(Updates.release(jsonNull, "0.1.0")?.notes)
    }

    @Test
    fun parseNotesHandlesHeadingsBulletsBoldAndEdgeCases() {
        val md = """
            ### New
            - **Automatic updates.** Checks GitHub once a day.
            - Plain bullet without bold.

            ### Improved
            - Faster **startup** and **prediction** on launch.

            ### Fixed
            - Keeps **unclosed bold as plain text.
            - Ignores **** empty markers.
            <b>Raw HTML</b> stays plain text.
        """.trimIndent()

        assertEquals(
            listOf(
                Updates.NoteLine.Heading("New"),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Automatic updates.", bold = true),
                    Updates.NoteSpan(" Checks GitHub once a day.", bold = false),
                )),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Plain bullet without bold.", bold = false),
                )),
                Updates.NoteLine.Heading("Improved"),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Faster ", bold = false),
                    Updates.NoteSpan("startup", bold = true),
                    Updates.NoteSpan(" and ", bold = false),
                    Updates.NoteSpan("prediction", bold = true),
                    Updates.NoteSpan(" on launch.", bold = false),
                )),
                Updates.NoteLine.Heading("Fixed"),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Keeps **unclosed bold as plain text.", bold = false),
                )),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Ignores **** empty markers.", bold = false),
                )),
                Updates.NoteLine.Text(listOf(
                    Updates.NoteSpan("<b>Raw HTML</b> stays plain text.", bold = false),
                )),
            ),
            Updates.parseNotes(md),
        )

        assertEquals(emptyList<Updates.NoteLine>(), Updates.parseNotes(null))
        assertEquals(emptyList<Updates.NoteLine>(), Updates.parseNotes("   \n  "))
    }

    @Test
    fun parseNotesHandlesInlineCodeWithBoldAndEdgeCases() {
        val md = """
            ### Fixed
            - Use `Updates.install()` to refresh `/releases/latest`.
            - **Fix `PackageInstaller` hang** on Android 15.
            - Literal `a ** b` stays code, and **bold with `**` inside** works.
            - Keeps `unclosed code as plain text.
            - Ignores `` empty ticks as plain text.
            - `<script>alert(1)</script>` stays plain text in code.
        """.trimIndent()

        assertEquals(
            listOf(
                Updates.NoteLine.Heading("Fixed"),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Use "),
                    Updates.NoteSpan("Updates.install()", code = true),
                    Updates.NoteSpan(" to refresh "),
                    Updates.NoteSpan("/releases/latest", code = true),
                    Updates.NoteSpan("."),
                )),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Fix ", bold = true),
                    Updates.NoteSpan("PackageInstaller", bold = true, code = true),
                    Updates.NoteSpan(" hang", bold = true),
                    Updates.NoteSpan(" on Android 15."),
                )),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Literal "),
                    Updates.NoteSpan("a ** b", code = true),
                    Updates.NoteSpan(" stays code, and "),
                    Updates.NoteSpan("bold with ", bold = true),
                    Updates.NoteSpan("**", bold = true, code = true),
                    Updates.NoteSpan(" inside", bold = true),
                    Updates.NoteSpan(" works."),
                )),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Keeps `unclosed code as plain text."),
                )),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("Ignores `` empty ticks as plain text."),
                )),
                Updates.NoteLine.Bullet(listOf(
                    Updates.NoteSpan("<script>alert(1)</script>", code = true),
                    Updates.NoteSpan(" stays plain text in code."),
                )),
            ),
            Updates.parseNotes(md),
        )
    }

    @Test
    fun resolveForInstallRefreshesStaleCachedReleaseBeforeDownload() = runBlocking {
        var persisted: Updates.Release? = Updates.Release("0.4.0", "https://example.invalid/0.4.0.apk", "old notes")
        val freshJson = latest("v0.4.1", "SebType-0.4.1-arm64-v8a.apk", body = "### Fixed\n- New notes.")
        val result = Updates.resolveForInstall({ freshJson }, "0.3.1") { persisted = it }
        val expected = Updates.Release(
            "0.4.1",
            "https://github.com/S-Sebb/SebType/releases/download/v0.4.1/SebType-0.4.1-arm64-v8a.apk",
            "### Fixed\n- New notes.",
        )
        assertEquals(Updates.InstallRefresh.Ready(expected), result)
        assertEquals(expected, persisted)
    }

    @Test
    fun resolveForInstallClearsStaleReleaseWhenUpToDateAndKeepsCacheOnError() = runBlocking {
        var persisted: Updates.Release? = Updates.Release("0.4.0", "https://example.invalid/0.4.0.apk")
        val upToDateJson = latest("v0.3.1", "SebType-0.3.1-arm64-v8a.apk")
        assertEquals(
            Updates.InstallRefresh.UpToDate,
            Updates.resolveForInstall({ upToDateJson }, "0.3.1") { persisted = it },
        )
        assertNull(persisted)

        var resolvedCalled = false
        assertEquals(
            Updates.InstallRefresh.Failed,
            Updates.resolveForInstall({ throw IOException("offline") }, "0.3.1") { resolvedCalled = true },
        )
        assertFalse(resolvedCalled)
    }

    private class FakeHost(
        var state: Updates.SessionState? = Updates.SessionState(progress = 0f),
        var throwOnLaunch: RuntimeException? = null,
    ) : Updates.InstallHost {
        val launched = mutableListOf<Intent>()
        val abandoned = mutableListOf<Int>()
        override fun sessionState(sessionId: Int): Updates.SessionState? = state
        override fun abandonSession(sessionId: Int) { abandoned += sessionId }
        override fun launchConfirmation(intent: Intent) {
            throwOnLaunch?.let { throw it }
            launched += intent
        }
    }

    private suspend fun waitUntil(timeoutMs: Long = 2_000L, condition: () -> Boolean) {
        val deadline = System.nanoTime() + timeoutMs * 1_000_000L
        while (!condition()) {
            if (System.nanoTime() >= deadline) break
            delay(10L)
        }
    }

    @Test
    fun pendingUserActionLaunchesOnForegroundHostOrQueuesUntilResume() {
        val host = FakeHost()
        val confirm = Intent()

        // Foreground host present -> launches immediately without posting a queued-prompt notification
        var queuedNotifications = 0
        Updates.beginCommit(42, host::sessionState)
        Updates.onInstallerResult(
            sessionId = 42,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = confirm,
            message = "",
            foregroundHost = host,
            sessionState = host::sessionState,
            abandon = host::abandonSession,
            onPromptQueued = { queuedNotifications++ },
        )
        assertEquals(1, host.launched.size)
        assertSame(confirm, host.launched.single())
        assertEquals(0, queuedNotifications)
        assertEquals(Updates.Status.Installing, Updates.status.value)

        // Paused (no foreground host) -> queues confirmation, notifies user, and launches on resume when session is still alive
        Updates.resetForTest()
        val pausedHost = FakeHost()
        val queuedConfirm = Intent()
        Updates.beginCommit(77, pausedHost::sessionState)
        Updates.onInstallerResult(
            sessionId = 77,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = queuedConfirm,
            message = "",
            foregroundHost = null,
            sessionState = pausedHost::sessionState,
            abandon = pausedHost::abandonSession,
            onPromptQueued = { queuedNotifications++ },
        )
        assertTrue(pausedHost.launched.isEmpty())
        assertEquals(1, queuedNotifications)
        assertEquals(Updates.Status.Installing, Updates.status.value)

        Updates.reconcileInstalling(pausedHost)
        assertEquals(1, pausedHost.launched.size)
        assertSame(queuedConfirm, pausedHost.launched.single())
        assertEquals(Updates.Status.Installing, Updates.status.value)
    }

    @Test
    fun pendingUserActionFailureOrMissingIntentAbandonsAndReportsError() {
        val failingHost = FakeHost(throwOnLaunch = SecurityException("blocked"))
        Updates.beginCommit(11, failingHost::sessionState)
        Updates.onInstallerResult(
            sessionId = 11,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = Intent(),
            message = "",
            foregroundHost = failingHost,
            sessionState = failingHost::sessionState,
            abandon = failingHost::abandonSession,
        )
        assertEquals(listOf(11), failingHost.abandoned)
        assertEquals(Updates.Status.Failed(R.string.update_install_failed, "blocked"), Updates.status.value)

        Updates.resetForTest()
        val missingIntentHost = FakeHost()
        Updates.beginCommit(12, missingIntentHost::sessionState)
        Updates.onInstallerResult(
            sessionId = 12,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = null,
            message = "",
            foregroundHost = missingIntentHost,
            sessionState = missingIntentHost::sessionState,
            abandon = missingIntentHost::abandonSession,
        )
        assertEquals(listOf(12), missingIntentHost.abandoned)
        assertEquals(Updates.Status.Failed(R.string.update_install_failed_generic), Updates.status.value)
    }

    @Test
    fun staleSessionRecoversOnResumeAndIgnoresOldSessionCallbacks() {
        val host = FakeHost()
        Updates.beginCommit(50, host::sessionState)
        Updates.onInstallerResult(
            sessionId = 50,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = Intent(),
            message = "",
            foregroundHost = host,
            sessionState = host::sessionState,
            abandon = host::abandonSession,
        )
        // A late callback from an older abandoned session must not clobber session 50
        Updates.onInstallerResult(
            sessionId = 49,
            resultStatus = PackageInstaller.STATUS_FAILURE_ABORTED,
            confirmIntent = null,
            message = "",
            foregroundHost = host,
            sessionState = host::sessionState,
            abandon = host::abandonSession,
        )
        assertEquals(Updates.Status.Installing, Updates.status.value)

        // Session vanished after prompt dismissed without STATUS_FAILURE_ABORTED -> resume resets immediately
        host.state = null
        Updates.reconcileInstalling(host)
        assertEquals(Updates.Status.Idle, Updates.status.value)

        // Queued confirmation whose session already expired before resume -> resets without launching
        Updates.resetForTest()
        val expiredHost = FakeHost(state = null)
        Updates.beginCommit(51, expiredHost::sessionState)
        Updates.onInstallerResult(
            sessionId = 51,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = Intent(),
            message = "",
            foregroundHost = null,
            sessionState = expiredHost::sessionState,
            abandon = expiredHost::abandonSession,
        )
        Updates.reconcileInstalling(expiredHost)
        assertTrue(expiredHost.launched.isEmpty())
        assertEquals(Updates.Status.Idle, Updates.status.value)
    }

    @Test
    fun stalledWatchdogsResetUiWithoutAbandoningApprovedSession() = runBlocking {
        Updates.commitTimeoutMs = 30L
        Updates.launchTimeoutMs = 30L
        Updates.reconcilePollMs = 20L
        Updates.resumeStallTimeoutMs = 60L
        Updates.installTimeoutMs = 200L

        // 1. Commit never receives STATUS_PENDING_USER_ACTION -> resets UI to Failed without abandoning
        val commitHost = FakeHost(state = Updates.SessionState(progress = 0f))
        Updates.beginCommit(91, commitHost::sessionState)
        waitUntil { Updates.status.value is Updates.Status.Failed }
        assertEquals(Updates.Status.Failed(R.string.update_install_failed_generic), Updates.status.value)
        assertTrue("timeout must not abandon session", commitHost.abandoned.isEmpty())

        // 2. Prompt launched and resumed with stalled progress -> resets UI to Idle without abandoning
        Updates.resetForTest()
        Updates.reconcilePollMs = 20L
        Updates.resumeStallTimeoutMs = 60L
        Updates.installTimeoutMs = 200L
        val orphanHost = FakeHost(state = Updates.SessionState(progress = 0f))
        Updates.beginCommit(92, orphanHost::sessionState)
        Updates.onInstallerResult(
            sessionId = 92,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = Intent(),
            message = "",
            foregroundHost = orphanHost,
            sessionState = orphanHost::sessionState,
            abandon = orphanHost::abandonSession,
        )
        Updates.reconcileInstalling(orphanHost)
        waitUntil { Updates.status.value == Updates.Status.Idle }
        assertEquals(Updates.Status.Idle, Updates.status.value)
        assertTrue("timeout must not abandon session", orphanHost.abandoned.isEmpty())
    }

    @Test
    fun commitWatchdogDoesNotClobberConfirmationArrivingDuringSessionQuery() = runBlocking {
        Updates.commitTimeoutMs = 20L
        val queryEntered = CountDownLatch(1)
        val allowQueryReturn = CountDownLatch(1)
        val host = FakeHost(state = Updates.SessionState(progress = 0f))

        Updates.beginCommit(93) {
            queryEntered.countDown()
            allowQueryReturn.await()
            Updates.SessionState(progress = 0f)
        }
        queryEntered.await()
        // Confirmation arrives while watchCommit is mid-query outside installLock
        Updates.onInstallerResult(
            sessionId = 93,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = Intent(),
            message = "",
            foregroundHost = host,
            sessionState = host::sessionState,
            abandon = host::abandonSession,
        )
        allowQueryReturn.countDown()
        delay(60L)
        assertEquals(Updates.Status.Installing, Updates.status.value)
        assertEquals(1, host.launched.size)
        assertTrue(host.abandoned.isEmpty())
    }

    @Test
    fun olderFetchGenerationCannotOverwriteNewerAppliedRelease() {
        assertTrue(Updates.shouldApplyGeneration(2L))
        assertFalse(Updates.shouldApplyGeneration(1L))
        assertTrue(Updates.shouldApplyGeneration(3L))
    }

    @Test
    fun latePendingUserActionAfterCommitTimeoutIsStillAcceptedForLastSession() = runBlocking {
        Updates.commitTimeoutMs = 20L
        val host = FakeHost(state = Updates.SessionState(progress = 0f))
        Updates.beginCommit(94, host::sessionState)
        waitUntil { Updates.status.value is Updates.Status.Failed }
        assertEquals(Updates.Status.Failed(R.string.update_install_failed_generic), Updates.status.value)

        // Late prompt arrives for session 94 while no newer install started -> still launches
        val lateConfirm = Intent()
        Updates.onInstallerResult(
            sessionId = 94,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = lateConfirm,
            message = "",
            foregroundHost = host,
            sessionState = host::sessionState,
            abandon = host::abandonSession,
        )
        assertEquals(Updates.Status.Installing, Updates.status.value)
        assertEquals(1, host.launched.size)
        assertSame(lateConfirm, host.launched.single())

        // If a newer download already started, a late prompt for an old session is ignored
        Updates.resetForTest()
        Updates.commitTimeoutMs = 20L
        val host2 = FakeHost(state = Updates.SessionState(progress = 0f))
        Updates.beginCommit(95, host2::sessionState)
        waitUntil { Updates.status.value is Updates.Status.Failed }
        Updates.status.value = Updates.Status.Downloading(10)
        Updates.onInstallerResult(
            sessionId = 95,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = Intent(),
            message = "",
            foregroundHost = host2,
            sessionState = host2::sessionState,
            abandon = host2::abandonSession,
        )
        assertTrue(host2.launched.isEmpty())
        assertEquals(Updates.Status.Downloading(10), Updates.status.value)
    }

    @Test
    fun unpausedLaunchWatchdogRecoversAfterOneProgressTickThenStall() = runBlocking {
        Updates.reconcilePollMs = 15L
        Updates.launchTimeoutMs = 45L
        Updates.installTimeoutMs = 300L

        var polls = 0
        val host = FakeHost()
        Updates.beginCommit(96) { Updates.SessionState(progress = 0f) }
        Updates.onInstallerResult(
            sessionId = 96,
            resultStatus = PackageInstaller.STATUS_PENDING_USER_ACTION,
            confirmIntent = Intent(),
            message = "",
            foregroundHost = host,
            sessionState = {
                polls++
                // Ticks once from 0f -> 0.5f, then stalls permanently
                Updates.SessionState(progress = if (polls <= 1) 0f else 0.5f)
            },
            abandon = host::abandonSession,
        )
        waitUntil { Updates.status.value is Updates.Status.Failed }
        assertEquals(Updates.Status.Failed(R.string.update_install_failed_generic), Updates.status.value)
        assertTrue("timeout must not abandon session", host.abandoned.isEmpty())
    }

    @Test
    fun manualCheckClearsCheckingStatusWhenSupersededByNewerDailyCheck() {
        val newer = Updates.Release("0.4.1", "https://example.invalid/0.4.1.apk")
        val older = Updates.Release("0.4.0", "https://example.invalid/0.4.0.apk")
        var persisted: Updates.Release? = null

        // Manual check (gen 1) starts; daily check (gen 2) finishes first and applies 0.4.1
        Updates.status.value = Updates.Status.Checking
        assertTrue(Updates.completeCheckGeneration(2L, notify = true, release = newer) {
            persisted = it
            Updates.available.value = it
        })
        assertEquals(newer, persisted)
        assertEquals(Updates.Status.Checking, Updates.status.value)

        // Superseded manual check (gen 1) succeeds with stale 0.4.0 -> must not overwrite 0.4.1, must clear Checking
        assertFalse(Updates.completeCheckGeneration(1L, notify = false, release = older) {
            persisted = it
            Updates.available.value = it
        })
        assertEquals(newer, persisted)
        assertEquals(Updates.Status.Idle, Updates.status.value)

        // Superseded manual check (gen 1) failing when newer daily check found UpToDate -> clears Checking to UpToDate
        Updates.resetForTest()
        Updates.status.value = Updates.Status.Checking
        assertTrue(Updates.completeCheckGeneration(2L, notify = true, release = null) {
            Updates.available.value = it
        })
        Updates.failCheckGeneration(1L, notify = false)
        assertEquals(Updates.Status.UpToDate, Updates.status.value)
    }

    @Test
    fun backgroundRefreshSkipsNetworkWhenAutoCheckIsDisabled() = runBlocking {
        var fetchCount = 0
        var resolvedCount = 0
        val skipped = Updates.runBackgroundRefresh(
            autoCheckEnabled = { false },
            fetch = {
                fetchCount++
                latest("v0.4.1", "SebType-0.4.1-arm64-v8a.apk")
            },
            versionName = "0.3.1",
            onResolved = { _, _ -> resolvedCount++ },
        )
        assertFalse(skipped)
        assertEquals(0, fetchCount)
        assertEquals(0, resolvedCount)

        var resolvedRelease: Updates.Release? = null
        val ran = Updates.runBackgroundRefresh(
            autoCheckEnabled = { true },
            fetch = {
                fetchCount++
                latest("v0.4.1", "SebType-0.4.1-arm64-v8a.apk")
            },
            versionName = "0.3.1",
            onResolved = { _, r -> resolvedRelease = r },
        )
        assertTrue(ran)
        assertEquals(1, fetchCount)
        assertEquals("0.4.1", resolvedRelease?.version)
    }

    @Test
    fun parseReleasesPageFiltersDraftsPrereleasesLegacyAndInternalNotes() {
        val pageJson = JSONArray(
            listOf(
                JSONObject()
                    .put("tag_name", "v0.7.0")
                    .put("body", "### New\n- Shipped Wubi.\n<!-- not included -->\nInternal only")
                    .put("draft", false)
                    .put("prerelease", false),
                JSONObject()
                    .put("tag_name", "v0.8.0-rc.1")
                    .put("body", "rc")
                    .put("draft", false)
                    .put("prerelease", true),
                JSONObject()
                    .put("tag_name", "v0.6.9")
                    .put("body", "draft")
                    .put("draft", true)
                    .put("prerelease", false),
                JSONObject()
                    .put("tag_name", "v0.1.30-sebtype.412")
                    .put("body", "legacy")
                    .put("draft", false)
                    .put("prerelease", false),
                JSONObject()
                    .put("tag_name", "v0.6.6")
                    .put("body", JSONObject.NULL)
                    .put("draft", false)
                    .put("prerelease", false),
            ),
        ).toString()

        val page = Updates.parseReleasesPage(pageJson)
        assertEquals(5, page.rawCount)
        assertEquals(
            listOf(
                Updates.ReleaseEntry("0.7.0", "### New\n- Shipped Wubi."),
                Updates.ReleaseEntry("0.6.6", ""),
            ),
            page.entries,
        )
    }
}
