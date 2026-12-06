package dev.sebb.sebtype.settings

import android.content.Intent
import android.graphics.BitmapFactory
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.TextUnit
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.sebb.sebtype.Picnic
import dev.sebb.sebtype.R
import dev.sebb.sebtype.data.Prefs
import dev.sebb.sebtype.sync.SyncAccountStore
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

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

/** The common settings step's phone-only switches (#444), as the Languages and Keyboard screens show them, at their defaults until changed. */
internal val SETUP_SWITCHES = listOf(
    Triple(R.string.sebtype_settings_quick_switch, R.string.sebtype_settings_quick_switch_subtitle, Prefs.QUICK_SWITCH),
    Triple(R.string.settings_number_row, R.string.settings_number_row_subtitle, Prefs.NUMBER_ROW),
    Triple(R.string.settings_vibrate, null, Prefs.VIBRATE),
    Triple(R.string.settings_sound, null, Prefs.SOUND),
)

/**
 * The setup wizard (#53), as today's app shows it: the pig, the step, what to do and its buttons. Step 1 turns
 * SebType on in Android's keyboards, step 2 chooses it; each opens Android's own screen. Step 3 (#444) holds the
 * most common settings, the same switches the settings screens show, already at their values. Step 4 (#435)
 * offers optional account sync with the user's own server. Step 5 (#285) shows the tips, and its Done calls [done].
 * [state] is (on, chosen).
 *
 * Today's layout: the launcher icon's pig fills the top three quarters of the height the rest leaves (step 4
 * slightly less; the settings and tips steps, less than half), and the rest of that height stays empty under the
 * buttons. When the screen is too short for that (step 3 since Quick switch, landscape, large text) the pig keeps
 * a small size and scrolls with the step, the buttons stay at the bottom (#632), so they always show, and the step
 * takes some of the empty space above its title and under the buttons.
 */
@Composable
fun Setup(state: Pair<Boolean, Boolean>, done: () -> Unit) {
    val context = LocalContext.current
    var commonPassed by rememberSaveable { mutableStateOf(false) }
    var syncPassed by rememberSaveable { mutableStateOf(false) }
    var loginOpen by rememberSaveable { mutableStateOf(false) }
    val account by SyncAccountStore.current.collectAsState()
    LaunchedEffect(Unit) { withContext(Dispatchers.IO) { SyncAccountStore.load(context) } }
    val step = setupStep(state.first, state.second, commonPassed, syncPassed)
    val minPig = with(LocalDensity.current) { 96.dp.roundToPx() }
    // A step that doesn't fit takes this much of the empty space above its title and under the buttons
    val squeeze = with(LocalDensity.current) { 32.dp.roundToPx() }
    // Its bitmap is loaded unscaled and scaled without smoothing so the pixel art's edges stay crisp.
    val pig = remember {
        BitmapFactory.decodeResource(context.resources, R.mipmap.ic_launcher_pig, BitmapFactory.Options().apply { inScaled = false })
            .asImageBitmap()
    }
    val signedIn = account
    val showSkip = step == SETUP_SYNC && signedIn == null
    val scroll = rememberScrollState()
    val pigShare = when (step) {
        SETUP_COMMON, SETUP_TIPS -> 0.45f
        SETUP_SYNC -> 0.55f
        else -> 0.75f
    }
    // The buttons are measured first so the pig and the step know the room left above them.
    SubcomposeLayout(Modifier.fillMaxSize().cloth().windowInsetsPadding(WindowInsets.systemBars)) { c ->
        val loose = c.copy(minHeight = 0, maxHeight = Constraints.Infinity)
        val buttons = subcompose("buttons") {
            Column(Modifier.fillMaxWidth()) {
                val primaryLabel = when (step) {
                    1 -> R.string.setup_enable
                    2 -> R.string.setup_choose
                    SETUP_COMMON -> R.string.setup_continue
                    SETUP_SYNC -> if (signedIn == null) R.string.setup_sync_setup else R.string.setup_continue
                    else -> R.string.setup_done
                }
                Button(
                    onClick = {
                        when (step) {
                            1 -> context.startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                            2 -> context.getSystemService(InputMethodManager::class.java).showInputMethodPicker()
                            SETUP_COMMON -> commonPassed = true
                            SETUP_SYNC -> if (signedIn == null) loginOpen = true else syncPassed = true
                            else -> done()
                        }
                    },
                    Modifier.fillMaxWidth().padding(
                        start = 48.dp,
                        end = 48.dp,
                        top = if (step == SETUP_COMMON || step == SETUP_TIPS || (step == SETUP_SYNC && signedIn != null)) 12.dp else 16.dp,
                        bottom = if (showSkip) 4.dp else 48.dp,
                    ),
                    colors = ButtonDefaults.buttonColors(containerColor = Berry, contentColor = Color.White),
                ) { Text(stringResource(primaryLabel)) }
                if (showSkip) {
                    TextButton(
                        onClick = { syncPassed = true },
                        Modifier.fillMaxWidth().padding(start = 48.dp, end = 48.dp, top = 4.dp, bottom = 48.dp),
                        colors = ButtonDefaults.textButtonColors(contentColor = Berry),
                    ) { Text(stringResource(R.string.setup_sync_skip)) }
                }
            }
        }.single().measure(loose)
        val room = (c.maxHeight - buttons.height).coerceAtLeast(0)
        val page = subcompose("step") {
            Layout(
                content = {
                    Image(pig, null, filterQuality = FilterQuality.None)
                    Column(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(start = 32.dp, top = 32.dp, end = 32.dp)) {
                            Column(Modifier.padding(16.dp)) {
                                Text(stringResource(R.string.setup_step, step, SETUP_STEPS), fontSize = 14.sp, lineHeight = 20.sp, color = Ink)
                                LinearProgressIndicator({ step / SETUP_STEPS.toFloat() }, Modifier.fillMaxWidth(), color = Berry,
                                    trackColor = Line, gapSize = 0.dp, drawStopIndicator = {})
                            }
                            // The tips' lead-in without letter spacing, as the tips below it, so it keeps to one line
                            Text(stringResource(listOf(R.string.setup_enable_text, R.string.setup_choose_text, R.string.setup_common_text,
                                R.string.setup_sync_text, R.string.setup_tips_text)[step - 1]),
                                Modifier.fillMaxWidth(), color = Ink, textAlign = TextAlign.Center,
                                letterSpacing = if (step == SETUP_TIPS) 0.sp else TextUnit.Unspecified)
                        }
                        if (step == SETUP_COMMON) {
                            Spacer(Modifier.height(12.dp))
                            GlobeOrder()
                            Card {
                                SETUP_LAYOUTS.forEach { (title, option) ->
                                    SetupLayoutPicker(stringResource(title), option)
                                }
                            }
                            Card {
                                ConfSwitch(stringResource(R.string.setup_traditional), stringResource(R.string.setup_traditional_subtitle),
                                    "Chinese", "Traditional", false)
                                SETUP_SWITCHES.forEach { (title, subtitle, option) ->
                                    PrefSwitch(stringResource(title), subtitle?.let { stringResource(it) }, option)
                                }
                            }
                        }
                        if (step == SETUP_SYNC && signedIn != null) {
                            Spacer(Modifier.height(12.dp))
                            Card {
                                NavItem(stringResource(R.string.setup_sync_signed_in), signedIn.summary()) { loginOpen = true }
                            }
                        }
                        if (step == SETUP_TIPS) {
                            Spacer(Modifier.height(12.dp))
                            TipsCard()
                        }
                    }
                },
                modifier = Modifier.verticalScroll(scroll),
            ) { (image, group), inner ->
                val g = group.measure(inner.copy(minHeight = 0))
                val pigHeight = maxOf(minPig, ((room - g.height).coerceAtLeast(0) * pigShare).toInt())
                val p = image.measure(Constraints.fixed(inner.maxWidth, pigHeight))
                // Too tall: the title moves up over the pig's own empty padding
                val top = if (pigHeight + g.height > room) pigHeight - squeeze else pigHeight
                layout(inner.maxWidth, top + g.height) {
                    p.place(0, 0)
                    g.place(0, top)
                }
            }
        }.single().measure(c.copy(minHeight = 0, maxHeight = minOf(c.maxHeight, room + squeeze)))
        // The buttons follow the step; one that doesn't fit pushes the empty space under them past the screen's edge
        layout(c.maxWidth, c.maxHeight) {
            page.place(0, 0)
            buttons.place(0, page.height)
        }
    }
    if (loginOpen) SyncLoginDialog { loginOpen = false }
}

/** Compact inline 26-key / 9-key segmented toggle row for the first-run setup wizard (#739). */
@Composable
private fun SetupLayoutPicker(title: String, option: Prefs.Option<String>) {
    val context = LocalContext.current
    val current by Prefs.flow(context, option).collectAsState(Prefs[option])
    val shape = RoundedCornerShape(14.dp)
    val outline = Color(Picnic.OUTLINE)
    Item(title) {
        Row(
            Modifier
                .selectableGroup()
                .semantics { contentDescription = title }
                .height(IntrinsicSize.Min)
                .clip(shape)
                .border(1.5.dp, outline, shape)
                .background(Cream),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            listOf(
                Prefs.LAYOUT_QWERTY to R.string.setup_layout_26key,
                Prefs.LAYOUT_9KEY to R.string.setup_layout_9key,
            ).forEachIndexed { i, (id, labelRes) ->
                if (i > 0) Box(Modifier.fillMaxHeight().width(1.5.dp).background(outline))
                val selected = current == id
                val label = stringResource(labelRes)
                Box(
                    Modifier
                        .heightIn(min = 36.dp)
                        .background(if (selected) Berry else Cream)
                        .semantics { contentDescription = "$title, $label" }
                        .selectable(selected = selected, role = Role.RadioButton) { Prefs.set(context, option, id) }
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        label,
                        modifier = Modifier.clearAndSetSemantics {},
                        color = if (selected) Color.White else Ink,
                        fontSize = 14.sp,
                        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}
