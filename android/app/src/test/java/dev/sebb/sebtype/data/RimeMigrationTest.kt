package dev.sebb.sebtype.data

import dev.sebb.sebtype.sync.Sync
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.io.File

/** Tests v0.3.x Rime -> PinyinStore migration (LevelDB SSTable/WAL/MANIFEST/Snappy, My words, word list, fuzzy, sync ID). */
class RimeMigrationTest {
    @get:Rule val tmp = TemporaryFolder()

    @Test
    fun migratesLevelDbCustomPhrasesWordListAndSyncSnapshotIdempotently() {
        val userDir = tmp.newFolder("rime-user")
        val legacyShared = tmp.newFolder("legacy-shared").apply {
            File(this, "shared/rime_ice.dict.yaml").apply { parentFile!!.mkdirs() }.writeText("old")
        }
        File(userDir, "build/rime_ice.table.bin").apply { parentFile!!.mkdirs() }.writeText("compiled")

        // 1. Legacy custom_phrase.txt with shipped rime-ice entries before the marker and user words after.
        File(userDir, "custom_phrase.txt").writeText(
            """
            # rime-ice shipped
             shipped	ship	100
            # SebType: My words
            小明	xiaoming
            塞布	saibu
            """.trimIndent() + "\n"
        )

        // 2. Legacy imported word list with CRLF line endings.
        File(userDir, "sebtype_words.dict.yaml").writeText(
            "---\r\nname: user\r\nversion: \"1\"\r\n...\r\n神经网络\tshen jing wang luo\t50\r\n"
        )

        // 3. Installation ID + own sync snapshot.
        File(userDir, "installation.yaml").writeText("installation_id: \"phone-abc-123\"\n")
        File(userDir, "sync/phone-abc-123/rime_ice.userdb.txt").apply { parentFile!!.mkdirs() }.writeText(
            "# Rime user dictionary\n" +
                "#@/db_name\trime_ice\n" +
                "wo mei \t我没\tc=2 d=0.5 t=10\n" +
                "cong sync \t从同步\tc=4 d=1.0 t=20\n" +
                "yi shan \t已删\tc=-1 d=0 t=30\n"
        )

        // 4. LevelDB rime_ice.userdb/ with MANIFEST, uncompressed SST, Snappy SST, dead SST, and WAL.
        val dbDir = File(userDir, "rime_ice.userdb").apply { mkdirs() }
        // Dead compacted SSTable (file #3, not listed in MANIFEST) must be ignored.
        File(dbDir, "000003.ldb").writeBytes(
            buildSst(listOf(internalEntry("si biao \t死表", 1L, put = true, value = "c=9 d=0 t=5")), snappy = false)
        )
        // Live uncompressed SSTable (file #5): contains metadata (\x01...), 我没 (c=5, higher than sync), 被覆盖, 被删.
        File(dbDir, "000005.ldb").writeBytes(
            buildSst(
                listOf(
                    internalEntry("\u0001/db_name", 1L, put = true, value = "rime_ice"),
                    internalEntry("bei fu gai \t被覆盖", 2L, put = true, value = "c=1 d=0 t=5"),
                    internalEntry("bei shan \t被删", 3L, put = true, value = "c=3 d=0 t=5"),
                    internalEntry("wo mei \t我没", 4L, put = true, value = "c=5 d=1.0 t=15"),
                ),
                snappy = false,
            )
        )
        // Live Snappy-compressed SSTable (file #6).
        File(dbDir, "000006.ldb").writeBytes(
            buildSst(
                listOf(
                    internalEntry("ya suo \t压缩词条", 5L, put = true, value = "c=7 d=0.8 t=25"),
                ),
                snappy = true,
            )
        )
        // Active WAL (file #7): updates 被覆盖 to c=6, deletes 被删, inserts 新学.
        File(dbDir, "000007.log").writeBytes(
            buildWal(
                listOf(
                    buildWriteBatch(
                        startSeq = 6L,
                        ops = listOf(
                            WalOp(put = true, key = "bei fu gai \t被覆盖", value = "c=6 d=1.0 t=40"),
                            WalOp(put = false, key = "bei shan \t被删", value = ""),
                            WalOp(put = true, key = "xin xue \t新学", value = "c=2 d=0.5 t=45"),
                        ),
                    )
                )
            )
        )
        // MANIFEST listing files #5 and #6 as live, #3 deleted, and logNumber = 7.
        File(dbDir, "MANIFEST-000001").writeBytes(
            buildWal(
                listOf(
                    buildManifestEdit(newFiles = listOf(3L, 5L, 6L), deletedFiles = listOf(3L), logNumber = 7L)
                )
            )
        )
        File(dbDir, "CURRENT").writeText("MANIFEST-000001\n")

        val nowSec = 1750000000L
        assertEquals(RimeMigration.MigrationResult.MIGRATED, RimeMigration.migrateUserDir(userDir, legacyShared, nowSec))

        // Dead caches cleaned up.
        assertFalse(legacyShared.exists())
        assertFalse(File(userDir, "build").exists())
        assertTrue(File(userDir, RimeMigration.MARKER).isFile)

        // My words migrated without rime-ice's shipped phrases.
        val myWords = File(userDir, ChineseData.MY_WORDS).readText()
        assertFalse("shipped" in myWords)
        assertTrue("小明\txiaoming" in myWords)
        assertTrue("塞布\tsaibu" in myWords)

        // Imported word list migrated with LF endings and header stripped for PinyinStore.
        val userWords = File(userDir, ChineseData.USER_WORDS).readText()
        assertFalse('\r' in userWords)
        assertEquals("神经网络\tshen jing wang luo\t50\n", userWords)

        // Learned words migrated accurately from SSTable + Snappy SSTable + WAL + sync snapshot.
        val learned = RimeMigration.parseLearnedTsv(File(userDir, ChineseData.LEARNED).readText())
            .associateBy { it.code to it.text }
        assertEquals(6, learned.size)
        assertEquals(5, learned["wo mei" to "我没"]?.commits) // live DB wins over older sync snapshot
        assertEquals(RimeMigration.EARLIEST_TIME + 15L, learned["wo mei" to "我没"]?.lastTime)
        assertEquals(4, learned["cong sync" to "从同步"]?.commits)
        assertEquals(6, learned["bei fu gai" to "被覆盖"]?.commits) // WAL update won over SSTable
        assertEquals(7, learned["ya suo" to "压缩词条"]?.commits) // Snappy SSTable
        assertEquals(2, learned["xin xue" to "新学"]?.commits) // WAL insert
        assertNull(learned["bei shan" to "被删"]) // deleted by WAL tombstone
        assertEquals(true, learned["yi shan" to "已删"]?.deleted) // negative commit count kept as tombstone
        assertEquals(0, learned["yi shan" to "已删"]?.commits)
        assertNull(learned["si biao" to "死表"]) // dead compacted SSTable skipped

        // Own legacy sync snapshot and legacy text files are removed; original LevelDB is preserved as .migrated.
        assertFalse(File(userDir, "sync/phone-abc-123/rime_ice.userdb.txt").exists())
        assertFalse(File(userDir, "rime_ice.userdb").exists())
        assertTrue(File(userDir, "rime_ice.userdb.migrated").isDirectory)
        assertFalse(File(userDir, "custom_phrase.txt").exists())
        assertFalse(File(userDir, "sebtype_words.dict.yaml").exists())

        // Second run is a strict no-op (idempotent across restarts) and preserves later user edits.
        val customEdit = File(userDir, ChineseData.MY_WORDS).readText() + "新增\txinzeng\n"
        File(userDir, ChineseData.MY_WORDS).writeText(customEdit)
        assertEquals(RimeMigration.MigrationResult.ALREADY_DONE, RimeMigration.migrateUserDir(userDir, legacyShared, nowSec + 100))
        assertEquals(customEdit, File(userDir, ChineseData.MY_WORDS).readText())
    }

    @Test
    fun skipsZeroCommitRimeComponentEntries() {
        val userDir = tmp.newFolder("zero-commit-live")
        File(userDir, "rime_ice.userdb.txt").writeText(
            "# Rime user dictionary\n#@/db_name\trime_ice\n" +
                "zu jian \t组件\tc=0 d=0.5 t=12\n" +
                "zhen xue \t真学\tc=2 d=0.5 t=15\n"
        )
        assertEquals(RimeMigration.MigrationResult.MIGRATED, RimeMigration.migrateUserDir(userDir, nowSec = 1750000000L))
        val learned = RimeMigration.parseLearnedTsv(File(userDir, ChineseData.LEARNED).readText())
            .associateBy { it.code to it.text }
        assertNull(learned["zu jian" to "组件"])
        assertEquals(2, learned["zhen xue" to "真学"]?.commits)
    }

    @Test
    fun crc32cMatchesRfc3720VectorAndDetectsSstAndWalCorruption() {
        assertEquals(0xE3069283.toInt(), RimeMigration.crc32c("123456789".toByteArray(Charsets.US_ASCII)))

        // Corrupt a byte in an SSTable block -> CRC mismatch fails closed without writing marker,
        // and Backup.Swap rolls back cleanly when migrateUserDir throws inside a restore.
        val existingUserDir = tmp.newFolder("existing-user")
        File(existingUserDir, ChineseData.LEARNED).writeText(
            RimeMigration.ZH_LEARNED_HEADER + "bao liu\t保留\t3\t1750000000\t0\n"
        )
        val restoredBackupDir = tmp.newFolder("corrupt-backup")
        val dbDir = File(restoredBackupDir, "rime_ice.userdb").apply { mkdirs() }
        val validSst = buildSst(
            listOf(internalEntry("ni hao \t你好", 1L, put = true, value = "c=3 d=0 t=10")),
            snappy = false,
        )
        val badSst = validSst.copyOf().apply { this[0] = (this[0].toInt() xor 0x01).toByte() }
        File(dbDir, "000002.ldb").writeBytes(badSst)

        val originals = tmp.newFolder("swap-originals").apply { deleteRecursively() }
        val swap = Backup.Swap(originals)
        var sstFailed = false
        try {
            swap.replace(restoredBackupDir, existingUserDir)
            RimeMigration.resetMarker(existingUserDir)
            RimeMigration.migrateUserDir(existingUserDir, nowSec = 1750000000L)
        } catch (e: java.io.IOException) {
            sstFailed = "CRC" in e.message.orEmpty()
            swap.rollback()
        }
        assertTrue(sstFailed)
        assertFalse(File(existingUserDir, RimeMigration.MARKER).exists())
        assertTrue("保留" in File(existingUserDir, ChineseData.LEARNED).readText())

        // Corrupt a byte in a WAL payload -> CRC mismatch fails closed without writing marker.
        val walDir = tmp.newFolder("wal-crc-bad")
        val walDb = File(walDir, "rime_ice.userdb").apply { mkdirs() }
        val validWal = buildWal(
            listOf(buildWriteBatch(1L, listOf(WalOp(put = true, key = "ni hao \t你好", value = "c=2 d=1 t=5"))))
        )
        val badWal = validWal.copyOf().apply { this[lastIndex] = (this[lastIndex].toInt() xor 0xFF).toByte() }
        File(walDb, "000001.log").writeBytes(badWal)
        var walFailed = false
        try {
            RimeMigration.migrateUserDir(walDir, nowSec = 1750000000L)
        } catch (e: java.io.IOException) {
            walFailed = "CRC" in e.message.orEmpty()
        }
        assertTrue(walFailed)
        assertFalse(File(walDir, RimeMigration.MARKER).exists())
    }

    @Test
    fun readsPrefixCompressedSstBlockAcrossMultipleRestartPoints() {
        val userDir = tmp.newFolder("prefix-compressed-sst")
        val dbDir = File(userDir, "rime_ice.userdb").apply { mkdirs() }
        val entries = listOf(
            internalEntry("wo men \t我们", 1L, put = true, value = "c=2 d=0 t=10"),
            internalEntry("wo men de \t我们的", 2L, put = true, value = "c=3 d=0 t=11"),
            internalEntry("wo men dou \t我们都", 3L, put = true, value = "c=4 d=0 t=12"),
            internalEntry("wo men lai \t我们来", 4L, put = true, value = "c=5 d=0 t=13"),
            internalEntry("wo shi \t我是", 5L, put = true, value = "c=6 d=0 t=14"),
            internalEntry("wo shuo \t我说", 6L, put = true, value = "c=7 d=0 t=15"),
        )
        File(dbDir, "000002.ldb").writeBytes(buildSst(entries, snappy = true, restartInterval = 2))

        assertEquals(RimeMigration.MigrationResult.MIGRATED, RimeMigration.migrateUserDir(userDir, nowSec = 1750000000L))
        val learned = RimeMigration.parseLearnedTsv(File(userDir, ChineseData.LEARNED).readText())
            .associateBy { it.code to it.text }
        assertEquals(6, learned.size)
        assertEquals(2, learned["wo men" to "我们"]?.commits)
        assertEquals(3, learned["wo men de" to "我们的"]?.commits)
        assertEquals(4, learned["wo men dou" to "我们都"]?.commits)
        assertEquals(5, learned["wo men lai" to "我们来"]?.commits)
        assertEquals(6, learned["wo shi" to "我是"]?.commits)
        assertEquals(7, learned["wo shuo" to "我说"]?.commits)
    }

    @Test
    fun malformedManifestFailsClosedWithoutWritingMarker() {
        // 1. Unknown MANIFEST tag fails closed instead of returning a partial table set.
        val unknownTagDir = tmp.newFolder("manifest-unknown-tag")
        val db1 = File(unknownTagDir, "rime_ice.userdb").apply { mkdirs() }
        val badEdit = ByteArrayOutputStream().apply {
            writeVarint32(this, 2); writeVarint64(this, 1L) // valid kLogNumber
            writeVarint32(this, 42) // unknown tag
        }.toByteArray()
        File(db1, "MANIFEST-000001").writeBytes(buildWal(listOf(badEdit)))
        File(db1, "CURRENT").writeText("MANIFEST-000001\n")
        var failedUnknown = false
        try {
            RimeMigration.migrateUserDir(unknownTagDir, nowSec = 1750000000L)
        } catch (_: java.io.IOException) {
            failedUnknown = true
        }
        assertTrue(failedUnknown)
        assertFalse(File(unknownTagDir, RimeMigration.MARKER).exists())

        // 2. Truncated kNewFile edit fails closed.
        val truncDir = tmp.newFolder("manifest-truncated")
        val db2 = File(truncDir, "rime_ice.userdb").apply { mkdirs() }
        val truncEdit = ByteArrayOutputStream().apply {
            writeVarint32(this, 7) // kNewFile
            writeVarint32(this, 0) // level only, missing number/size/keys
        }.toByteArray()
        File(db2, "MANIFEST-000001").writeBytes(buildWal(listOf(truncEdit)))
        File(db2, "CURRENT").writeText("MANIFEST-000001\n")
        var failedTrunc = false
        try {
            RimeMigration.migrateUserDir(truncDir, nowSec = 1750000000L)
        } catch (_: java.io.IOException) {
            failedTrunc = true
        }
        assertTrue(failedTrunc)
        assertFalse(File(truncDir, RimeMigration.MARKER).exists())

        // 3. Invalid CURRENT pointer fails closed.
        val badCurrentDir = tmp.newFolder("manifest-bad-current")
        val db3 = File(badCurrentDir, "rime_ice.userdb").apply { mkdirs() }
        File(db3, "CURRENT").writeText("../escape\n")
        var failedCurrent = false
        try {
            RimeMigration.migrateUserDir(badCurrentDir, nowSec = 1750000000L)
        } catch (_: java.io.IOException) {
            failedCurrent = true
        }
        assertTrue(failedCurrent)
        assertFalse(File(badCurrentDir, RimeMigration.MARKER).exists())
    }

    @Test
    fun convertWordListReordersCustomColumnsAndRejectsMissingCodeColumn() {
        val reordered = """
            ---
            name: custom
            version: "1.0"
            columns:
              - code
              - text
              - weight
            ...
            # comment line
            shen jing	神经	80
            ce shi	测试
        """.trimIndent()
        assertEquals("神经\tshen jing\t80\n测试\tce shi\n", RimeMigration.convertWordList(reordered))
        assertEquals(Import.RimeWordList, Import.of(reordered.toByteArray()))

        val noCodeBlock = """
            ---
            name: nocode
            version: "1.0"
            columns:
              - text
              - weight
            ...
            神经	80
        """.trimIndent()
        assertNull(Import.of(noCodeBlock.toByteArray()))
        var threwBlock = false
        try {
            RimeMigration.convertWordList(noCodeBlock)
        } catch (_: RimeMigration.UnsupportedWordListException) {
            threwBlock = true
        }
        assertTrue(threwBlock)

        val noCodeInline = "---\nname: inline\nversion: \"1\"\ncolumns: [text, weight]\n...\n神经\t80\n"
        assertNull(Import.of(noCodeInline.toByteArray()))
        var threwInline = false
        try {
            RimeMigration.convertWordList(noCodeInline)
        } catch (_: RimeMigration.UnsupportedWordListException) {
            threwInline = true
        }
        assertTrue(threwInline)
    }

    @Test
    fun resolveMigratedFuzzyRespectsExplicitEmptyConfValue() {
        val userDir = tmp.newFolder("fuzzy-resolve")
        File(userDir, "rime_ice.custom.yaml").writeText(
            "patch:\n  speller/algebra/+:\n    - derive/^zh/z/\n"
        )
        // Explicit empty Fuzzy= in sebtype.conf means user explicitly turned fuzzy off -> do NOT migrate legacy prefs/yaml.
        val confExplicitEmpty = "[Languages]\nOrder=en,zh\n[Chinese]\nFuzzy=\n"
        val explicitVal = RimeMigration.iniValue(confExplicitEmpty, "Chinese", "Fuzzy")
        assertEquals("", explicitVal)
        assertNull(RimeMigration.resolveMigratedFuzzy(userDir, explicitVal, "Z_ZH,IN_ING"))

        // Absent Fuzzy key -> migrate from DataStore prefs first, else legacy rime_ice.custom.yaml.
        val confMissing = "[Languages]\nOrder=en,zh\n[Chinese]\nTraditional=false\n"
        val missingVal = RimeMigration.iniValue(confMissing, "Chinese", "Fuzzy")
        assertNull(missingVal)
        assertEquals(
            setOf(ChineseData.Fuzzy.IN_ING),
            RimeMigration.resolveMigratedFuzzy(userDir, missingVal, "IN_ING"),
        )
        assertEquals(
            setOf(ChineseData.Fuzzy.Z_ZH),
            RimeMigration.resolveMigratedFuzzy(userDir, missingVal, ""),
        )
    }

    @Test
    fun missingManifestLiveTableFailsWithoutWritingMarker() {
        val userDir = tmp.newFolder("missing-live-table")
        val dbDir = File(userDir, "rime_ice.userdb").apply { mkdirs() }
        File(dbDir, "MANIFEST-000001").writeBytes(
            buildWal(listOf(buildManifestEdit(newFiles = listOf(5L), deletedFiles = emptyList(), logNumber = 6L)))
        )
        File(dbDir, "CURRENT").writeText("MANIFEST-000001\n")

        var failed = false
        try {
            RimeMigration.migrateUserDir(userDir, nowSec = 1750000000L)
        } catch (_: java.io.IOException) {
            failed = true
        }
        assertTrue(failed)
        assertFalse(File(userDir, RimeMigration.MARKER).exists())
    }

    @Test
    fun truncatedFinalWalRecordIsToleratedWhileMalformedBatchFails() {
        val okDir = tmp.newFolder("wal-tail-ok")
        val okDb = File(okDir, "rime_ice.userdb").apply { mkdirs() }
        val validWal = buildWal(
            listOf(buildWriteBatch(1L, listOf(WalOp(put = true, key = "ni hao \t你好", value = "c=2 d=1 t=5"))))
        )
        // Append an interrupted/truncated final WAL record header claiming 500 bytes at EOF.
        val withTail = validWal + byteArrayOf(0, 0, 0, 0, 0xF4.toByte(), 0x01, 1, 9, 9)
        File(okDb, "000001.log").writeBytes(withTail)
        assertEquals(RimeMigration.MigrationResult.MIGRATED, RimeMigration.migrateUserDir(okDir, nowSec = 1750000000L))
        val parsed = RimeMigration.parseLearnedTsv(File(okDir, ChineseData.LEARNED).readText())
        assertEquals(1, parsed.size)
        assertEquals("你好", parsed[0].text)

        val badDir = tmp.newFolder("wal-bad-op")
        val badDb = File(badDir, "rime_ice.userdb").apply { mkdirs() }
        val badBatch = ByteArray(13).apply {
            this[8] = 1 // count = 1
            this[12] = 9 // invalid op type
        }
        File(badDb, "000001.log").writeBytes(buildWal(listOf(badBatch)))
        var failed = false
        try {
            RimeMigration.migrateUserDir(badDir, nowSec = 1750000000L)
        } catch (_: java.io.IOException) {
            failed = true
        }
        assertTrue(failed)
        assertFalse(File(badDir, RimeMigration.MARKER).exists())
    }

    @Test
    fun liveDbNegativeCommitTombstoneBeatsOlderSyncSnapshot() {
        val userDir = tmp.newFolder("tombstone-precedence")
        File(userDir, "installation.yaml").writeText("installation_id: \"phone-1\"\n")
        // Older sync snapshot still has the word alive with c=4.
        File(userDir, "sync/phone-1/rime_ice.userdb.txt").apply { parentFile!!.mkdirs() }.writeText(
            "# Rime user dictionary\n#@/db_name\trime_ice\nwo shan \t我删\tc=4 d=1.0 t=50\n"
        )
        // Live LevelDB has the user's deletion (c=-4, t=100).
        val dbDir = File(userDir, "rime_ice.userdb").apply { mkdirs() }
        File(dbDir, "000002.ldb").writeBytes(
            buildSst(listOf(internalEntry("wo shan \t我删", 1L, put = true, value = "c=-4 d=0 t=100")), snappy = false)
        )

        assertEquals(RimeMigration.MigrationResult.MIGRATED, RimeMigration.migrateUserDir(userDir, nowSec = 1750000000L))
        val learned = RimeMigration.parseLearnedTsv(File(userDir, ChineseData.LEARNED).readText())
            .associateBy { it.code to it.text }
        val entry = learned["wo shan" to "我删"]
        assertNotNull(entry)
        assertTrue(entry!!.deleted)
        assertEquals(0, entry.commits)
        assertFalse(File(userDir, "sync/phone-1/rime_ice.userdb.txt").exists())
    }

    @Test
    fun corruptSstFailsWithoutWritingMigrationMarker() {
        val userDir = tmp.newFolder("corrupt-sst")
        val dbDir = File(userDir, "rime_ice.userdb").apply { mkdirs() }
        File(dbDir, "000005.ldb").writeBytes(byteArrayOf(1, 2, 3, 4)) // truncated/corrupt SSTable

        var failed = false
        try {
            RimeMigration.migrateUserDir(userDir, nowSec = 1750000000L)
        } catch (_: java.io.IOException) {
            failed = true
        }
        assertTrue(failed)
        assertFalse(File(userDir, RimeMigration.MARKER).exists())
    }

    @Test
    fun formatsRimeUserdbSnapshotForBidirectionalSyncAndForget() {
        val entries = listOf(
            RimeMigration.LearnedEntry("wo mei", "我没", commits = 3, lastTime = 1750000010L, deleted = false),
            RimeMigration.LearnedEntry("shan chu", "删除", commits = 0, lastTime = 1750000020L, deleted = true),
        )
        val snap = RimeMigration.formatRimeUserdbSnapshot(entries)
        assertTrue(snap.startsWith(RimeMigration.RIME_USERDB_HEADER))
        assertTrue("#@/tick\t1\n" in snap)
        assertTrue("wo mei \t我没\tc=3 d=0 t=0\n" in snap)
        assertFalse("删除" in snap)
        assertEquals(RimeMigration.RIME_USERDB_HEADER, RimeMigration.formatRimeUserdbSnapshot(emptyList()))
    }

    @Test
    fun respectsForgottenWatermarkAndExistingLearnedEntries() {
        val userDir = tmp.newFolder("forgotten-user")
        File(userDir, "rime_ice.userdb.txt").writeText("wo mei \t我没\tc=5 d=1 t=10\n")
        File(userDir, "zh_learned.forgotten").writeText("1750000000\n")

        assertEquals(RimeMigration.MigrationResult.MIGRATED, RimeMigration.migrateUserDir(userDir, nowSec = 1750000100L))
        assertFalse(File(userDir, ChineseData.LEARNED).exists())
    }

    @Test
    fun existingLearnedEntriesWinOverMigratedLegacyEntries() {
        val userDir = tmp.newFolder("existing-learned")
        File(userDir, "rime_ice.userdb.txt").writeText("wo mei \t我没\tc=5 d=1 t=10\nni hao \t你好\tc=2 d=1 t=5\n")
        // User already tombstoned 我没 in PinyinStore before a legacy backup reset migration.
        File(userDir, ChineseData.LEARNED).writeText(
            RimeMigration.ZH_LEARNED_HEADER + "wo mei\t我没\t0\t1750000050\t1\n"
        )

        assertEquals(RimeMigration.MigrationResult.MIGRATED, RimeMigration.migrateUserDir(userDir, nowSec = 1750000100L))
        val parsed = RimeMigration.parseLearnedTsv(File(userDir, ChineseData.LEARNED).readText())
            .associateBy { it.code to it.text }
        assertTrue(parsed["wo mei" to "我没"]!!.deleted)
        assertEquals(2, parsed["ni hao" to "你好"]!!.commits)
    }

    @Test
    fun parsesFuzzyFromConfAndLegacyRimeCustomYaml() {
        assertEquals(
            setOf(ChineseData.Fuzzy.Z_ZH, ChineseData.Fuzzy.AN_ANG),
            ChineseData.Fuzzy.of("z_zh, an_ang"),
        )
        assertEquals(
            "z_zh,an_ang",
            ChineseData.Fuzzy.confValue(setOf(ChineseData.Fuzzy.AN_ANG, ChineseData.Fuzzy.Z_ZH)),
        )
        val yaml = """
            patch:
              speller/algebra/+:
                - derive/^zh/z/
                - derive/^z([^h])/zh$1/
                - derive/ing$/in/
                - derive/in$/ing/
        """.trimIndent()
        assertEquals(
            setOf(ChineseData.Fuzzy.Z_ZH, ChineseData.Fuzzy.IN_ING),
            RimeMigration.parseFuzzyFromRimeCustomYaml(yaml),
        )
    }

    @Test
    fun importsRecognizesSebTypeAndRimeChineseLearnedFormats() {
        val sebType = (RimeMigration.ZH_LEARNED_HEADER + "ni hao\t你好\t3\t1750000000\t0\n").toByteArray()
        assertEquals(Import.RimeLearnedWords, Import.of(sebType))

        val rime = "# Rime user dictionary\n#@/db_name\trime_ice\nni hao \t你好\tc=3 d=0 t=1\n".toByteArray()
        assertEquals(Import.RimeLearnedWords, Import.of(rime))

        val wordList = "---\nname: mylist\nversion: \"1.0\"\n...\n你好\tni hao\n".toByteArray()
        assertEquals(Import.RimeWordList, Import.of(wordList))
    }

    @Test
    fun ensureInstallationIdPreservesExistingAndGeneratesFreshUuid() {
        val fresh = tmp.newFolder("fresh-sync")
        val id1 = Sync.ensureInstallationId(fresh)
        val id2 = Sync.ensureInstallationId(fresh)
        assertEquals(id1, id2)
        assertTrue(id1.matches(Regex("[0-9a-f-]{36}")))

        val existing = tmp.newFolder("existing-sync")
        File(existing, "installation.yaml").writeText("installation_id: \"my-old-phone-42\"\n")
        assertEquals("my-old-phone-42", Sync.ensureInstallationId(existing))
    }

    @Test
    fun snappyDecompressionHandlesLiteralsCopiesAndRejectsCorruption() {
        val plain = "hello world! ".repeat(10).toByteArray()
        val encoded = snappyCompressSimple(plain)
        val decoded = RimeMigration.snappyUncompress(encoded)
        assertNotNull(decoded)
        assertArrayEquals(plain, decoded)

        // RLE overlapping copy: "a" + copy(len=10, offset=1) -> "aaaaaaaaaaa"
        val rle = byteArrayOf(
            11, // uncompressed length = 11
            0x00, 'a'.code.toByte(), // literal len=1 'a'
            ((10 - 4) shl 2 or 1).toByte(), 1, // 1-byte copy len=10, offset=1
        )
        assertEquals("aaaaaaaaaaa", String(RimeMigration.snappyUncompress(rle)!!))

        // Malformed offset 0 or truncated input returns null rather than throwing.
        assertNull(RimeMigration.snappyUncompress(byteArrayOf(5, 0x01, 0x00)))
        assertNull(RimeMigration.snappyUncompress(byteArrayOf(100, 0x00, 'x'.code.toByte())))
    }

    // --- Minimal LevelDB / Snappy test-fixture encoders ---

    private data class InternalEntry(val key: ByteArray, val value: ByteArray)
    private data class WalOp(val put: Boolean, val key: String, val value: String)

    private fun internalEntry(userKey: String, seq: Long, put: Boolean, value: String): InternalEntry {
        val uk = userKey.toByteArray(Charsets.UTF_8)
        val ik = ByteArray(uk.size + 8)
        System.arraycopy(uk, 0, ik, 0, uk.size)
        val trailer = (seq shl 8) or (if (put) 1L else 0L)
        writeLittleLong(ik, uk.size, trailer)
        return InternalEntry(ik, value.toByteArray(Charsets.UTF_8))
    }

    private fun buildBlock(entries: List<InternalEntry>, restartInterval: Int = 16): ByteArray {
        val out = ByteArrayOutputStream()
        val restarts = ArrayList<Int>()
        var prevKey = ByteArray(0)
        for ((index, e) in entries.withIndex()) {
            val shared = if (index % restartInterval == 0) {
                restarts += out.size()
                0
            } else {
                var s = 0
                val maxS = minOf(prevKey.size, e.key.size)
                while (s < maxS && prevKey[s] == e.key[s]) s++
                s
            }
            val nonShared = e.key.size - shared
            writeVarint32(out, shared)
            writeVarint32(out, nonShared)
            writeVarint32(out, e.value.size)
            out.write(e.key, shared, nonShared)
            out.write(e.value)
            prevKey = e.key
        }
        if (restarts.isEmpty()) restarts += 0
        for (r in restarts) writeLittleInt(out, r)
        writeLittleInt(out, restarts.size)
        return out.toByteArray()
    }

    private fun buildSst(entries: List<InternalEntry>, snappy: Boolean, restartInterval: Int = 16): ByteArray {
        val out = ByteArrayOutputStream()
        val dataRaw = buildBlock(entries, restartInterval)
        val dataPayload = if (snappy) snappyCompressSimple(dataRaw) else dataRaw
        val dataComp: Byte = if (snappy) 1 else 0
        val dataOff = 0L
        out.write(dataPayload)
        out.write(dataComp.toInt())
        writeLittleInt(out, RimeMigration.maskCrc(RimeMigration.crc32c(dataPayload + dataComp)))

        // Index block pointing to data block
        val handle = ByteArrayOutputStream().apply {
            writeVarint64(this, dataOff)
            writeVarint64(this, dataPayload.size.toLong())
        }.toByteArray()
        val indexOff = out.size().toLong()
        val indexRaw = buildBlock(listOf(InternalEntry(entries.last().key, handle)))
        out.write(indexRaw)
        out.write(0) // uncompressed index block
        writeLittleInt(out, RimeMigration.maskCrc(RimeMigration.crc32c(indexRaw + 0.toByte())))

        // Footer (48 bytes): metaindex handle (0,0) + index handle + padding + magic
        val footer = ByteArrayOutputStream()
        writeVarint64(footer, 0L)
        writeVarint64(footer, 0L)
        writeVarint64(footer, indexOff)
        writeVarint64(footer, indexRaw.size.toLong())
        while (footer.size() < 40) footer.write(0)
        val magic = ByteArray(8)
        writeLittleLong(magic, 0, -0x24b88adb747f04a9L)
        footer.write(magic)
        out.write(footer.toByteArray())
        return out.toByteArray()
    }

    private fun buildWal(records: List<ByteArray>): ByteArray {
        val out = ByteArrayOutputStream()
        for (rec in records) {
            val typeByte: Byte = 1 // FULL record
            val crc = RimeMigration.maskCrc(RimeMigration.crc32c(byteArrayOf(typeByte) + rec))
            writeLittleInt(out, crc)
            out.write(rec.size and 0xFF)
            out.write((rec.size ushr 8) and 0xFF)
            out.write(typeByte.toInt())
            out.write(rec)
        }
        return out.toByteArray()
    }

    private fun buildWriteBatch(startSeq: Long, ops: List<WalOp>): ByteArray {
        val out = ByteArrayOutputStream()
        val seqBytes = ByteArray(8)
        writeLittleLong(seqBytes, 0, startSeq)
        out.write(seqBytes)
        writeLittleInt(out, ops.size)
        for (op in ops) {
            out.write(if (op.put) 1 else 0)
            val kb = op.key.toByteArray(Charsets.UTF_8)
            writeVarint32(out, kb.size)
            out.write(kb)
            if (op.put) {
                val vb = op.value.toByteArray(Charsets.UTF_8)
                writeVarint32(out, vb.size)
                out.write(vb)
            }
        }
        return out.toByteArray()
    }

    private fun buildManifestEdit(newFiles: List<Long>, deletedFiles: List<Long>, logNumber: Long): ByteArray {
        val out = ByteArrayOutputStream()
        writeVarint32(out, 2) // kLogNumber
        writeVarint64(out, logNumber)
        for (f in newFiles) {
            writeVarint32(out, 7) // kNewFile
            writeVarint32(out, 0) // level
            writeVarint64(out, f)
            writeVarint64(out, 100L) // size
            writeVarint32(out, 1); out.write('a'.code) // smallest
            writeVarint32(out, 1); out.write('z'.code) // largest
        }
        for (f in deletedFiles) {
            writeVarint32(out, 6) // kDeletedFile
            writeVarint32(out, 0) // level
            writeVarint64(out, f)
        }
        return out.toByteArray()
    }

    /** Encodes bytes as valid Snappy stream (multi-byte literal when >60 bytes, plus 2-byte copy if repeated). */
    private fun snappyCompressSimple(src: ByteArray): ByteArray {
        val out = ByteArrayOutputStream()
        writeVarint32(out, src.size)
        var i = 0
        while (i < src.size) {
            val chunk = minOf(src.size - i, 128)
            if (chunk <= 60) {
                out.write(((chunk - 1) shl 2))
            } else {
                out.write((60 shl 2)) // 1 extra byte for length - 1
                out.write(chunk - 1)
            }
            out.write(src, i, chunk)
            i += chunk
        }
        return out.toByteArray()
    }

    private fun writeVarint32(out: ByteArrayOutputStream, v0: Int) {
        var v = v0
        while (v >= 0x80 || v < 0) {
            out.write((v and 0x7F) or 0x80)
            v = v ushr 7
        }
        out.write(v)
    }

    private fun writeVarint64(out: ByteArrayOutputStream, v0: Long) {
        var v = v0
        while (v >= 0x80L || v < 0L) {
            out.write(((v and 0x7FL) or 0x80L).toInt())
            v = v ushr 7
        }
        out.write(v.toInt())
    }

    private fun writeLittleInt(out: ByteArrayOutputStream, v: Int) {
        out.write(v and 0xFF)
        out.write((v ushr 8) and 0xFF)
        out.write((v ushr 16) and 0xFF)
        out.write((v ushr 24) and 0xFF)
    }

    private fun writeLittleLong(buf: ByteArray, off: Int, v: Long) {
        for (i in 0 until 8) buf[off + i] = ((v ushr (i * 8)) and 0xFFL).toByte()
    }
}
