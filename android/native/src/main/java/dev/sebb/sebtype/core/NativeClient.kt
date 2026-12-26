package dev.sebb.sebtype.core

/**
 * Thin Kotlin HTTP transport callback invoked synchronously by Rust `sebtype-client` via JNI
 * (`NativeClient`) so Android honors system proxy, TLS, and `NetworkSecurityConfig` without
 * bundling curl/native-tls in `libsebtype.so` (#923 Phase 3A).
 *
 * Wire format of the returned `ByteArray`:
 * - `[0, statusHi, statusLo, ...body]`: HTTP response with status code and body bytes
 * - `[1, ...utf8Message]`: TLS error (`SSLException`)
 * - `[2, ...utf8Message]`: network / I/O error
 * - `[3]`: response body exceeded `maxResponseBytes` (when `maxResponseBytes >= 0`)
 */
interface NativeHttpTransport {
    fun request(method: String, path: String, body: ByteArray?, maxResponseBytes: Long): ByteArray

    companion object {
        const val KIND_OK: Byte = 0
        const val KIND_TLS: Byte = 1
        const val KIND_IO: Byte = 2
        const val KIND_TOO_LARGE: Byte = 3

        fun ok(status: Int, body: ByteArray): ByteArray {
            val out = ByteArray(3 + body.size)
            out[0] = KIND_OK
            out[1] = ((status ushr 8) and 0xFF).toByte()
            out[2] = (status and 0xFF).toByte()
            System.arraycopy(body, 0, out, 3, body.size)
            return out
        }

        fun tlsError(message: String): ByteArray = encodeError(KIND_TLS, message)
        fun ioError(message: String): ByteArray = encodeError(KIND_IO, message)
        fun tooLarge(): ByteArray = byteArrayOf(KIND_TOO_LARGE)

        private fun encodeError(kind: Byte, message: String): ByteArray {
            val msg = message.toByteArray(Charsets.UTF_8)
            val out = ByteArray(1 + msg.size)
            out[0] = kind
            System.arraycopy(msg, 0, out, 1, msg.size)
            return out
        }
    }
}

/**
 * Coarse-grained JNI bridge into pure-Rust `sebtype-client` (bundled in `libsebtype.so`, #923 Phase 3A):
 * sync wire protocol & 3-way merges, Rime/LevelDB/Snappy migration & word-list conversion, Japanese
 * user dictionary & POS parsing, file import detection, personal dictionary JSON/diffing, and GitHub
 * release/notes parsing.
 *
 * Keeps zero Android framework references in its static initializer so host JVM unit tests can load
 * a host-compiled `libsebtype.so` directly, and registers only its own natives in [initNativeClient]
 * (DAG-ordered `<clinit>`, zero cycle with `NativeCore` or `NativeIme`).
 */
object NativeClient {
    init {
        NativeLib.ensureLoaded()
        check(initNativeClient()) { "Failed to register NativeClient JNI methods" }
    }

    /** Ensures `libsebtype.so` and `NativeClient` JNI registrations are initialized eagerly. */
    fun ensureLoaded() {}

    @JvmStatic private external fun initNativeClient(): Boolean

    // --- Sync protocol & helpers ---

    @JvmStatic external fun normalizeServer(text: String): String?
    @JvmStatic external fun sha256Hex(bytes: ByteArray): String
    @JvmStatic external fun syncCheck(transport: NativeHttpTransport): Int
    @JvmStatic external fun syncListFiles(transport: NativeHttpTransport): ByteArray
    @JvmStatic external fun syncDownload(transport: NativeHttpTransport, device: String, name: String, maxBytes: Long): ByteArray
    @JvmStatic external fun syncUpload(transport: NativeHttpTransport, device: String, name: String, body: ByteArray): Int
    @JvmStatic external fun syncUploadCrashReport(transport: NativeHttpTransport, name: String, body: ByteArray): Int
    @JvmStatic external fun syncDeleteAll(transport: NativeHttpTransport): Int
    @JvmStatic external fun syncAndroidPull(
        transport: NativeHttpTransport,
        userDir: String,
        jaDir: String,
        legacyMozcDir: String,
        ownZhSyncFile: String,
    ): ByteArray
    @JvmStatic external fun syncAndroidPush(
        transport: NativeHttpTransport,
        ownId: String,
        remoteFilesJson: String,
        userDir: String,
        jaDir: String,
        legacyMozcDir: String,
        packedDictSnapshots: ByteArray,
    ): Int
    @JvmStatic external fun syncOwnLearnedIds(dirs: Array<String>): Array<String>
    @JvmStatic external fun syncKeepOwnLearnedId(dir: String, id: String): Boolean
    @JvmStatic external fun syncDropOldChineseCopies(ownPath: String, syncDir: String): Boolean
    @JvmStatic external fun syncWriteFileAtomic(path: String, bytes: ByteArray): Boolean

    // --- 3-way word sync (Mozc & Chinese My words) ---

    @JvmStatic external fun wordSyncParse(bytes: ByteArray): String
    @JvmStatic external fun wordSyncFormat(entriesJson: String): ByteArray
    @JvmStatic external fun wordSyncStamp(ownJson: String?, wordsJson: String, nowMs: Long): String
    @JvmStatic external fun wordSyncMerge(ownJson: String, newBytes: ByteArray, oldBytes: ByteArray?): String
    @JvmStatic external fun wordSyncStampAndSave(ownPath: String, wordsJson: String?, nowMs: Long): ByteArray?
    @JvmStatic external fun wordSyncMergeAndDiff(
        ownPath: String,
        haveJson: String?,
        newBytes: ByteArray,
        oldBytes: ByteArray?,
        nowMs: Long,
    ): ByteArray?

    // --- Personal words & import detection ---

    @JvmStatic external fun personalWordsParseJson(text: String): String?
    @JvmStatic external fun personalWordsOtherFile(wordsJson: String): ByteArray
    @JvmStatic external fun personalWordsDiffNew(newBytes: ByteArray, oldBytes: ByteArray?, ownJson: String): String
    @JvmStatic external fun detectImport(bytes: ByteArray, fallbackJaHead: String?): String?

    // --- Chinese / Rime migration, LevelDB, Snappy, fuzzy, INI ---

    @JvmStatic external fun rimeMigrateUserDir(userDir: String, legacySharedDir: String?, nowSec: Long): String
    @JvmStatic external fun rimeEnsureInstallationId(userDir: String): String?
    @JvmStatic external fun rimeReadInstallationId(userDir: String): String?
    @JvmStatic external fun rimeParseLegacyCustomPhrases(text: String): String?
    @JvmStatic external fun rimeParseMyWordsTsv(text: String): String
    @JvmStatic external fun rimeFormatMyWords(wordsJson: String): String
    @JvmStatic external fun rimeParseYamlColumns(headerLines: Array<String>): Array<String>?
    @JvmStatic external fun rimeConvertWordList(text: String): String
    @JvmStatic external fun rimeParseEntry(code: String, text: String, meta: String, nowSec: Long): String?
    @JvmStatic external fun rimeParseUserdbText(content: String, nowSec: Long): String
    @JvmStatic external fun rimeParseLearnedTsv(content: String): String
    @JvmStatic external fun rimeFormatLearnedTsv(entriesJson: String): String
    @JvmStatic external fun rimeFormatUserdbSnapshot(entriesJson: String): String
    @JvmStatic external fun rimeMergeLearnedEntries(
        existingJson: String,
        incomingJson: String,
        overwriteExisting: Boolean,
        nowSec: Long,
    ): String
    @JvmStatic external fun rimeParseWubiLearnedTsv(content: String): String
    @JvmStatic external fun rimeFormatWubiLearnedTsv(entriesJson: String): String
    @JvmStatic external fun rimeNormalizePinyin(text: String): String
    @JvmStatic external fun rimeIsValidWord(word: String, pinyin: String): Boolean
    @JvmStatic external fun rimeParseFuzzyNames(names: String): Int
    @JvmStatic external fun rimeFormatFuzzyNames(mask: Int, uppercase: Boolean): String
    @JvmStatic external fun rimeParseFuzzyFromYaml(yaml: String): Int
    @JvmStatic external fun rimeResolveMigratedFuzzy(userDir: String, confFuzzy: String?, prefFuzzy: String): Int
    @JvmStatic external fun confIniValue(ini: String, section: String, key: String): String?
    @JvmStatic external fun leveldbReadDb(dbDir: String): String
    @JvmStatic external fun leveldbSnappyUncompress(src: ByteArray): ByteArray?
    @JvmStatic external fun leveldbCrc32c(data: ByteArray, offset: Int, length: Int): Int
    @JvmStatic external fun leveldbMaskCrc(crc: Int): Int

    // --- Japanese data & POS ---

    @JvmStatic external fun jaPosOf(name: String): Int
    @JvmStatic external fun jaPosName(pos: Int): String
    @JvmStatic external fun jaKatakanaToHiragana(s: String): String
    @JvmStatic external fun jaTrimIncompleteUtf8Tail(raw: ByteArray, start: Int): Int
    @JvmStatic external fun jaDecodeUserDictUnicode(raw: ByteArray, truncated: Boolean): String?
    @JvmStatic external fun jaParseCsvLine(line: String): Array<String>
    @JvmStatic external fun jaParseUserDictText(text: String): String
    @JvmStatic external fun jaFormatUserWordsTsv(wordsJson: String): String
    @JvmStatic external fun jaParseMozcUserDictionaryDb(bytes: ByteArray): String
    @JvmStatic external fun jaSyncUserWordsFiles(
        jaDir: String,
        personalJaWordsJson: String,
        importedNames: Array<String>,
        importedTexts: Array<String>,
        starting: Boolean,
        legacyMozcDir: String?,
    ): Int
    @JvmStatic external fun jaParseLearnedTsv(text: String): String
    @JvmStatic external fun jaParseMozcLearnedTxt(text: String): String
    @JvmStatic external fun jaFormatLearnedTsv(entriesJson: String): String
    @JvmStatic external fun jaFormatMozcLearnedTxt(entriesJson: String): String
    @JvmStatic external fun jaParseForgotten(text: String): String
    @JvmStatic external fun jaReadOwnLearned(jaDir: String, legacyMozcDir: String?): String

    // --- GitHub updates & release notes ---

    @JvmStatic external fun updateNewerAndroid(version: String, versionName: String): Boolean
    @JvmStatic external fun updateParseAndroidRelease(json: String, versionName: String): String?
    @JvmStatic external fun updateParseNotes(markdown: String): String
    @JvmStatic external fun updateParseReleasesPage(json: String): String
}
