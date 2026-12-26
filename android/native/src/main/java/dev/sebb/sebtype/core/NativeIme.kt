package dev.sebb.sebtype.core

/**
 * Coarse-grained JNI bridge into pure-Rust `sebtype-ime-core` (bundled in `libsebtype.so`, #923 Phase 4A):
 * layout JSON parsing, key/face/panel geometry, touch hit-testing, `FieldKind` bitmask classification,
 * auto-capitalisation rules, `Keys` / `EngineText` / `WaitingKeys` / `NineKeyMultiTap` state machines,
 * and `Emoji` catalog/lookup/search/recents.
 *
 * Keeps zero Android framework references in its static initializer so host JVM unit tests can load
 * a host-compiled `libsebtype.so` directly.
 */
object NativeIme {
    init {
        NativeLib.ensureLoaded()
        check(initNativeIme()) { "Failed to register NativeIme JNI methods" }
    }

    @JvmStatic private external fun initNativeIme(): Boolean

    // --- Layout parsing, geometry & hit-testing ---

    @JvmStatic external fun parseLayout(name: String, json: String, lang: String, fullWidth: Boolean): ByteArray?

    @JvmStatic external fun layoutGeometry(
        rowHeights: FloatArray,
        rowKeyCounts: IntArray,
        keyCodes: IntArray,
        keyWidths: FloatArray,
        width: Float,
        rowHeight: Float,
        density: Float,
        heightScale: Float,
        split: Boolean,
        px: Float,
    ): FloatArray

    @JvmStatic external fun keyTextScale(heightScale: Float, keyWidthDp: Float): Float
    @JvmStatic external fun rowsHeight(rowHeights: FloatArray): Float
    @JvmStatic external fun keysHeight(rowHeights: FloatArray, rowHeight: Float, density: Float): Float
    @JvmStatic external fun pageRowHeight(rowHeights: FloatArray, fillRows: Float, rowHeight: Float): Float
    @JvmStatic external fun keyFace(left: Float, top: Float, right: Float, bottom: Float, density: Float, textScale: Float): FloatArray
    @JvmStatic external fun keycapRoom(keyWidth: Float, density: Float, textScale: Float, keyPx: Float): Float
    @JvmStatic external fun letterFittedSize(widest: Float, size: Float, room: Float): Float
    @JvmStatic external fun keyAt(boxes: FloatArray, x: Float, y: Float, height: Float): Int
    @JvmStatic external fun slides(
        fromCode: Int,
        left: Float,
        top: Float,
        right: Float,
        bottom: Float,
        toCode: Int,
        x: Float,
        y: Float,
        hysteresis: Float,
    ): Boolean
    @JvmStatic external fun slidTo(
        codes: IntArray,
        boxes: FloatArray,
        from: Int,
        x: Float,
        y: Float,
        height: Float,
        hysteresis: Float,
    ): Int
    @JvmStatic external fun panelCells(
        count: Int,
        left: Float,
        top: Float,
        right: Float,
        bottom: Float,
        width: Float,
        rowHeight: Float,
        density: Float,
        px: Float,
        nineKey: Boolean,
        offX: Float,
        offY: Float,
    ): FloatArray
    @JvmStatic external fun listRow(
        rows: FloatArray,
        gLeft: Float,
        gTop: Float,
        gRight: Float,
        gBottom: Float,
        x: Float,
        y: Float,
        slop: Float,
    ): Int
    @JvmStatic external fun globePick(shown: IntArray, index: Int): Int
    @JvmStatic external fun rollAction(code: Int, listOpen: Boolean): Int

    // --- Field classification ---

    @JvmStatic external fun classifyField(inputType: Int, imeOptions: Int, hasActionLabel: Boolean): Long
    @JvmStatic external fun capsFlags(inputType: Int): Int

    // --- Pure Editor text rules ---

    @JvmStatic external fun shouldCapitalise(text: String, capsFlags: Int, offset: Int, atStart: Boolean): Boolean
    @JvmStatic external fun isNonSentencePeriod(text: String, dotIndex: Int, atStart: Boolean): Boolean
    @JvmStatic external fun isOnlyCapsPrefix(text: String): Boolean

    // --- Keys & EngineText ---

    @JvmStatic external fun keysCreate(): Long
    @JvmStatic external fun keysAsk(handle: Long): Int
    @JvmStatic external fun keysFresh(handle: Long, asked: Int): Boolean
    @JvmStatic external fun keysPush(handle: Long): Long
    @JvmStatic external fun keysDone(handle: Long, id: Long)
    @JvmStatic external fun keysReread(handle: Long): LongArray
    @JvmStatic external fun keysForget(handle: Long)
    @JvmStatic external fun keysDestroy(handle: Long)

    @JvmStatic external fun engineTextCreate(): Long
    @JvmStatic external fun engineTextRead(handle: Long, text: String)
    @JvmStatic external fun engineTextEnter(handle: Long, text: String)
    @JvmStatic external fun engineTextRecord(
        handle: Long,
        recompose: Boolean,
        composeBefore: Int,
        deleteBefore: Int,
        commit: String,
        preedit: String,
    )
    @JvmStatic external fun engineTextTyped(handle: Long, text: String?)
    @JvmStatic external fun engineTextPreedit(handle: Long): String
    @JvmStatic external fun engineTextGet(handle: Long): String
    @JvmStatic external fun engineTextShouldCapitalise(handle: Long, capsFlags: Int): Boolean
    @JvmStatic external fun engineTextDestroy(handle: Long)

    // --- WaitingKeys, language/shift rules & 9-key multi-tap ---

    @JvmStatic external fun withoutEnglishShift(text: String, userShift: Int): String
    @JvmStatic external fun englishLetter(text: String, userShift: Int, fieldCapital: Boolean): String
    @JvmStatic external fun endTyping(lang: Int, composing: Boolean, undo: Boolean): Int
    @JvmStatic external fun globeTarget(order: IntArray, lang: Int, quick: Boolean, last: Int): Int
    @JvmStatic external fun lastOther(from: Int, to: Int, last: Int): Int
    @JvmStatic external fun onLanguage(lang: Int, order: IntArray): Int

    @JvmStatic external fun waitingCreate(): Long
    @JvmStatic external fun waitingIdle(handle: Long): Boolean
    @JvmStatic external fun waitingHasKeys(handle: Long): Boolean
    @JvmStatic external fun waitingHasComposing(handle: Long): Boolean
    @JvmStatic external fun waitingReading(handle: Long): String
    @JvmStatic external fun waitingHold(
        handle: Long,
        code: Int,
        text: String,
        x: Int,
        y: Int,
        userShift: Int,
        timeMs: Long,
        alternate: Boolean,
        chineseStarting: Boolean,
    ): Boolean
    @JvmStatic external fun waitingEnqueueAction(handle: Long, id: Long): Boolean
    @JvmStatic external fun waitingEnqueueSwitch(handle: Long, id: Long): Long
    @JvmStatic external fun waitingBeginSwitchFinish(handle: Long, startedGen: Long): Boolean
    @JvmStatic external fun waitingEndSwitchEdit(handle: Long)
    @JvmStatic external fun waitingCancel(handle: Long)
    @JvmStatic external fun waitingDrainStep(handle: Long, ready: Boolean): ByteArray
    @JvmStatic external fun waitingEndFeedStep(handle: Long)
    @JvmStatic external fun waitingDestroy(handle: Long)

    @JvmStatic external fun multiTapCreate(timeoutMs: Long): Long
    @JvmStatic external fun multiTapTap(
        handle: Long,
        digit: Int,
        upper: Boolean,
        nowMs: Long,
        includeDigit: Boolean,
        targetId: Long,
    ): String?
    @JvmStatic external fun multiTapReset(handle: Long)
    @JvmStatic external fun multiTapDestroy(handle: Long)

    // --- Emoji catalog, word lookup, search & recents ---

    @JvmStatic external fun emojiLoadByName(content: String)
    @JvmStatic external fun emojiByNameLoaded(): Boolean
    @JvmStatic external fun emojiWordCandidates(word: String): Array<String>?
    @JvmStatic external fun emojiParseByNameHandle(content: String): Long
    @JvmStatic external fun emojiHandleWordCandidates(handle: Long, word: String): Array<String>
    @JvmStatic external fun emojiIndexDestroy(handle: Long)
    @JvmStatic external fun emojiLoadCatalog(content: String): ByteArray
    @JvmStatic external fun emojiSetGlyphSupport(mask: BooleanArray)
    @JvmStatic external fun emojiTrimCatalog()
    @JvmStatic external fun emojiSearch(query: String): IntArray
    @JvmStatic external fun emojiSearchDirect(packedKeys: ByteArray, query: String): IntArray
    @JvmStatic external fun emojiUpdateRecents(existingRaw: String, emoji: String, max: Int): String
}
