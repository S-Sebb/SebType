package dev.sebb.sebtype

import android.text.InputType
import dev.sebb.sebtype.core.NativeClient
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.core.NativeIme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.lang.ref.WeakReference
import java.util.concurrent.CyclicBarrier
import java.util.concurrent.TimeUnit

/**
 * Concurrency and lifecycle regressions for the Rust JNI bridge (#923 Phase 4A):
 * - Concurrent cold `<clinit>` of `NativeCore` and `NativeIme` across 30 fresh JVMs never deadlocks.
 * - `NineKeyMultiTap` releases obsolete target references on switch / reset / destroy.
 * - `shouldCapitalise` matches Java `Character.isLetter` (`L*`) / `Character.isDigit` (`Nd`) over JNI.
 */
class NativeInitConcurrencyTest {
    @Test
    fun concurrentNativeCoreAndNativeImeClassInitNeverDeadlocks() {
        val javaBin = File(System.getProperty("java.home"), "bin/java").absolutePath
        val cp = System.getProperty("java.class.path")
        val libPath = System.getProperty("java.library.path")

        repeat(30) { iter ->
            val pb = ProcessBuilder(
                javaBin,
                "-Djava.library.path=$libPath",
                "-cp",
                cp,
                ConcurrentInitProbe::class.java.name,
            )
            pb.redirectErrorStream(true)
            val proc = pb.start()
            val finished = proc.waitFor(10, TimeUnit.SECONDS)
            if (!finished) {
                proc.destroyForcibly()
                throw AssertionError("Deadlock during concurrent NativeCore/NativeIme <clinit> on iteration ${iter + 1}")
            }
            val output = proc.inputStream.bufferedReader().readText()
            assertEquals("Iteration ${iter + 1} failed:\n$output", 0, proc.exitValue())
        }
    }

    @Test
    fun nineKeyMultiTapReleasesTargetsAndDestroysCleanly() {
        val mt = NineKeyMultiTap(timeoutMs = 750L)
        var target: Any? = Any()
        val ref = WeakReference(target)
        assertEquals(NineKeyMultiTap.Step("a", false), mt.tap('2', upper = false, nowMs = 1000L, target = target))
        assertEquals(NineKeyMultiTap.Step("b", true), mt.tap('2', upper = false, nowMs = 1100L, target = target))
        mt.reset()
        target = null
        repeat(5) {
            System.gc()
            if (ref.get() == null) return@repeat
            Thread.sleep(10)
        }
        assertEquals(null, ref.get())
        mt.destroy()
        mt.destroy() // idempotent
    }

    @Test
    fun shouldCapitaliseMatchesJavaLetterAndDigitCategoriesOverJni() {
        val sentences = InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
        assertFalse(shouldCapitalise("²Mr. ", sentences))
        assertFalse(shouldCapitalise("½no. ", sentences))
        assertTrue(shouldCapitalise("٠p. ", sentences))
        assertTrue(shouldCapitalise("Ⅰ. ", sentences))
    }

    @Test
    fun handleWrappersDestroyIdempotently() {
        val keys = Keys()
        keys.ask()
        keys.destroy()
        keys.destroy()

        val et = EngineText()
        et.enter("Hello. ")
        assertTrue(et.shouldCapitalise(InputType.TYPE_TEXT_FLAG_CAP_SENTENCES))
        et.destroy()
        et.destroy()

        val wk = WaitingKeys({ true }, {}, {})
        wk.destroy()
        wk.destroy()
    }
}

/** Child-JVM entrypoint run by [NativeInitConcurrencyTest.concurrentNativeCoreAndNativeImeClassInitNeverDeadlocks]. */
object ConcurrentInitProbe {
    @JvmStatic
    fun main(args: Array<String>) {
        val barrier = CyclicBarrier(3)
        val errors = java.util.concurrent.CopyOnWriteArrayList<Throwable>()

        val tCore = Thread({
            try {
                barrier.await()
                NativeCore.ensureLoaded()
                // Exercise a registered native method on NativeCore.
                NativeCore.running(NativeCore.ENGLISH)
            } catch (t: Throwable) {
                errors.add(t)
            }
        }, "InitNativeCore")

        val tIme = Thread({
            try {
                barrier.await()
                // Exercise a registered native method on NativeIme.
                NativeIme.capsFlags(InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES)
            } catch (t: Throwable) {
                errors.add(t)
            }
        }, "InitNativeIme")

        val tClient = Thread({
            try {
                barrier.await()
                // Exercise a registered native method on NativeClient.
                NativeClient.normalizeServer("sync.example.com")
            } catch (t: Throwable) {
                errors.add(t)
            }
        }, "InitNativeClient")

        tCore.start()
        tIme.start()
        tClient.start()
        tCore.join(8_000)
        tIme.join(8_000)
        tClient.join(8_000)
        if (tCore.isAlive || tIme.isAlive || tClient.isAlive) {
            System.err.println("Timed out waiting for concurrent init threads")
            kotlin.system.exitProcess(2)
        }
        if (errors.isNotEmpty()) {
            errors.forEach { it.printStackTrace() }
            kotlin.system.exitProcess(1)
        }
    }
}
