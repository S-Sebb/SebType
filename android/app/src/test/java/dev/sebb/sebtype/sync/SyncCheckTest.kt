package dev.sebb.sebtype.sync

import org.junit.AfterClass
import org.junit.Assert.assertEquals
import org.junit.BeforeClass
import org.junit.ClassRule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.net.HttpURLConnection
import java.net.ServerSocket
import java.net.Socket
import java.net.URL

/**
 * The connection check (#452) against the real Rust `sebtype-sync` server (`sync-server/`) on a
 * free local port, with a made-up login. It speaks plain HTTP there, so the test's [SyncServer]
 * opens http:// for the https:// address.
 */
class SyncCheckTest {
    companion object {
        @get:ClassRule @JvmStatic val tmp = TemporaryFolder()
        private lateinit var server: Process
        private var port = 0
        private val repoRoot = File("../..").canonicalFile

        private fun freePort() = ServerSocket(0).use { it.localPort }

        private fun syncServerBinary(): File {
            val exe = if (System.getProperty("os.name").lowercase().contains("win")) "sebtype-sync.exe" else "sebtype-sync"
            val build = ProcessBuilder("cargo", "build", "--quiet", "--locked", "-p", "sebtype-sync")
                .directory(repoRoot)
                .redirectErrorStream(true)
                .start()
            val output = build.inputStream.bufferedReader().readText()
            check(build.waitFor() == 0) { "cargo build --locked -p sebtype-sync failed:\n$output" }
            return File(repoRoot, "target/debug/$exe").also {
                check(it.canExecute()) { "sebtype-sync binary missing at ${it.path}" }
            }
        }

        @BeforeClass @JvmStatic
        fun start() {
            val bin = syncServerBinary()
            val data = tmp.newFolder("server").path
            val add = ProcessBuilder(bin.path, "adduser", "--data", data, "--password-stdin", "alice")
                .redirectErrorStream(true).start()
            add.outputStream.bufferedWriter().use { it.write("made-up-pass\n") }
            assertEquals(0, add.waitFor())
            port = freePort()
            server = ProcessBuilder(bin.path, "serve", "--data", data, "--port", "$port")
                .redirectErrorStream(true).redirectOutput(File(tmp.root, "server.log")).start()
            val end = System.currentTimeMillis() + 15_000
            while(runCatching { Socket("127.0.0.1", port).close() }.isFailure) {
                check(System.currentTimeMillis() < end && server.isAlive) { "the sync server didn't start" }
                Thread.sleep(100)
            }
        }

        @AfterClass @JvmStatic
        fun stop() { server.destroy() }
    }

    private fun check(port: Int, password: String) = Sync.check(SyncServer(
        SyncAccount("https://127.0.0.1:$port", "alice", password, enabled = true),
    ) { URL("http", it.host, it.port, it.file).openConnection() as HttpURLConnection })

    @Test
    fun aGoodLoginConnects() = assertEquals(Sync.Check.Connected, check(port, "made-up-pass"))

    /** The two failures a user most needs told apart: fix the password, or the address and network. */
    @Test
    fun aWrongPasswordIsNotAnUnreachableServer() {
        assertEquals(Sync.Check.LoginFailed, check(port, "wrong-pass"))
        assertEquals(Sync.Check.Unreachable, check(freePort(), "made-up-pass"))
    }

    /** Wubi 86 learned TSV round-trips cleanly and uploads/downloads as `wb86_learned.userdb.txt`. */
    @Test
    fun wubiLearnedTsvRoundTripsThroughSyncServer() {
        val raw = """
            # SebType wb86_learned 1
            wqiy	你	3	1700000001	0
            jigt	星澜五笔	1	1700000002	0
            zzzz	bad	1	1700000003	0
            abcde	too_long	1	1700000004	0
            g	一	2	1700000005	1
        """.trimIndent() + "\n"
        val parsed = dev.sebb.sebtype.data.ChineseData.parseWubiLearnedTsv(raw)
        assertEquals(listOf("wqiy", "jigt", "g"), parsed.map { it.code })
        val formatted = dev.sebb.sebtype.data.ChineseData.formatWubiLearnedTsv(parsed)
        assertEquals(
            "# SebType wb86_learned 1\n" +
                "g\t一\t2\t1700000005\t1\n" +
                "jigt\t星澜五笔\t1\t1700000002\t0\n" +
                "wqiy\t你\t3\t1700000001\t0\n",
            formatted,
        )
        val server = SyncServer(
            SyncAccount("https://127.0.0.1:$port", "alice", "made-up-pass", enabled = true),
        ) { URL("http", it.host, it.port, it.file).openConnection() as HttpURLConnection }
        server.upload("dev-wubi", Sync.WB_LEARNED_REMOTE, formatted.toByteArray())
        val remote = server.list().first { it.device == "dev-wubi" && it.name == Sync.WB_LEARNED_REMOTE }
        assertEquals(formatted, String(server.download(remote)))
    }
}
