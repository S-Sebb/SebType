package dev.sebb.sebtype

import android.app.Application
import android.os.Build
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.data.Migration
import dev.sebb.sebtype.data.Prefs
import dev.sebb.sebtype.sync.CrashReports
import dev.sebb.sebtype.sync.Sync
import java.io.File

/**
 * Application bootstrap guarded by process name (#923 Phase 3B):
 * - Main process (`dev.sebb.sebtype`): IME engines (`libsebtype.so`), migration, multi-process prefs, sync, and update scheduler.
 * - Isolated `:settings` process (`dev.sebb.sebtype:settings`): crash reports + multi-process prefs watcher only,
 *   keeping Rune's `libsebtype_settings.so` / `ANDROID_SHARED_GPU` completely isolated from the IME process.
 */
class App : Application() {
    override fun onCreate() {
        super.onCreate()
        CrashReports.install(this)
        if (isSettingsProcess()) {
            Prefs.watch(this, runMigration = false)
            return
        }
        ensureMainInitialized(this)
    }

    companion object {
        @Volatile private var mainInitialized = false
        private val initLock = Any()

        /**
         * Ensures the main IME process's native core, data migrations, multi-process prefs,
         * sync scheduler, and update monitor are initialized before any [SettingsIpcProvider]
         * call runs (Android creates ContentProviders before `Application.onCreate()`).
         */
        fun ensureMainInitialized(context: android.content.Context) {
            if (mainInitialized || isSettingsProcess()) return
            synchronized(initLock) {
                if (mainInitialized || isSettingsProcess()) return
                val app = context.applicationContext
                NativeCore.ensureLoaded()
                Migration.run(app)
                Prefs.watch(app, runMigration = true)
                Sync.start(app)
                Updates.start(app)
                mainInitialized = true
            }
        }

        fun currentProcessName(): String {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                return Application.getProcessName()
            }
            return runCatching {
                File("/proc/self/cmdline").readText().trim('\u0000', ' ', '\n')
            }.getOrDefault("")
        }

        fun isSettingsProcess(): Boolean = currentProcessName().endsWith(":settings")
    }
}
