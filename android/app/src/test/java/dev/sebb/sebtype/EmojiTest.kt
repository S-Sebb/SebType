package dev.sebb.sebtype

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class EmojiTest {
    private fun item(text: String, name: String, vararg keywords: String) =
        Emoji.Item(text, arrayOf(name, name, name), emptyList(), keywords.toList(), face = false)

    /** Today's order: a name or keyword that is the search, then one that starts with it, then one containing it; any language. */
    @Test
    fun searchRanksAsToday() {
        val cat = item("🐈", "cat", "pet")
        val catFace = item("🐱", "cat face", "cat")
        val scatter = item("🫨", "shaking face", "scatter")
        val heart = Emoji.Item("❤️", arrayOf("red heart", "红心", "赤いハート"), emptyList(), listOf("爱"), face = false)
        val all = listOf(scatter, catFace, cat, heart)
        assertEquals(listOf(catFace, cat, scatter), Emoji.search(all, "Cat"))
        assertEquals(listOf(heart), Emoji.search(all, "红心"))
        assertEquals(listOf(heart), Emoji.search(all, "爱"))
        assertEquals(emptyList<Emoji.Item>(), Emoji.search(all, "dog"))
    }

    @Test
    fun lookupWordPreservesAsciiFacesAndFaceFallback() {
        val lines = sequenceOf(
            "# Smileys & Emotion",
            "🐈\tcat\t猫\t猫",
            "🐱\tcat face\t猫脸\t猫の顔",
            "🫥\tdotted\t虚线\t点線",
            "😵\tdizzy\t晕\tめまい",
            "# ASCII",
            "<3\theart\t爱心\tハート",
            ";)\twink\t眨眼\tウインク",
            ":(\tsad face\t伤心\t悲しい",
            "¯\\_(ツ)_/¯\tshrug\t耸肩\t肩をすくめる",
            "(@_@)\tdizzy\t晕\t目が回る",
        )
        Emoji.parseByName(lines).use { names ->
            val checked = mutableListOf<String>()
            val supports: (String) -> Boolean = { glyph ->
                checked += glyph
                glyph != "🐈" && glyph != "😵" && glyph != "🫥"
            }

            // ASCII faces are included and bypass hasGlyph checks.
            assertEquals("<3", Emoji.lookupWord(names, "Heart", supports))
            assertEquals(";)", Emoji.lookupWord(names, "wink", supports))
            assertEquals(":(", Emoji.lookupWord(names, "sad", supports))
            assertEquals("¯\\_(ツ)_/¯", Emoji.lookupWord(names, "shrug", supports))
            assertEquals(emptyList<String>(), checked)

            // Exact Unicode match failing hasGlyph falls back to "$word face".
            assertEquals("🐱", Emoji.lookupWord(names, "cat", supports))
            // Exact Unicode match failing hasGlyph falls back to ASCII face sharing the same name.
            assertEquals("(@_@)", Emoji.lookupWord(names, "dizzy", supports))
            // Unsupported Unicode with no fallback returns null.
            assertNull(Emoji.lookupWord(names, "dotted", supports))
        }
    }
}
