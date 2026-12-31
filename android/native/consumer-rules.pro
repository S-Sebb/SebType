# libsebtype.so builds NativeState through its constructor and registers all of NativeCore's natives by
# name (RegisterNatives fails on one missing), so none may be removed, even where an app calls only some.
-keep class dev.sebb.sebtype.core.NativeCandidatePage { <init>(...); }
-keep class dev.sebb.sebtype.core.NativeState { <init>(...); }
-keep class dev.sebb.sebtype.core.NativeCore { native <methods>; }
-keep class dev.sebb.sebtype.core.NativeIme { native <methods>; }
-keep class dev.sebb.sebtype.core.NativeClient { native <methods>; }
-keep interface dev.sebb.sebtype.core.NativeHttpTransport { byte[] request(java.lang.String, java.lang.String, byte[], long); }

# English's, 中文's and 日本語's worker threads call them from native code.
-keep class dev.sebb.sebtype.core.NativeCore { void englishReady(); void chineseReady(); void japaneseReady(); }
