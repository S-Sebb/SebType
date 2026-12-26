package dev.sebb.sebtype.settings

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.database.ContentObserver
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import dev.rune.RuneActivity
import dev.rune.RuneView
import dev.sebb.sebtype.Updates
import dev.sebb.sebtype.sync.Sync

/**
 * SebType's Settings, Setup Wizard, and Import UI running in the isolated `:settings` process
 * over unified Rust + Rune (`crates/sebtype-ui` + `libsebtype_settings.so`) (#923 Phase 3B).
 */
class SettingsActivity : RuneActivity() {
    private val keyboards = object : ContentObserver(Handler(Looper.getMainLooper())) {
        override fun onChange(selfChange: Boolean) {
            SettingsBridge.updateKeyboardState(this@SettingsActivity)
        }
    }

    private val stateReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            SettingsBridge.refreshSnapshot(this@SettingsActivity)
            if (intent.action == Updates.ACTION_UPDATE_STATE) {
                val confirm = IntentCompat.getParcelableExtra(
                    intent,
                    Updates.EXTRA_CONFIRM_INTENT,
                    Intent::class.java,
                )
                if (confirm != null && !isFinishing && !isDestroyed) {
                    runCatching { startActivity(confirm) }
                }
            }
        }
    }

    private var awaitingInstallPermission = false

    override fun nativeLibraryName(): String = "sebtype_settings"

    override fun onCreate(savedInstanceState: Bundle?) {
        val localeTag = RuneView.resolveLocaleTags(this, resources.configuration)
            .substringBefore(',')
            .ifBlank { "en" }
        val isImport = intent?.getBooleanExtra(EXTRA_IMPORT, false) == true && intent?.data != null
        val openPage = when {
            intent?.getBooleanExtra(Updates.EXTRA_INSTALL, false) == true -> "about"
            !intent?.getStringExtra(EXTRA_PAGE).isNullOrBlank() -> intent.getStringExtra(EXTRA_PAGE)
            else -> null
        }

        // Initialize Rust config + initial snapshot BEFORE `super.onCreate` mounts `RuneView`
        // so the very first frame renders the live Settings/Setup/Import state.
        SettingsBridge.initForLaunch(
            activity = this,
            localeTag = localeTag,
            openPage = openPage,
            importUri = if (isImport) intent.data else null,
            importStandalone = intent?.getBooleanExtra(EXTRA_IMPORT_STANDALONE, false) == true,
        )

        super.onCreate(savedInstanceState)

        // Picnic stays warm & light even in system dark mode (#111): pin RuneView's color scheme
        // to Light so status & navigation bar icons stay dark from frame 0 and across config changes.
        runeView.setColorScheme(RuneView.COLOR_SCHEME_LIGHT)

        for (name in listOf(Settings.Secure.DEFAULT_INPUT_METHOD, Settings.Secure.ENABLED_INPUT_METHODS)) {
            contentResolver.registerContentObserver(Settings.Secure.getUriFor(name), false, keyboards)
        }
        val filter = IntentFilter().apply {
            addAction(Updates.ACTION_UPDATE_STATE)
            addAction(Sync.ACTION_SYNC_STATE)
        }
        ContextCompat.registerReceiver(this, stateReceiver, filter, ContextCompat.RECEIVER_NOT_EXPORTED)

        if (savedInstanceState == null && intent?.getBooleanExtra(Updates.EXTRA_INSTALL, false) == true) {
            SettingsBridge.onRustAction("""{"type":"install_update"}""")
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        if (intent.getBooleanExtra(EXTRA_IMPORT, false) && intent.data != null) {
            SettingsBridge.openImportUri(
                this,
                intent.data!!,
                standalone = intent.getBooleanExtra(EXTRA_IMPORT_STANDALONE, false),
            )
            return
        }
        if (intent.getBooleanExtra(Updates.EXTRA_INSTALL, false)) {
            SettingsBridge.openPage("about")
            SettingsBridge.onRustAction("""{"type":"install_update"}""")
            return
        }
        intent.getStringExtra(EXTRA_PAGE)?.takeIf { it.isNotBlank() }?.let {
            SettingsBridge.openPage(it)
        }
    }

    override fun onResume() {
        super.onResume()
        SettingsBridge.attach(this)
        SettingsBridge.updateKeyboardState(this)
        runeView.setColorScheme(RuneView.COLOR_SCHEME_LIGHT)
        SettingsBridge.onSettingsResumed(this)
        if (awaitingInstallPermission) {
            awaitingInstallPermission = false
            SettingsBridge.onInstallPermissionReturned(this)
        } else {
            SettingsBridge.refreshSnapshot(this)
        }
    }

    override fun onPause() {
        SettingsBridge.onSettingsPaused(this)
        super.onPause()
    }

    override fun onDestroy() {
        runCatching { contentResolver.unregisterContentObserver(keyboards) }
        runCatching { unregisterReceiver(stateReceiver) }
        if (isFinishing) {
            SettingsBridge.onHostFinishing()
        }
        SettingsBridge.detach(this)
        super.onDestroy()
    }

    @Suppress("DEPRECATION")
    fun launchCreateDocument(defaultName: String) {
        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "application/octet-stream"
            putExtra(Intent.EXTRA_TITLE, defaultName)
        }
        runCatching { startActivityForResult(intent, REQ_CREATE_BACKUP) }
    }

    @Suppress("DEPRECATION")
    fun launchOpenDocument(mimeTypes: Array<String>) {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes)
        }
        runCatching { startActivityForResult(intent, REQ_OPEN_IMPORT) }
    }

    fun requestNotificationsPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQ_POST_NOTIFICATIONS)
        }
    }

    fun requestInstallPackagesPermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            awaitingInstallPermission = true
            runCatching {
                startActivity(
                    Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:$packageName"),
                    ),
                )
            }
        }
    }

    @Suppress("DEPRECATION")
    @Deprecated("Maintains AndroidX-free RuneActivity compatibility")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        when (requestCode) {
            REQ_CREATE_BACKUP -> {
                SettingsBridge.onExportDocumentPicked(if (resultCode == RESULT_OK) data?.data else null)
                return
            }
            REQ_OPEN_IMPORT -> {
                SettingsBridge.onImportDocumentPicked(if (resultCode == RESULT_OK) data?.data else null)
                return
            }
        }
        super.onActivityResult(requestCode, resultCode, data)
    }

    companion object {
        const val EXTRA_IMPORT = "dev.sebb.sebtype.IMPORT"
        const val EXTRA_IMPORT_STANDALONE = "dev.sebb.sebtype.IMPORT_STANDALONE"
        const val EXTRA_PAGE = "dev.sebb.sebtype.OPEN_PAGE"
        private const val REQ_CREATE_BACKUP = 0x5301
        private const val REQ_OPEN_IMPORT = 0x5302
        private const val REQ_POST_NOTIFICATIONS = 0x5303
    }
}
