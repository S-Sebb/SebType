package dev.sebb.sebtype.settings

import android.content.Context
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import dev.sebb.sebtype.R
import dev.sebb.sebtype.data.Prefs
import dev.sebb.sebtype.sync.SyncAccount

const val SETUP_STEPS = 5
internal const val SETUP_COMMON = 3
internal const val SETUP_SYNC = 4
internal const val SETUP_TIPS = 5

/** Which step of the setup wizard to show (1..5). */
internal fun setupStep(enabled: Boolean, chosen: Boolean, commonPassed: Boolean, syncPassed: Boolean): Int = when {
    !enabled -> 1
    !chosen -> 2
    !commonPassed -> SETUP_COMMON
    !syncPassed -> SETUP_SYNC
    else -> SETUP_TIPS
}

/** The common settings step's per-language 26-key / 9-key layout pickers (#739), 26-key by default. */
internal val SETUP_LAYOUTS = listOf(
    R.string.setup_layout_en to Prefs.ENGLISH_LAYOUT,
    R.string.setup_layout_zh to Prefs.CHINESE_LAYOUT,
)

/** The common settings step's phone-only switches (#444). */
internal val SETUP_SWITCHES = listOf(
    Triple(R.string.sebtype_settings_quick_switch, R.string.sebtype_settings_quick_switch_subtitle, Prefs.QUICK_SWITCH),
    Triple(R.string.settings_number_row, R.string.settings_number_row_subtitle, Prefs.NUMBER_ROW),
    Triple(R.string.settings_vibrate, null, Prefs.VIBRATE),
    Triple(R.string.settings_sound, null, Prefs.SOUND),
)

/** What the settings open on (#285): setup or not, and the setup record to save first. */
data class SetupRoute(val record: Int, val setup: Boolean)

/**
 * Setup runs until its last step's Done, whatever Android's keyboard settings say: someone can turn SebType on
 * before they first open the app. Only an update over today's app ([todaysApp]) counts as set up already, and
 * only with no [saved] record at all: an imported backup's languages come with one ([Prefs.imported]).
 * Once done, setup never comes back, whichever keyboard is in use. [atHome]: no other screen is open.
 */
fun setupRoute(saved: Int?, todaysApp: Boolean, atHome: Boolean): SetupRoute {
    val record = when {
        saved == null -> if (todaysApp) Prefs.SETUP_DONE else Prefs.SETUP_TIPS_DUE
        saved == Prefs.SETUP_UNSEEN -> Prefs.SETUP_TIPS_DUE
        else -> saved
    }
    return SetupRoute(record, atHome && record != Prefs.SETUP_DONE)
}

/** Whether SebType is on in Android's keyboards, and whether it is the one in use. */
fun keyboardState(context: Context): Pair<Boolean, Boolean> {
    val imm = context.getSystemService(InputMethodManager::class.java)
    val enabled = imm.enabledInputMethodList.any { it.packageName == context.packageName }
    val current = Settings.Secure.getString(context.contentResolver, Settings.Secure.DEFAULT_INPUT_METHOD)
        ?.substringBefore('/') == context.packageName
    return enabled to current
}

/** Indexed by [dev.sebb.sebtype.core.NativeCore] language constants (`0=en, 1=zh, 2=ja, 3=wb`). */
object Conf {
    val LANGUAGES = listOf("en", "zh", "ja", "wb")
}

internal fun SyncAccount.summary(): String = "$user · ${server.removePrefix("https://")}"
