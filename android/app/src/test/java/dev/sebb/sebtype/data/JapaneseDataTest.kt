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

        // Importing a Shift-JIS MS-IME file writes normalized UTF-8 TSV to ja_imported/ and drops duplicate mozc_migrated.tsv.
        val msIme = "!Microsoft IME Dictionary Tool\r\nとうきょう\t東京\t地名\r\n"
        File(importedDir, "msime.txt").writeBytes(msIme.toByteArray(Charset.forName("MS932")))
        assertTrue(JapaneseData.syncUserWordsFiles(jaDir, words, importedDir, starting = false))
        assertEquals("とうきょう\t東京\t地名\n", File(jaDir, "${JapaneseData.IMPORTED_DIR}/msime.txt.tsv").readText())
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
}
