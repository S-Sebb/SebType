package dev.sebb.sebtype.data

import dev.sebb.sebtype.sync.MozcLearnedSync
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.nio.charset.Charset

class JapaneseDataTest {
    @get:Rule val tmp = TemporaryFolder()

    @Test
    fun parsesMozcTsvWithCommentsAndSuppression() {
        val text = "\uFEFF# comment\n" +
            "せぶたいぷ\tSebType\t固有名詞\tmy ime\n" +
            "きんし\t禁止語\t抑制単語\n" +
            "\n" +
            "てすと\tテスト\t名詞\n"
        val bytes = text.toByteArray(Charsets.UTF_8)
        assertEquals(Import.MozcDictionary, Import.of(bytes))

        val words = JapaneseData.parseUserDictText(bytes)
        assertEquals(
            listOf(
                JapaneseUserWord("せぶたいぷ", "SebType", MozcPos.PROPER_NOUN, "my ime"),
                JapaneseUserWord("きんし", "禁止語", MozcPos.SUPPRESSION_WORD, ""),
                JapaneseUserWord("てすと", "テスト", MozcPos.NOUN, ""),
            ),
            words,
        )
    }

    @Test
    fun parsesMsImeUtf16LeAndShiftJis() {
        val msIme = "!Microsoft IME Dictionary Tool\r\n" +
            "!Version:\r\n" +
            "!Format:WORDLIST\r\n" +
            "とうきょう\t東京\t地名その他\t首都\r\n" +
            "やまだ\t山田\t人名\r\n"
        val utf16LeBom = byteArrayOf(0xFF.toByte(), 0xFE.toByte()) + msIme.toByteArray(Charsets.UTF_16LE)
        assertEquals(Import.MozcDictionary, Import.of(utf16LeBom))
        assertEquals(
            listOf(
                JapaneseUserWord("とうきょう", "東京", 9, "首都"),
                JapaneseUserWord("やまだ", "山田", 5, ""),
            ),
            JapaneseData.parseUserDictText(utf16LeBom),
        )

        val sjis = msIme.toByteArray(Charset.forName("MS932"))
        assertEquals(Import.MozcDictionary, Import.of(sjis))
        assertEquals(
            listOf(
                JapaneseUserWord("とうきょう", "東京", 9, "首都"),
                JapaneseUserWord("やまだ", "山田", 5, ""),
            ),
            JapaneseData.parseUserDictText(sjis),
        )
    }

    @Test
    fun parsesAtokKatakanaReadingsAndKotoeriCsv() {
        val atok = "!!ATOK_TANGO_TEXT_HEADER_1\n" +
            "セブタイプ\tSebType\t固有名詞*\n" +
            "カタカナ\t片仮名\t普通名詞\n"
        val atokBytes = atok.toByteArray(Charsets.UTF_8)
        assertEquals(Import.MozcDictionary, Import.of(atokBytes))
        assertEquals(
            listOf(
                JapaneseUserWord("せぶたいぷ", "SebType", MozcPos.PROPER_NOUN, ""),
                JapaneseUserWord("かたかな", "片仮名", MozcPos.NOUN, ""),
            ),
            JapaneseData.parseUserDictText(atokBytes),
        )

        val kotoeri = "\"りんご\",\"林檎\",\"普通名詞\"\n\"かお\",\"(´・ω・`)\",\"顔文字\"\n"
        val kotoeriBytes = kotoeri.toByteArray(Charsets.UTF_8)
        assertEquals(Import.MozcDictionary, Import.of(kotoeriBytes))
        assertEquals(
            listOf(
                JapaneseUserWord("りんご", "林檎", MozcPos.NOUN, ""),
                JapaneseUserWord("かお", "(´・ω・`)", 15, ""),
            ),
            JapaneseData.parseUserDictText(kotoeriBytes),
        )
    }

    @Test
    fun syncUserWordsFilesWritesMyWordsAndImportedAndRespectsMigrationSafety() {
        val jaDir = tmp.newFolder("japanese")
        val importedDir = tmp.newFolder("ja-dictionaries")

        // Before migration with no PersonalWords on starting=true: leaves ja_my_words.tsv absent so
        // JaStore::migrateFromLegacyMozc() can still migrate legacy entries from .mozc/user_dictionary.db.
        assertFalse(JapaneseData.syncUserWordsFiles(jaDir, emptyList(), importedDir, starting = true))
        assertFalse(File(jaDir, JapaneseData.MY_WORDS).exists())

        // If ja_store wrote mozc_migrated.tsv and ja-dictionaries/ is empty, preserve it.
        val migratedImported = File(jaDir, "${JapaneseData.IMPORTED_DIR}/${JapaneseData.MIGRATED_IMPORTED}").apply {
            parentFile!!.mkdirs()
            writeText("れがしー\t遺産\t名詞\n")
        }
        val words = listOf(
            PersonalWord.japanese("セブタイプ", "SebType", MozcPos.PROPER_NOUN),
            PersonalWord("hello", 250, "en", 0, null),
        )
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, words, importedDir, starting = false))
        assertEquals("せぶたいぷ\tSebType\t固有名詞\n", File(jaDir, JapaneseData.MY_WORDS).readText())
        assertTrue(migratedImported.isFile)

        // Second sync with identical inputs reports unchanged (no unnecessary reload).
        assertFalse(JapaneseData.syncUserWordsFiles(jaDir, words, importedDir, starting = false))

        // Importing a Shift-JIS MS-IME file writes normalized UTF-8 TSV to ja_imported/ and preserves
        // unique entries in mozc_migrated.tsv until ja-dictionaries/ covers them.
        val msIme = "!Microsoft IME Dictionary Tool\r\nとうきょう\t東京\t地名\r\n"
        File(importedDir, "msime.txt").writeBytes(msIme.toByteArray(Charset.forName("MS932")))
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, words, importedDir, starting = false))
        assertEquals("とうきょう\t東京\t地名\n", File(jaDir, "${JapaneseData.IMPORTED_DIR}/msime.txt.tsv").readText())
        assertTrue(migratedImported.isFile)
        assertEquals("れがしー\t遺産\t名詞\n", migratedImported.readText())

        // Once ja-dictionaries/ covers the migrated entry too, duplicate mozc_migrated.tsv is removed.
        File(importedDir, "legacy.txt").writeText("れがしー\t遺産\t名詞\n")
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, words, importedDir, starting = false))
        assertFalse(migratedImported.exists())

        // Deleting all Japanese personal words explicitly (starting=false) empties ja_my_words.tsv.
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, emptyList(), importedDir, starting = false))
        assertEquals("", File(jaDir, JapaneseData.MY_WORDS).readText())
    }

    @Test
    fun learnedTsvWalForgottenAndLegacyFallbackWorkCleanly() {
        val jaDir = tmp.newFolder("ja-sync")
        val legacyDir = tmp.newFolder("legacy-mozc")

        // 1. Before migration: falls back to legacy mozc_learned.txt (filtered by legacy mozc_learned.forgotten)
        // so Sync before first Japanese launch never overwrites the server's record with an empty file.
        File(legacyDir, MozcLearnedSync.FILE).writeText(
            "${JapaneseData.MOZC_LEARNED_HEADER}ふるい\t古い\t1700000100\nあたらしい\t新しい\t1700000500\nあたらしい\t新しい\t1700000600\n",
        )
        File(legacyDir, "mozc_learned.forgotten").writeText("1700000200\n")
        val legacyEntries = JapaneseData.readOwnLearned(jaDir, legacyDir)
        assertEquals(listOf(JaLearnedEntry("あたらしい", "新しい", 2, 1700000600L, false)), legacyEntries)

        // 2. Native ja_learned.tsv + ja_learned.wal merge, tombstone handling, and dual-format export.
        File(jaDir, JapaneseData.MIGRATED_STAMP).writeText("migrated=1\n")
        File(jaDir, JapaneseData.LEARNED).writeText(
            "${JapaneseData.LEARNED_HEADER}かんじ\t漢字\t2\t1700001000\t0\nけす\t消す\t1\t1700001050\t0\n",
        )
        File(jaDir, JapaneseData.LEARNED_WAL).writeText(
            "かんじ\t漢字\t3\t1700001200\t0\nけす\t消す\t0\t1700001300\t1\n",
        )
        val merged = JapaneseData.readOwnLearned(jaDir, legacyDir)
        assertEquals(
            listOf(
                JaLearnedEntry("かんじ", "漢字", 3, 1700001200L, false),
                JaLearnedEntry("けす", "消す", 0, 1700001300L, true),
            ),
            merged,
        )
        // Native TSV keeps the tombstone; v0.3.x mozc_learned.txt omits deleted entries.
        assertEquals(merged, JapaneseData.parseLearnedTsv(JapaneseData.formatLearnedTsv(merged)))
        assertEquals(
            "${JapaneseData.MOZC_LEARNED_HEADER}かんじ\t漢字\t1700001200\n",
            JapaneseData.formatMozcLearnedTxt(merged),
        )

        // 3. After Forget: ja_learned.tsv/.wal are deleted and ja_learned.forgotten is written.
        // Never falls back to legacy .mozc/mozc_learned.txt, and emits empty headers to clear the server.
        File(jaDir, JapaneseData.LEARNED).delete()
        File(jaDir, JapaneseData.LEARNED_WAL).delete()
        File(jaDir, JapaneseData.LEARNED_FORGOTTEN).writeText("1700002000\npeer-1\t1700001500\n")
        val afterForget = JapaneseData.readOwnLearned(jaDir, legacyDir)
        assertEquals(emptyList<JaLearnedEntry>(), afterForget)
        assertEquals(JapaneseData.LEARNED_HEADER, JapaneseData.formatLearnedTsv(afterForget))
        assertEquals(JapaneseData.MOZC_LEARNED_HEADER, JapaneseData.formatMozcLearnedTxt(afterForget))

        // 4. ownIds merges IDs from both native japanese/ and legacy .mozc/.
        MozcLearnedSync.keepOwnId(legacyDir, "old-phone")
        MozcLearnedSync.keepOwnId(jaDir, "new-phone")
        assertEquals(setOf("old-phone", "new-phone"), MozcLearnedSync.ownIds(jaDir, legacyDir))
    }

    @Test
    fun detectsLargeUtf8JapaneseDictionaryCutMidKanjiAt64Kb() {
        // Build >64 KB UTF-8 TSV files where byte 65536 lands after byte 1 or byte 2 of a 3-byte kanji.
        val row = "にほんご\t日本語\t名詞\n"
        val rowBytes = row.toByteArray(Charsets.UTF_8) // 28 bytes (multiple of 4)
        for (padAscii in listOf(0, 1, 2)) {
            val sb = StringBuilder()
            if (padAscii > 0) sb.append("#").append("x".repeat(padAscii)).append("\n")
            while (sb.toString().toByteArray(Charsets.UTF_8).size < 66 * 1024) {
                sb.append(row)
            }
            val bytes = sb.toString().toByteArray(Charsets.UTF_8)
            assertTrue(bytes.size > 65536)
            assertEquals("Failed for padAscii=$padAscii", Import.MozcDictionary, Import.of(bytes))
        }
        // Also verify when 65536 explicitly lands on byte 1 and byte 2 of '日' (E6 97 A5).
        for (cutOffset in listOf(1, 2)) {
            val filler = StringBuilder()
            while (filler.toString().toByteArray(Charsets.UTF_8).size < 65536 - 40) {
                filler.append(row)
            }
            val currentSize = filler.toString().toByteArray(Charsets.UTF_8).size
            val neededBeforeKanji = 65536 - cutOffset - currentSize
            val prefix = "あ\t" // 4 bytes
            val commentPad = neededBeforeKanji - prefix.toByteArray(Charsets.UTF_8).size - 2 // "#...\n"
            filler.append("#").append("a".repeat(commentPad)).append("\n")
            filler.append(prefix).append("日本語\t名詞\n")
            val bytes = filler.toString().toByteArray(Charsets.UTF_8)
            assertEquals(0xE6.toByte(), bytes[65536 - cutOffset])
            assertEquals("Failed for mid-kanji cutOffset=$cutOffset", Import.MozcDictionary, Import.of(bytes))
        }
        assertTrue(rowBytes.isNotEmpty())
    }

    @Test
    fun parsesBomlessUtf16WithEvenNullKanjiAndNoTrailingNewline() {
        // Contains 一 (U+4E00 -> 00 4E) and full-width space (U+3000 -> 00 30), short 1-row without trailing \n.
        val line = "いち\t一　番\t名詞"
        val le = line.toByteArray(Charsets.UTF_16LE)
        val be = line.toByteArray(Charsets.UTF_16BE)
        assertEquals(Import.MozcDictionary, Import.of(le))
        assertEquals(Import.MozcDictionary, Import.of(be))
        assertEquals(listOf(JapaneseUserWord("いち", "一　番", MozcPos.NOUN, "")), JapaneseData.parseUserDictText(le))
        assertEquals(listOf(JapaneseUserWord("いち", "一　番", MozcPos.NOUN, "")), JapaneseData.parseUserDictText(be))
    }

    @Test
    fun backupExportIncludesLegacyMozcOnlyBeforeMigration() {
        val userDir = tmp.newFolder("rime-user")
        val jaDir = tmp.newFolder("ja-backup")
        val mozcDir = tmp.newFolder("mozc-backup")
        val englishDir = tmp.newFolder("en-backup")
        val importedDir = tmp.newFolder("ja-dict-backup")

        val before = Backup.exportFolders(userDir, jaDir, mozcDir, englishDir, importedDir)
        assertTrue("mozc/" in before)
        assertTrue("japanese/" in before)

        File(jaDir, JapaneseData.MIGRATED_STAMP).writeText("migrated=1\n")
        val after = Backup.exportFolders(userDir, jaDir, mozcDir, englishDir, importedDir)
        assertFalse("mozc/" in after)
        assertTrue("japanese/" in after)
    }

    @Test
    fun syncUserWordsPreservesMigratedMyWordsAndUniqueMigratedImportedEntries() {
        val jaDir = tmp.newFolder("ja-migrate-preserve")
        val importedDir = tmp.newFolder("ja-dict-preserve")
        val legacyDir = tmp.newFolder("mozc-preserve")

        // Build minimal protobuf UserDictionaryStorage containing a "SebType sync" dictionary with one entry.
        fun pbBytes(fieldNum: Int, payload: ByteArray): ByteArray {
            val out = java.io.ByteArrayOutputStream()
            out.write((fieldNum shl 3) or 2)
            out.write(payload.size)
            out.write(payload)
            return out.toByteArray()
        }
        fun pbVarint(fieldNum: Int, value: Int): ByteArray = byteArrayOf(((fieldNum shl 3) or 0).toByte(), value.toByte())
        val entryPb = pbBytes(1, "しんく".toByteArray()) + pbBytes(2, "同期語".toByteArray()) + pbVarint(5, MozcPos.PROPER_NOUN)
        val dictPb = pbBytes(3, "SebType sync".toByteArray()) + pbBytes(4, entryPb)
        val storagePb = pbBytes(2, dictPb)
        File(legacyDir, "user_dictionary.db").writeBytes(storagePb)

        // 1. Pending migration with empty PersonalWords and starting=false (e.g. right after Backup restore):
        // must NOT create an empty ja_my_words.tsv that would block JaStore migration.
        assertFalse(JapaneseData.syncUserWordsFiles(jaDir, emptyList(), importedDir, starting = false, legacyMozcDir = legacyDir))
        assertFalse(File(jaDir, JapaneseData.MY_WORDS).exists())

        // 2. Pending migration with non-empty PersonalWords: merges legacy "SebType sync" entry instead of clobbering it.
        val phoneWords = listOf(PersonalWord.japanese("すまほ", "スマホ語", MozcPos.NOUN))
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, phoneWords, importedDir, starting = false, legacyMozcDir = legacyDir))
        val myText = File(jaDir, JapaneseData.MY_WORDS).readText()
        assertTrue("すまほ\tスマホ語\t名詞" in myText)
        assertTrue("しんく\t同期語\t固有名詞" in myText)

        // 3. After migration completes, deleting the phone word keeps the migrated sync word intact.
        File(jaDir, JapaneseData.MIGRATED_STAMP).writeText("migrated=1\n")
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, emptyList(), importedDir, starting = false, legacyMozcDir = legacyDir))
        assertEquals("しんく\t同期語\t固有名詞\n", File(jaDir, JapaneseData.MY_WORDS).readText())

        // 4. mozc_migrated.tsv keeps unique entries even when ja-dictionaries/ has other files, while dropping duplicates.
        val migratedImported = File(jaDir, "${JapaneseData.IMPORTED_DIR}/${JapaneseData.MIGRATED_IMPORTED}").apply {
            parentFile!!.mkdirs()
            writeText("とうきょう\t東京\t地名\nどくじ\t独自語\t固有名詞\n")
        }
        File(importedDir, "msime.txt").writeText("とうきょう\t東京\t地名\n")
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, emptyList(), importedDir, starting = false, legacyMozcDir = legacyDir))
        assertEquals("どくじ\t独自語\t固有名詞\n", migratedImported.readText())
        assertEquals("とうきょう\t東京\t地名\n", File(jaDir, "${JapaneseData.IMPORTED_DIR}/msime.txt.tsv").readText())
    }

    @Test
    fun partialMigrationWithForgottenOnlyStillFallsBackToLegacyLearned() {
        val jaDir = tmp.newFolder("ja-partial")
        val legacyDir = tmp.newFolder("mozc-partial")
        // Interrupted migration left ja_learned.forgotten without ja_migrated.stamp or ja_learned.tsv.
        File(jaDir, JapaneseData.LEARNED_FORGOTTEN).writeText("1700000200\n")
        File(legacyDir, MozcLearnedSync.FILE).writeText(
            "${JapaneseData.MOZC_LEARNED_HEADER}ふるい\t古い\t1700000100\nのこる\t残る\t1700000500\n",
        )
        val entries = JapaneseData.readOwnLearned(jaDir, legacyDir)
        assertEquals(listOf(JaLearnedEntry("のこる", "残る", 1, 1700000500L, false)), entries)
    }
}
