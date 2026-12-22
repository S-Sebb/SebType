// SebType: the JNI glue between the keyboard (NativeCore.kt) and core/. One Core per process, with 中文's
// PinyinEngine (mmapped zh.dict + SebType's Chinese model), 日本語's KanaKanjiEngine (mmapped ja.dict +
// SebType's Japanese model) and English (SebType's decoder and model); every call takes one lock,
// so the keyboard's engine thread (NativeCore.post) and the background setup never run core/ at once.
// A call that changes what is typed returns all of it in one NativeState. Apache-2.0, SebType.
#include <android/log.h>
#include <dlfcn.h>
#include <jni.h>
#include <malloc.h>
#include <unistd.h>
#include <sebtype/core.h>
#include <sebtype/hosts.h>

#include <algorithm>
#include <memory>
#include <mutex>
#include <cstdio>
#include <cstring>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

using namespace sebtype;

namespace {

constexpr int kInitialCandidates = 32;  // initial window while bar is collapsed (more fetched on scroll/expand)
constexpr int kMaxCandidates = 128;     // full candidate pool for scrolling & expanded CandidateGrid

std::mutex lock;
std::unique_ptr<Core> core;
PinyinPaths pinyinPaths;
JapanesePaths japanesePaths;
EnglishPaths englishPaths;
ChineseModelPaths chineseModel;    // no model: PinyinEngine alone
JapaneseModelPaths japaneseModel;  // no model: KanaKanjiEngine alone
// The phone's own options over sebtype.conf's: a switch leaves what is typed, which SebTypeIme types in as its
// letters before it switches (#492), and English's (setEnglishOptions).
Settings phoneOptions;

Settings forPhone(Settings s) {
  s.commitOnSwitch = false;
  s.autocorrect = phoneOptions.autocorrect;
  s.doubleSpacePeriod = phoneOptions.doubleSpacePeriod;
  s.englishWords = phoneOptions.englishWords;
  return s;
}

// core/ reports what it can't open (English's dictionary, its learned words) on stderr, which Android
// discards: a thread copies it to the system log as errors, where the FUTO app logged the same failures.
void stderrToLog() {
  int fds[2];
  if (pipe(fds) != 0) return;
  dup2(fds[1], STDERR_FILENO);
  close(fds[1]);
  std::thread([fd = fds[0]] {
    FILE *in = fdopen(fd, "r");
    char line[1024];
    while (std::fgets(line, sizeof line, in)) {
      line[std::strcspn(line, "\n")] = 0;
      __android_log_write(ANDROID_LOG_ERROR, "SebType", line);
    }
  }).detach();
}

JavaVM *vm;
jclass nativeCore;
jclass stringClass;
jclass nativeStateClass;
jmethodID nativeStateInit;
jmethodID englishReady, chineseReady, japaneseReady;

// The models' rankings and next words come from their worker threads: the keyboard is told through
// NativeCore.englishReady, chineseReady or japaneseReady, which post to its main thread. The thread is
// attached once and detached when it ends (ART aborts on a thread that ends attached).
void callFromWorker(jmethodID method) {
  struct Attached {
    JNIEnv *env = nullptr;
    ~Attached() {
      if (env) vm->DetachCurrentThread();
    }
  };
  thread_local Attached attached;
  if (!attached.env && vm->AttachCurrentThread(&attached.env, nullptr) != JNI_OK) return;
  attached.env->CallStaticVoidMethod(nativeCore, method);
  if (attached.env->ExceptionCheck()) attached.env->ExceptionClear();
}
void onEnglishReady() { callFromWorker(englishReady); }
void onChineseReady() { callFromWorker(chineseReady); }
void onJapaneseReady() { callFromWorker(japaneseReady); }

std::string str(JNIEnv *env, jstring s) {
  if (!s) return {};
  const char *chars = env->GetStringUTFChars(s, nullptr);
  std::string out(chars);
  env->ReleaseStringUTFChars(s, chars);
  return out;
}

// Java's modified UTF-8 can't carry 4-byte sequences (emoji), so strings go out as UTF-16.
size_t utf16Length(std::string_view s) {
  size_t len = 0;
  for (size_t i = 0; i < s.size();) {
    const unsigned char c = static_cast<unsigned char>(s[i]);
    if (c < 0x80) {
      ++len;
      ++i;
    } else if (c >> 5 == 6) {
      ++len;
      i += 2;
    } else if (c >> 4 == 14) {
      ++len;
      i += 3;
    } else {
      len += 2;
      i += 4;
    }
  }
  return len;
}

std::u16string utf16(std::string_view s) {
  std::u16string out;
  out.reserve(s.size());
  for (size_t i = 0; i < s.size();) {
    const unsigned char c = static_cast<unsigned char>(s[i]);
    if (c < 0x80) {
      out += static_cast<char16_t>(c);
      ++i;
      continue;
    }
    char32_t cp;
    int n;
    if (c >> 5 == 6) cp = c & 0x1f, n = 2;
    else if (c >> 4 == 14) cp = c & 0x0f, n = 3;
    else cp = c & 0x07, n = 4;
    for (int k = 1; k < n && i + k < s.size(); ++k) cp = cp << 6 | (static_cast<unsigned char>(s[i + k]) & 0x3f);
    i += n;
    if (cp < 0x10000) {
      out += static_cast<char16_t>(cp);
    } else {
      cp -= 0x10000;
      out += static_cast<char16_t>(0xd800 + (cp >> 10));
      out += static_cast<char16_t>(0xdc00 + (cp & 0x3ff));
    }
  }
  return out;
}

std::u16string jstr16(JNIEnv *env, jstring s) {
  if (!s) return {};
  const jchar *chars = env->GetStringChars(s, nullptr);
  std::u16string out(reinterpret_cast<const char16_t *>(chars), static_cast<size_t>(env->GetStringLength(s)));
  env->ReleaseStringChars(s, chars);
  return out;
}

jstring jstr(JNIEnv *env, std::string_view s) {
  // Stack-buffered fast path avoids heap std::u16string allocations on ~99% of keystroke strings.
  constexpr size_t kStackMax = 256;
  if (s.size() <= kStackMax) {
    jchar buf[kStackMax];
    size_t outLen = 0;
    for (size_t i = 0; i < s.size();) {
      const unsigned char c = static_cast<unsigned char>(s[i]);
      if (c < 0x80) {
        buf[outLen++] = static_cast<jchar>(c);
        ++i;
        continue;
      }
      char32_t cp;
      int n;
      if (c >> 5 == 6) cp = c & 0x1f, n = 2;
      else if (c >> 4 == 14) cp = c & 0x0f, n = 3;
      else cp = c & 0x07, n = 4;
      for (int k = 1; k < n && i + k < s.size(); ++k) cp = cp << 6 | (static_cast<unsigned char>(s[i + k]) & 0x3f);
      i += n;
      if (cp < 0x10000) {
        buf[outLen++] = static_cast<jchar>(cp);
      } else {
        cp -= 0x10000;
        buf[outLen++] = static_cast<jchar>(0xd800 + (cp >> 10));
        buf[outLen++] = static_cast<jchar>(0xdc00 + (cp & 0x3ff));
      }
    }
    return env->NewString(buf, static_cast<jsize>(outLen));
  }
  const std::u16string u = utf16(s);
  return env->NewString(reinterpret_cast<const jchar *>(u.data()), static_cast<jsize>(u.size()));
}

jobjectArray jstrings(JNIEnv *env, const std::vector<std::string> &list) {
  jobjectArray out = env->NewObjectArray(static_cast<jsize>(list.size()), stringClass, nullptr);
  for (size_t i = 0; i < list.size(); ++i) {
    jstring s = jstr(env, list[i]);
    env->SetObjectArrayElement(out, static_cast<jsize>(i), s);
    env->DeleteLocalRef(s);
  }
  return out;
}

Lang lang(jint id) { return id == 1 ? Lang::Chinese : id == 2 ? Lang::Japanese : Lang::English; }

std::unique_ptr<Engine> makeEngine(Lang l) {
  // 中文's model starts and stops with PinyinEngine: it loads on its worker as PinyinEngine starts.
  if (l == Lang::Chinese) {
    if (pinyinPaths.dictFile.empty()) return nullptr;
    auto engine = makePinyin(pinyinPaths);
    return chineseModel.model.empty() ? std::move(engine)
                                      : withChineseModel(std::move(engine), chineseModel, onChineseReady);
  }
  // 日本語's model starts and stops with KanaKanjiEngine: it loads on its worker as KanaKanjiEngine starts.
  if (l == Lang::Japanese) {
    if (japanesePaths.dictFile.empty()) return nullptr;
    auto engine = makeJapanese(japanesePaths);
    return japaneseModel.model.empty() ? std::move(engine)
                                       : withJapaneseModel(std::move(engine), japaneseModel, onJapaneseReady);
  }
  if (englishPaths.dictionary.empty()) return nullptr;
  return makeEnglish(englishPaths, onEnglishReady);
}

// What is typed after a call: the commit, the edit around it, the preedit (its segments, which are
// highlighted, and the cursor in UTF-16 units), the candidates and the highlighted one.
jobject state(JNIEnv *env, bool taken) {
  const std::string commit = core->takeCommit();
  const Edit edit = core->takeEdit();
  const Preedit p = core->preedit();
  const size_t segCount = p.segments.size();
  jobjectArray jsegments = env->NewObjectArray(static_cast<jsize>(segCount), stringClass, nullptr);
  jbooleanArray highlighted = env->NewBooleanArray(static_cast<jsize>(segCount));
  if (segCount > 0) {
    jboolean hlStack[32];
    std::vector<jboolean> hlHeap;
    jboolean *hlPtr = hlStack;
    if (segCount > 32) {
      hlHeap.resize(segCount);
      hlPtr = hlHeap.data();
    }
    for (size_t i = 0; i < segCount; ++i) {
      jstring s = jstr(env, p.segments[i].text);
      env->SetObjectArrayElement(jsegments, static_cast<jsize>(i), s);
      env->DeleteLocalRef(s);
      hlPtr[i] = p.segments[i].highlight;
    }
    env->SetBooleanArrayRegion(highlighted, 0, static_cast<jsize>(segCount), hlPtr);
  }
  int cursor = -1;
  if (p.cursor >= 0) {
    size_t rem = static_cast<size_t>(p.cursor);
    size_t u16 = 0;
    for (const auto &s : p.segments) {
      const size_t take = std::min(rem, s.text.size());
      u16 += utf16Length(std::string_view(s.text.data(), take));
      rem -= take;
      if (rem == 0) break;
    }
    cursor = static_cast<int>(u16);
  }
  const auto allCands = core->candidates(kInitialCandidates + 1);
  const bool hasMore = static_cast<int>(allCands.size()) > kInitialCandidates;
  const size_t candCount = std::min<size_t>(allCands.size(), static_cast<size_t>(kInitialCandidates));
  jobjectArray jtexts = env->NewObjectArray(static_cast<jsize>(candCount), stringClass, nullptr);
  for (size_t i = 0; i < candCount; ++i) {
    jstring s = jstr(env, allCands[i].text);
    env->SetObjectArrayElement(jtexts, static_cast<jsize>(i), s);
    env->DeleteLocalRef(s);
  }
  const std::vector<std::string> prefixes = core->syllablePrefixes();
  // Of the list just made: a hold that ended since still asks again (#711)
  Engine *engine = core->running(core->language());
  const int listHeld = engine ? static_cast<int>(engine->listHeld().count()) : 0;

  jstring jcommit = jstr(env, commit);
  jobjectArray jprefixes = jstrings(env, prefixes);

  jobject obj = env->NewObject(nativeStateClass, nativeStateInit, taken, jcommit, edit.deleteBefore, edit.deleteAfter,
                               edit.cursor, jboolean(edit.recompose), edit.composeBefore, edit.composeAfter, jsegments,
                               highlighted, cursor, jtexts, core->highlighted(), listHeld, jprefixes,
                               jboolean(hasMore));
  env->DeleteLocalRef(jcommit);
  env->DeleteLocalRef(jsegments);
  env->DeleteLocalRef(highlighted);
  env->DeleteLocalRef(jtexts);
  env->DeleteLocalRef(jprefixes);
  return obj;
}

void configure(JNIEnv *env, jclass, jstring chineseUser, jstring japaneseUser, jstring legacyMozcDir, jstring conf) {
  std::lock_guard g(lock);
  pinyinPaths.userDir = str(env, chineseUser);
  pinyinPaths.touch = true;
  japanesePaths.userDir = str(env, japaneseUser);
  japanesePaths.legacyMozcDir = str(env, legacyMozcDir);
  japanesePaths.touch = true;
  if (core) return;
  core = std::make_unique<Core>(makeEngine, forPhone(Settings::parse(str(env, conf))));
}

// 中文's binary dictionary (zh.dict, a region of the APK; length 0: all of it); a change restarts 中文.
void setChineseDict(JNIEnv *env, jclass, jstring file, jlong offset, jlong length) {
  std::lock_guard g(lock);
  const std::string f = str(env, file);
  if (f == pinyinPaths.dictFile && offset == pinyinPaths.dictOffset && length == pinyinPaths.dictLength) return;
  pinyinPaths.dictFile = f;
  pinyinPaths.dictOffset = offset;
  pinyinPaths.dictLength = length;
  core->stop(Lang::Chinese);
}

// 日本語's binary dictionary (ja.dict, a region of the APK; length 0: all of it); a change restarts 日本語.
void setJapaneseDict(JNIEnv *env, jclass, jstring file, jlong offset, jlong length) {
  std::lock_guard g(lock);
  const std::string f = str(env, file);
  if (f == japanesePaths.dictFile && offset == japanesePaths.dictOffset && length == japanesePaths.dictLength) return;
  japanesePaths.dictFile = f;
  japanesePaths.dictOffset = offset;
  japanesePaths.dictLength = length;
  core->stop(Lang::Japanese);
}

// 日本語's model (japanese.sblm, a region of the APK; length 0: all of it); a change restarts 日本語.
void setJapaneseModel(JNIEnv *env, jclass, jstring file, jlong offset, jlong length) {
  std::lock_guard g(lock);
  const std::string m = str(env, file);
  if (m == japaneseModel.model && offset == japaneseModel.modelOffset && length == japaneseModel.modelLength) return;
  japaneseModel.model = m;
  japaneseModel.modelOffset = offset;
  japaneseModel.modelLength = length;
  japaneseModel.threads = std::thread::hardware_concurrency() > 1 ? 2 : 1;
  japaneseModel.nextWords = true;
  japaneseModel.fieldText = true;
  japaneseModel.polling = true;
  core->stop(Lang::Japanese);
}

void setEnglishPaths(JNIEnv *env, jclass, jstring dictionary, jlong offset, jlong length, jstring model,
                     jlong modelOffset, jlong modelLength, jstring userDir) {
  std::lock_guard g(lock);
  EnglishPaths p{str(env, dictionary), offset, length, str(env, model), str(env, userDir)};
  p.modelOffset = modelOffset;
  p.modelLength = modelLength;
  if (p.dictionary == englishPaths.dictionary && p.dictionaryOffset == englishPaths.dictionaryOffset &&
      p.dictionaryLength == englishPaths.dictionaryLength && p.model == englishPaths.model &&
      p.modelOffset == englishPaths.modelOffset && p.modelLength == englishPaths.modelLength &&
      p.userDir == englishPaths.userDir)
    return;
  englishPaths = p;
  core->stop(Lang::English);
}

// 中文's model (chinese.sblm, a region of the APK; length 0: all of it); core/src/chinese.cpp uses
// PinyinEngine's built-in zh.dict tables and character readings (readings stays empty). A change restarts 中文.
void setChineseModel(JNIEnv *env, jclass, jstring file, jlong offset, jlong length) {
  std::lock_guard g(lock);
  const std::string m = str(env, file);
  if (m == chineseModel.model && offset == chineseModel.modelOffset && length == chineseModel.modelLength) return;
  chineseModel.model = m;
  chineseModel.modelOffset = offset;
  chineseModel.modelLength = length;
  chineseModel.readings.clear();
  // 2 threads: on the A001 (#264) they took 中's ranking from 16 / 26 ms per key (p50 / p95) with 4 to 9 / 15 ms.
  // 4 left no big core for the keyboard's own threads, which the model's then waited for at every step.
  // sebtype-rt's brief inter-decode polling stays on on mobile (Linux/Windows turn it off, #676).
  chineseModel.threads = std::thread::hardware_concurrency() > 1 ? 2 : 1;
  core->stop(Lang::Chinese);
}

void setSettings(JNIEnv *env, jclass, jstring conf) {
  std::lock_guard g(lock);
  core->setSettings(forPhone(Settings::parse(str(env, conf))));
}

void setEnglishOptions(JNIEnv *env, jclass, jboolean autocorrect, jboolean doubleSpacePeriod, jobjectArray words,
                       jintArray frequencies, jobjectArray shortcuts) {
  std::lock_guard g(lock);
  phoneOptions.autocorrect = autocorrect;
  phoneOptions.doubleSpacePeriod = doubleSpacePeriod;
  phoneOptions.englishWords.clear();
  const jsize n = env->GetArrayLength(words);
  std::vector<jint> f(n);
  env->GetIntArrayRegion(frequencies, 0, n, f.data());
  for (jsize i = 0; i < n; i++) {
    auto word = static_cast<jstring>(env->GetObjectArrayElement(words, i));
    auto shortcut = static_cast<jstring>(env->GetObjectArrayElement(shortcuts, i));
    phoneOptions.englishWords.push_back({str(env, word), f[i], shortcut ? str(env, shortcut) : ""});
    env->DeleteLocalRef(word);
    if (shortcut) env->DeleteLocalRef(shortcut);
  }
  if (core) core->setSettings(forPhone(core->settings()));
}

jstring settings(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  return jstr(env, core->settings().serialize());
}

void selectLanguage(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  core->selectLanguage(lang(l));
}

void setField(JNIEnv *, jclass, jint field, jboolean learning) {
  std::lock_guard g(lock);
  core->setField(static_cast<Field>(field), learning);
}

void setScope(JNIEnv *env, jclass, jstring scope, jboolean named) {
  const std::string s = str(env, scope);
  std::lock_guard g(lock);
  if (core) core->setScope(s, named);
}

void setKeys(JNIEnv *, jclass, jint keys, jboolean landscape) {
  std::lock_guard g(lock);
  core->setKeys(static_cast<Keys>(keys), landscape);
}

jobject key(JNIEnv *env, jclass, jint sym, jint mods) {
  std::lock_guard g(lock);
  const bool taken = core->key({static_cast<uint32_t>(sym), static_cast<uint32_t>(mods), false});
  return state(env, taken);
}

// A tap at (x, y) in the keys' pixels, for English's correction of taps near another key.
jobject keyAt(JNIEnv *env, jclass, jint sym, jint mods, jint x, jint y) {
  std::lock_guard g(lock);
  const bool taken = core->key({static_cast<uint32_t>(sym), static_cast<uint32_t>(mods), false, x, y});
  return state(env, taken);
}

// The letter keys: five ints a key (its character, x, y, width, height), in the keyboard's pixels.
void setLayout(JNIEnv *env, jclass, jint width, jint height, jintArray keys) {
  Layout layout{width, height, {}};
  std::vector<jint> k(env->GetArrayLength(keys));
  env->GetIntArrayRegion(keys, 0, static_cast<jsize>(k.size()), k.data());
  for (size_t i = 0; i + 4 < k.size(); i += 5)
    layout.keys.push_back({static_cast<char32_t>(k[i]), k[i + 1], k[i + 2], k[i + 3], k[i + 4]});
  std::lock_guard g(lock);
  core->setLayout(layout);
}

void setContext(JNIEnv *env, jclass, jstring before, jstring after, jboolean selection) {
  const std::string b = str(env, before), a = str(env, after);
  std::lock_guard g(lock);
  core->setContext(b, a, selection);
}

// The work the last key left (English's suggestions, #310): the state after it, or null if nothing changed.
jobject settle(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  return core->settle() ? state(env, true) : nullptr;
}

// Types letters into an empty composition, as librime's simulate_key_sequence did for RimeJni.
jobject type(JNIEnv *env, jclass, jstring text) {
  std::lock_guard g(lock);
  core->clear();
  for (char c : str(env, text)) core->key({static_cast<uint32_t>(static_cast<unsigned char>(c)), 0, false});
  core->settle();
  return state(env, true);
}

// The background setup's self-test: a language's candidates for [text], typed into its engine without
// making it the current language (Engine::tryTyping).
jobjectArray tryTyping(JNIEnv *env, jclass, jint l, jstring text) {
  std::lock_guard g(lock);
  std::vector<std::string> texts;
  if (Engine *e = core->engine(lang(l)))
    for (const auto &c : e->tryTyping(str(env, text), kMaxCandidates, core->field())) texts.push_back(c.text);
  return jstrings(env, texts);
}

jobject selectCandidate(JNIEnv *env, jclass, jint index, jstring expected) {
  std::lock_guard g(lock);
  if (expected) {
    if (!core->running(core->language())) return nullptr;
    const std::vector<Candidate> list = core->candidates(kMaxCandidates);
    if (index < 0 || static_cast<size_t>(index) >= list.size() || utf16(list[index].text) != jstr16(env, expected))
      return nullptr;
  }
  core->selectCandidate(index);
  return state(env, true);
}

jobject selectSyllablePrefix(JNIEnv *env, jclass, jint index, jstring expected) {
  std::lock_guard g(lock);
  if (expected) {
    if (!core->running(core->language())) return nullptr;
    const std::vector<std::string> prefixes = core->syllablePrefixes();
    if (index < 0 || static_cast<size_t>(index) >= prefixes.size() || utf16(prefixes[index]) != jstr16(env, expected))
      return nullptr;
  }
  const bool taken = core->selectSyllablePrefix(index);
  return state(env, taken);
}

jobject moveCursor(JNIEnv *env, jclass, jint position) {
  std::lock_guard g(lock);
  core->moveCursor(position);
  return state(env, true);
}

jobject undo(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  return state(env, core->undo());
}

jobject flush(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  core->flush();
  return state(env, true);
}

jobject flushInput(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  core->flushInput();
  return state(env, true);
}

jobject clear(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  core->clear();
  return state(env, true);
}

jobject current(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  return state(env, true);
}

// For 中文's model's callback: the state only while 中文 is the language and PinyinEngine runs, else null. It reads
// under the lock stop() takes, so a callback queued before a stop (an idle stop, a reinstall) finds nothing and
// starts nothing; state() would start it again on files being replaced.
jobject chineseState(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  if (core->language() != Lang::Chinese || !core->running(Lang::Chinese)) return nullptr;
  return state(env, true);
}

// For 日本語's model's callback: the state only while 日本語 is the language and KanaKanjiEngine runs, else null.
jobject japaneseState(JNIEnv *env, jclass) {
  std::lock_guard g(lock);
  if (core->language() != Lang::Japanese || !core->running(Lang::Japanese)) return nullptr;
  return state(env, true);
}

// Lazily fetches the full 128-candidate window on demand (scrolling near end or expanding CandidateGrid).
jobjectArray moreCandidates(JNIEnv *env, jclass, jint l) {
  std::lock_guard g(lock);
  const Lang target = lang(l);
  if (core->language() != target || !core->running(target)) return nullptr;
  const auto all = core->candidates(kMaxCandidates);
  jobjectArray out = env->NewObjectArray(static_cast<jsize>(all.size()), stringClass, nullptr);
  for (size_t i = 0; i < all.size(); ++i) {
    jstring s = jstr(env, all[i].text);
    env->SetObjectArrayElement(out, static_cast<jsize>(i), s);
    env->DeleteLocalRef(s);
  }
  return out;
}

void setAlternate(JNIEnv *, jclass, jboolean on) {
  std::lock_guard g(lock);
  core->setAlternate(on);
}

// Engines: started on first use, stopped to free them or to change their files.
jboolean start(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  Engine *e = core->engine(lang(l));
  return e != nullptr && e->available();
}

jboolean running(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  return core->running(lang(l)) != nullptr;
}

jboolean busy(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  Engine *e = core->running(lang(l));
  return e && e->busy();
}

static void purgeAllocator() {
#if defined(__ANDROID__) && defined(M_PURGE)
  using MalloptFn = int (*)(int, int);
  static const auto fn = reinterpret_cast<MalloptFn>(dlsym(RTLD_DEFAULT, "mallopt"));
  if (fn) fn(M_PURGE, 0);
#endif
}

void stop(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  core->stop(lang(l));
  core->trim();
  purgeAllocator();
}

void trimMemory(JNIEnv *, jclass) {
  std::lock_guard g(lock);
  if (core) core->trim();
  purgeAllocator();
}

void deploy(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  if (Engine *e = core->engine(lang(l))) e->deploy();
}

void save(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  if (Engine *e = core->running(lang(l))) e->save();
}

void forget(JNIEnv *, jclass, jint l) {
  std::lock_guard g(lock);
  core->forget(lang(l));
}

jstring forgetError(JNIEnv *env, jclass, jint l) {
  std::lock_guard g(lock);
  Engine *e = core->running(lang(l));
  return jstr(env, e ? e->forgetError() : std::string{});
}

}  // namespace

extern "C" JNIEXPORT jint JNI_OnLoad(JavaVM *javaVm, void *) {
  vm = javaVm;
  stderrToLog();
  JNIEnv *env;
  if (vm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6) != JNI_OK) return JNI_ERR;
  constexpr const char *S = "Ldev/sebb/sebtype/core/NativeState;";
  const std::string st = std::string("()") + S, i = std::string("(I)") + S, ii = std::string("(II)") + S,
                    is = std::string("(ILjava/lang/String;)") + S,
                    t = std::string("(Ljava/lang/String;)") + S, iiii = std::string("(IIII)") + S;
  const JNINativeMethod methods[] = {
      {"configure", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
       reinterpret_cast<void *>(configure)},
      {"setChineseDict", "(Ljava/lang/String;JJ)V", reinterpret_cast<void *>(setChineseDict)},
      {"setJapaneseDict", "(Ljava/lang/String;JJ)V", reinterpret_cast<void *>(setJapaneseDict)},
      {"setJapaneseModel", "(Ljava/lang/String;JJ)V", reinterpret_cast<void *>(setJapaneseModel)},
      {"setEnglishPaths", "(Ljava/lang/String;JJLjava/lang/String;JJLjava/lang/String;)V",
       reinterpret_cast<void *>(setEnglishPaths)},
      {"setChineseModel", "(Ljava/lang/String;JJ)V", reinterpret_cast<void *>(setChineseModel)},
      {"setSettings", "(Ljava/lang/String;)V", reinterpret_cast<void *>(setSettings)},
      {"setEnglishOptions", "(ZZ[Ljava/lang/String;[I[Ljava/lang/String;)V", reinterpret_cast<void *>(setEnglishOptions)},
      {"settings", "()Ljava/lang/String;", reinterpret_cast<void *>(settings)},
      {"selectLanguage", "(I)V", reinterpret_cast<void *>(selectLanguage)},
      {"setField", "(IZ)V", reinterpret_cast<void *>(setField)},
      {"setScope", "(Ljava/lang/String;Z)V", reinterpret_cast<void *>(setScope)},
      {"setKeys", "(IZ)V", reinterpret_cast<void *>(setKeys)},
      {"key", ii.c_str(), reinterpret_cast<void *>(key)},
      {"keyAt", iiii.c_str(), reinterpret_cast<void *>(keyAt)},
      {"setLayout", "(II[I)V", reinterpret_cast<void *>(setLayout)},
      {"setContext", "(Ljava/lang/String;Ljava/lang/String;Z)V", reinterpret_cast<void *>(setContext)},
      {"type", t.c_str(), reinterpret_cast<void *>(type)},
      {"tryTyping", "(ILjava/lang/String;)[Ljava/lang/String;", reinterpret_cast<void *>(tryTyping)},
      {"selectCandidate", is.c_str(), reinterpret_cast<void *>(selectCandidate)},
      {"selectSyllablePrefix", is.c_str(), reinterpret_cast<void *>(selectSyllablePrefix)},
      {"moveCursor", i.c_str(), reinterpret_cast<void *>(moveCursor)},
      {"undo", st.c_str(), reinterpret_cast<void *>(undo)},
      {"flush", st.c_str(), reinterpret_cast<void *>(flush)},
      {"flushInput", st.c_str(), reinterpret_cast<void *>(flushInput)},
      {"clear", st.c_str(), reinterpret_cast<void *>(clear)},
      {"state", st.c_str(), reinterpret_cast<void *>(current)},
      {"chineseState", st.c_str(), reinterpret_cast<void *>(chineseState)},
      {"japaneseState", st.c_str(), reinterpret_cast<void *>(japaneseState)},
      {"moreCandidates", "(I)[Ljava/lang/String;", reinterpret_cast<void *>(moreCandidates)},
      {"settle", st.c_str(), reinterpret_cast<void *>(settle)},
      {"setAlternate", "(Z)V", reinterpret_cast<void *>(setAlternate)},
      {"start", "(I)Z", reinterpret_cast<void *>(start)},
      {"running", "(I)Z", reinterpret_cast<void *>(running)},
      {"busy", "(I)Z", reinterpret_cast<void *>(busy)},
      {"stop", "(I)V", reinterpret_cast<void *>(stop)},
      {"trimMemory", "()V", reinterpret_cast<void *>(trimMemory)},
      {"deploy", "(I)V", reinterpret_cast<void *>(deploy)},
      {"save", "(I)V", reinterpret_cast<void *>(save)},
      {"forget", "(I)V", reinterpret_cast<void *>(forget)},
      {"forgetError", "(I)Ljava/lang/String;", reinterpret_cast<void *>(forgetError)},
  };
  jclass cls = env->FindClass("dev/sebb/sebtype/core/NativeCore");
  if (!cls || env->RegisterNatives(cls, methods, sizeof(methods) / sizeof(methods[0])) != JNI_OK) return JNI_ERR;
  nativeCore = static_cast<jclass>(env->NewGlobalRef(cls));
  jclass strCls = env->FindClass("java/lang/String");
  if (!strCls) return JNI_ERR;
  stringClass = static_cast<jclass>(env->NewGlobalRef(strCls));
  jclass stateCls = env->FindClass("dev/sebb/sebtype/core/NativeState");
  if (!stateCls) return JNI_ERR;
  nativeStateClass = static_cast<jclass>(env->NewGlobalRef(stateCls));
  nativeStateInit = env->GetMethodID(
      stateCls, "<init>",
      "(ZLjava/lang/String;IIIZII[Ljava/lang/String;[ZI[Ljava/lang/String;II[Ljava/lang/String;Z)V");
  if (!nativeStateInit) return JNI_ERR;
  englishReady = env->GetStaticMethodID(cls, "englishReady", "()V");
  chineseReady = env->GetStaticMethodID(cls, "chineseReady", "()V");
  japaneseReady = env->GetStaticMethodID(cls, "japaneseReady", "()V");
  if (!englishReady || !chineseReady || !japaneseReady) return JNI_ERR;
  return JNI_VERSION_1_6;
}
