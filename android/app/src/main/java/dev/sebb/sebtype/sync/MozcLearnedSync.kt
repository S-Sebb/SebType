package dev.sebb.sebtype.sync

import dev.sebb.sebtype.core.NativeClient
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream

/**
 * Thin Kotlin shim over Rust `sebtype-client` (`NativeClient`) for Japanese learned-conversion sync
 * IDs, bounded HTTP stream reading, and keyboard-hidden engine replay (#409, #923 Phase 3A).
 */
object MozcLearnedSync {
    const val FILE = "mozc_learned.txt"
    const val DIR = "mozc_learned"
    const val MAX_BYTES = 1L shl 20
    const val OWN = "mozc_learned.own"

    fun ownIds(dir: File): Set<String> = NativeClient.syncOwnLearnedIds(arrayOf(dir.path)).toSet()

    fun ownIds(vararg dirs: File): Set<String> =
        NativeClient.syncOwnLearnedIds(Array(dirs.size) { dirs[it].path }).toCollection(LinkedHashSet())

    fun keepOwnId(dir: File, id: String) {
        if (!NativeClient.syncKeepOwnLearnedId(dir.path, id)) throw IOException("can't save $OWN")
    }

    fun uploadAll(files: Map<String, ByteArray>, put: (String, ByteArray) -> Unit) {
        for ((name, bytes) in files) {
            try {
                put(name, bytes)
            } catch (e: SyncHttpError) {
                if (name != FILE || e.code != 404) throw e
            }
        }
    }

    /** All of [input], or null past [max] bytes, read no further: a server can send more than its list said. */
    fun readAtMost(input: InputStream, max: Long = MAX_BYTES): ByteArray? {
        if (max < 0) return null
        val out = ByteArrayOutputStream()
        val buffer = ByteArray(8192)
        while (true) {
            val remaining = max - out.size()
            val toRead = if (remaining >= buffer.size) buffer.size else (remaining + 1).toInt()
            val n = input.read(buffer, 0, toRead)
            if (n < 0) return out.toByteArray()
            out.write(buffer, 0, n)
            if (out.size() > max) return null
        }
    }

    class Replay(private val flag: Lazy<File>, private val post: (() -> Unit) -> Unit, private val stop: () -> Unit) {
        private var keyboardShown = false

        fun mark() {
            val flag = flag.value
            flag.parentFile!!.mkdirs()
            if (!flag.exists() && !flag.createNewFile()) throw IOException("can't keep the restart for later")
        }

        fun shown(on: Boolean) = post {
            keyboardShown = on
            restartIfPending()
        }

        fun arrange() = post { restartIfPending() }

        private fun restartIfPending() {
            if (keyboardShown || !flag.value.exists()) return
            flag.value.delete()
            stop()
        }
    }
}
