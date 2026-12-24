package dev.sebb.sebtype.data

import android.content.Context
import dev.sebb.sebtype.core.NativeCore
import dev.sebb.sebtype.Engines

/** Settings › Privacy › Forget learned words (#41): one language's learned words go; the user's own words stay. */
object LearnedWords {
    /** [language] is "en", "zh", "wb" or "ja"; [done] runs on the main thread with whether forgetting succeeded. */
    fun forget(context: Context, language: String, done: (Boolean) -> Unit) {
        val app = context.applicationContext
        when (language) {
            // Through the engine, on the thread that types: a running English holds its words and saves them
            // back over files deleted under it.
            "en" -> NativeCore.post {
                val ok = runCatching {
                    Engines.configure(app)
                    forget(NativeCore.ENGLISH)
                    forgetError(NativeCore.ENGLISH).isEmpty()
                }.getOrDefault(false)
                android.os.Handler(app.mainLooper).post { done(ok) }
            }
            "zh" -> ChineseData.forget(app, done)
            "wb" -> ChineseData.forgetWubi(app, done)
            "ja" -> Engines.forgetJapanese(app, done)
        }
    }
}
