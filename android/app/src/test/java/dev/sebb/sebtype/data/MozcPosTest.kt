package dev.sebb.sebtype.data

import dev.sebb.sebtype.core.MozcWordSync
import org.junit.Assert.assertEquals
import org.junit.Test

class MozcPosTest {
    /** Every part of speech survives the sync's file, 抑制単語 too: otherwise a PC's word comes back as a noun edit. */
    @Test
    fun everyPartOfSpeechRoundTrips() {
        for (pos in MozcWordSync.POS.indices) assertEquals(pos, MozcPos.of(MozcPos.name(pos)))
        assertEquals(MozcPos.SUPPRESSION_WORD, MozcPos.of("抑制単語"))
        assertEquals(MozcPos.SUPPRESSION_WORD, MozcPos.of("44"))
        assertEquals(MozcPos.PROPER_NOUN, MozcPos.of("PROPER_NOUN"))
        assertEquals(MozcPos.NOUN, MozcPos.of("普通名詞"))
        assertEquals(MozcPos.NOUN, MozcPos.of("unknown-pos"))
    }
}
