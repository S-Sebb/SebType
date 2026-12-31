package dev.sebb.sebtype

import dev.sebb.sebtype.core.NativeCore.CHINESE
import dev.sebb.sebtype.core.NativeCore.ENGLISH
import dev.sebb.sebtype.core.NativeCore.JAPANESE
import dev.sebb.sebtype.core.NativeCore.WUBI
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DeferredContextStateTest {
    @Test
    fun staleFieldCallbackCannotClearNextFieldsNeedsContext() {
        val state = DeferredContextState()

        val fieldAEpoch = state.enter(newSession = 1, lang = CHINESE, nonPad = true, toEngine = true)
        assertTrue(state.needs(activeSession = 1, lang = CHINESE))

        // Quick switch to Field B (session 2) before Field A's async engine callback returns.
        state.reset(newSession = 2)
        val fieldBEpoch = state.enter(newSession = 2, lang = CHINESE, nonPad = true, toEngine = true)
        assertTrue(state.needs(activeSession = 2, lang = CHINESE))

        // Stale Field A callback must be rejected and leave Field B's flag intact.
        assertFalse(state.markDelivered(callbackSession = 1, callbackEpoch = fieldAEpoch, targetLang = CHINESE, currentLang = CHINESE))
        assertTrue(state.needs(activeSession = 2, lang = CHINESE))

        // Field B's own callback clears its flag cleanly.
        assertTrue(state.markDelivered(callbackSession = 2, callbackEpoch = fieldBEpoch, targetLang = CHINESE, currentLang = CHINESE))
        assertFalse(state.needs(activeSession = 2, lang = CHINESE))
    }

    @Test
    fun staleSameSessionLanguageSwitchCallbackIsRejected() {
        val state = DeferredContextState()

        val firstChineseEpoch = state.enter(newSession = 7, lang = CHINESE, nonPad = true, toEngine = true)
        state.enter(newSession = 7, lang = WUBI, nonPad = true, toEngine = true)
        val secondChineseEpoch = state.enter(newSession = 7, lang = CHINESE, nonPad = true, toEngine = true)

        assertFalse(state.markDelivered(callbackSession = 7, callbackEpoch = firstChineseEpoch, targetLang = CHINESE, currentLang = CHINESE))
        assertTrue(state.needs(activeSession = 7, lang = CHINESE))

        assertTrue(state.markDelivered(callbackSession = 7, callbackEpoch = secondChineseEpoch, targetLang = CHINESE, currentLang = CHINESE))
        assertFalse(state.needs(activeSession = 7, lang = CHINESE))
    }

    @Test
    fun japaneseClearMissedAndSessionResetTransitions() {
        val state = DeferredContextState()

        val epoch = state.enter(newSession = 3, lang = JAPANESE, nonPad = true, toEngine = true)
        assertTrue(state.needs(activeSession = 3, lang = JAPANESE))
        assertFalse(state.needs(activeSession = 4, lang = JAPANESE))

        // Mismatched current language does not clear Japanese flag.
        assertFalse(state.markDelivered(callbackSession = 3, callbackEpoch = epoch, targetLang = JAPANESE, currentLang = ENGLISH))
        assertTrue(state.needs(activeSession = 3, lang = JAPANESE))

        // Successful Japanese delivery clears the flag so follow-up keys avoid redundant setContext IPCs.
        assertTrue(state.markDelivered(callbackSession = 3, callbackEpoch = epoch, targetLang = JAPANESE, currentLang = JAPANESE))
        assertFalse(state.needs(activeSession = 3, lang = JAPANESE))
        assertFalse(state.consumeBeforeKey(activeSession = 3, lang = JAPANESE))

        // Reset on onFinishInput/onStartInput clears flags and invalidates older epochs.
        val nextEpoch = state.enter(newSession = 4, lang = WUBI, nonPad = true, toEngine = false)
        assertTrue(state.needs(activeSession = 4, lang = WUBI))
        state.reset(newSession = 5)
        assertFalse(state.needs(activeSession = 5, lang = WUBI))
        assertFalse(state.markDelivered(callbackSession = 4, callbackEpoch = nextEpoch, targetLang = WUBI, currentLang = WUBI))
    }

    @Test
    fun consumeBeforeKeyConsumesOnceAndRespectsPadFields() {
        val state = DeferredContextState()

        // Number/phone pads never request deferred CJK context.
        state.enter(newSession = 10, lang = CHINESE, nonPad = false, toEngine = false)
        assertFalse(state.needs(activeSession = 10, lang = CHINESE))
        state.enter(newSession = 10, lang = JAPANESE, nonPad = false, toEngine = false)
        assertFalse(state.needs(activeSession = 10, lang = JAPANESE))

        // Non-pad Wubi while engine is still preparing keeps flag set and consumes once before key.
        state.enter(newSession = 11, lang = WUBI, nonPad = true, toEngine = false)
        assertTrue(state.needs(activeSession = 11, lang = WUBI))
        assertFalse(state.consumeBeforeKey(activeSession = 10, lang = WUBI))
        assertTrue(state.consumeBeforeKey(activeSession = 11, lang = WUBI))
        assertFalse(state.consumeBeforeKey(activeSession = 11, lang = WUBI))
    }
}
