# R8 / ProGuard keep rules for SebType's isolated :settings Rune host (libsebtype_settings.so) (#923).

# Rune Android host classes & JNI callbacks (`RegisterNatives` on RuneView / RuneClipboard + reflective lookups).
-keep class dev.rune.** { *; }
-dontwarn org.jetbrains.annotations.**
-dontwarn android.window.**

# SebType Settings JNI bridge and activities.
-keep class dev.sebb.sebtype.settings.SettingsBridge { *; }
-keep class dev.sebb.sebtype.settings.SettingsActivity { *; }
-keep class dev.sebb.sebtype.settings.ImportActivity { *; }
-keep class dev.sebb.sebtype.SettingsIpcProvider { *; }
