package dev.sebb.sebtype.settings

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle

/**
 * Receives external `ACTION_VIEW` / `ACTION_SEND` file-import intents in `:settings` and hands
 * them off cleanly to [SettingsActivity] (`AppMode::Import`) so Rune's single UI-thread `Host`
 * never collides across two concurrent `RuneView` instances (#923 Phase 3B).
 */
class ImportActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val uri = intent?.data ?: intent?.getParcelableExtraCompat()
        if (uri != null) {
            val forward = Intent(this, SettingsActivity::class.java).apply {
                setData(uri)
                putExtra(SettingsActivity.EXTRA_IMPORT, true)
                putExtra(SettingsActivity.EXTRA_IMPORT_STANDALONE, true)
                addFlags(
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or
                        Intent.FLAG_ACTIVITY_SINGLE_TOP or
                        Intent.FLAG_ACTIVITY_CLEAR_TOP,
                )
            }
            runCatching { startActivity(forward) }
        }
        finish()
    }

    @Suppress("DEPRECATION")
    private fun Intent.getParcelableExtraCompat(): Uri? = getParcelableExtra(Intent.EXTRA_STREAM)
}
