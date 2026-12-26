package dev.sebb.sebtype.core

import java.io.File
import java.io.IOException

/**
 * Thin Kotlin wrapper over Rust `sebtype-client` (`NativeClient`) for 中文's My words sync (#272, #923 Phase 3A).
 */
object ChineseWordSync {
    const val FILE = "zh_my_words.userdb.txt"

    private fun entry(word: Pair<String, String>) = MozcWordSync.Entry(word.first, word.second, MozcWordSync.NOUN)

    fun ownEntries(own: File, words: List<Pair<String, String>>?, now: Long = System.currentTimeMillis()): MutableMap<Pair<String, String>, MozcWordSync.Entry> {
        val before = own.takeIf { it.isFile }?.readBytes()?.let(MozcWordSync::parse)
        val entries = if (words == null) HashMap(before.orEmpty()) else MozcWordSync.stamp(before, words.map(::entry), now)
        return entries.also { save(own, it) }
    }

    private fun save(own: File, entries: Map<Pair<String, String>, MozcWordSync.Entry>) = replace(own, MozcWordSync.format(entries.values))

    /**
     * Writes [file] whole or not at all via `sebtype-client::sync_client::write_file_atomic`:
     * a truncated in-place write would make My words look complete with entries missing, causing
     * the next sync to propagate them everywhere as deletions (#272).
     */
    fun replace(file: File, bytes: ByteArray) {
        if (!NativeClient.syncWriteFileAtomic(file.path, bytes)) throw IOException("can't save ${file.name}")
    }

    class Changes(val words: List<Pair<String, String>>?, private val own: File, private val merged: Map<Pair<String, String>, MozcWordSync.Entry>) {
        fun save() = ChineseWordSync.save(own, merged)
    }

    fun changes(own: File, have: List<Pair<String, String>>?, new: ByteArray, old: ByteArray?): Changes {
        val entries = ownEntries(own, have)
        val changes = MozcWordSync.merge(entries, new, old)
        if (changes.isEmpty()) return Changes(null, own, entries)
        val gone = changes.map { it.key }.toSet()
        return Changes(have.orEmpty().filter { it !in gone } + changes.filter { !it.deleted }.map { it.key }, own, entries)
    }

    fun dropOldCopies(own: File, sync: File) {
        NativeClient.syncDropOldChineseCopies(own.path, sync.path)
    }
}
