package dev.sebb.sebtype

import dev.sebb.sebtype.core.NativeCore
import org.junit.Assert.assertEquals
import org.junit.Test

class AppScopeTest {
    @Test
    fun trustedPackageNameInNormalTextFieldSetsNamedScope() {
        assertEquals(
            "com.example.chat" to true,
            resolveAppScope("com.example.chat", NativeCore.FIELD_TEXT, incognito = false, learningAllowed = true),
        )
    }

    @Test
    fun blankNullPasswordIncognitoOrNonLearningClearsScope() {
        assertEquals("" to false, resolveAppScope(null, NativeCore.FIELD_TEXT, incognito = false, learningAllowed = true))
        assertEquals("" to false, resolveAppScope("", NativeCore.FIELD_TEXT, incognito = false, learningAllowed = true))
        assertEquals("" to false, resolveAppScope("   ", NativeCore.FIELD_TEXT, incognito = false, learningAllowed = true))
        assertEquals("" to false, resolveAppScope("com.example.chat", NativeCore.FIELD_PASSWORD, incognito = false, learningAllowed = true))
        assertEquals("" to false, resolveAppScope("com.example.chat", NativeCore.FIELD_PLAIN, incognito = false, learningAllowed = true))
        assertEquals("" to false, resolveAppScope("com.example.chat", NativeCore.FIELD_TEXT, incognito = true, learningAllowed = true))
        assertEquals("" to false, resolveAppScope("com.example.chat", NativeCore.FIELD_TEXT, incognito = false, learningAllowed = false))
    }
}
