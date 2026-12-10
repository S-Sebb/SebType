// SebType's Fcitx5 input method: keys go to SebType's core, and what it says is drawn with Fcitx5's own
// input panel (classicui: the candidate window and the switch popup). Apache-2.0, SebType.
#include "sebtype.h"

#include <fcitx-config/rawconfig.h>
#include <fcitx-utils/i18n.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/standardpaths.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/addoninfo.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodmanager.h>
#include <fcitx/inputpanel.h>
#include <fcitx/text.h>
#include <sebtype/hosts.h>
#include <sebtype/keycap.h>
#include <zh_lm.h>

#include <algorithm>
#include <atomic>
#include <cerrno>
#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <regex>
#include <sstream>
#include <thread>

#include <fcntl.h>
#include <sys/file.h>
#include <sys/wait.h>
#include <unistd.h>

#include "dbus_public.h"
#include "tray.h"

namespace sebtype {

namespace {

namespace fs = std::filesystem;

std::string env(const char *name, std::string fallback) {
  const char *v = std::getenv(name);
  return v && *v ? v : fallback;
}

fs::path configHome() { return env("XDG_CONFIG_HOME", env("HOME", "") + "/.config"); }
fs::path dataHome() { return env("XDG_DATA_HOME", env("HOME", "") + "/.local/share"); }
fs::path settingsPath() { return configHome() / "sebtype" / "sebtype.conf"; }
fs::path zhUserDir() { return dataHome() / "sebtype" / "chinese"; }
fs::path jaUserDir() { return dataHome() / "sebtype" / "japanese"; }

std::string readFile(const fs::path &path) {
  std::ifstream f(path);
  std::stringstream s;
  s << f.rdbuf();
  return s.str();
}

// Writes text to path whole: Fcitx5 never reads half of it.
bool writeFile(const fs::path &path, const std::string &text) {
  const fs::path tmp = fs::path(path) += ".sebtype-tmp";
  std::ofstream out(tmp);
  out << text;
  out.close();
  std::error_code ec;
  if (!out) {  // a full disk: the file there stays whole
    fs::remove(tmp, ec);
    return false;
  }
  fs::rename(tmp, path, ec);
  return !ec;
}

Settings readSettings(bool defaultJapanese = true) {
  Settings s = Settings::parse(readFile(settingsPath()));
  // Default omitted [Chinese] and [Japanese] keys explicitly so reverting a setting back to default
  // in sebtype.conf updates running engines on reloadConfig().
  if (!s.traditional) s.traditional = false;
  if (!s.fullWidthPunctuation) s.fullWidthPunctuation = true;
  if (!s.emoji) s.emoji = true;
  if (defaultJapanese && !s.halfWidthSpace) s.halfWidthSpace = false;
  return s;
}

// Legacy Mozc profile folder (base/system_util.cc): ~/.mozc when it exists, else XDG's. Used only as
// the one-time migration source when upgrading off Mozc (#565).
std::string legacyMozcProfile() {
  fs::path old = fs::path(env("HOME", "")) / ".mozc";
  return fs::is_directory(old) ? old.string() : (configHome() / "mozc").string();
}

// One-time upgrade migration from legacy ~/.local/share/fcitx5/rime and legacy ~/.mozc (~/.config/mozc)
// into ~/.local/share/sebtype/{chinese,japanese} and sebtype.conf if sebtype-setup didn't already run
// `sebtype-configurator --migrate`. Uses the disk-only `--migrate-stores` entry point so the child never
// calls D-Bus back into this blocked Fcitx5 process.
void maybeMigrateLegacy() {
  static bool tried = false;
  if (tried) return;
  tried = true;
  std::error_code ec;
  const fs::path zhDir = zhUserDir();
  const fs::path rimeDir = fcitx::StandardPaths::global().userDirectory(fcitx::StandardPathsType::PkgData) / "rime";
  const bool needRime = !fs::exists(zhDir / ".rime-migrated", ec) && fs::is_directory(rimeDir, ec) &&
                        (fs::exists(rimeDir / "rime_ice.userdb", ec) ||
                         fs::exists(rimeDir / "custom_phrase.txt", ec) ||
                         fs::exists(rimeDir / "rime_ice.custom.yaml", ec) ||
                         fs::exists(rimeDir / "sync", ec) ||
                         fs::exists(rimeDir / "installation.yaml", ec));
  const fs::path jaDir = jaUserDir();
  const fs::path mozcDir = legacyMozcProfile();
  const bool needMozc = !fs::exists(jaDir / ".mozc-migrated", ec) && fs::is_directory(mozcDir, ec) &&
                        (fs::exists(mozcDir / "user_dictionary.db", ec) ||
                         fs::exists(mozcDir / "config1.db", ec) ||
                         fs::exists(mozcDir / "mozc_learned.txt", ec) ||
                         fs::exists(mozcDir / "mozc_learned.forgotten", ec) ||
                         fs::is_directory(mozcDir / "mozc_learned", ec) ||
                         fs::exists(mozcDir / "mozc_learned.own", ec));
  if (!needRime && !needMozc) return;
  const fs::path sysBin = "/usr/libexec/sebtype/sebtype-configurator";
  const fs::path userBin = dataHome() / "sebtype" / "configurator" / "sebtype-configurator";
  // Prefer the RPM-installed binary over the per-user copy so a dnf upgrade never runs a stale
  // per-user binary that lacks --migrate-stores and opens a GUI window.
  const fs::path bin = ::access(sysBin.c_str(), X_OK) == 0 ? sysBin : (::access(userBin.c_str(), X_OK) == 0 ? userBin : fs::path{});
  if (bin.empty()) return;
  // Prepare exe and argv before fork() so the child performs only async-signal-safe calls before execv().
  const std::string exe = bin.string();
  char argFlag[] = "--migrate-stores";
  char *const argv[] = {const_cast<char *>(exe.c_str()), argFlag, nullptr};
  const pid_t pid = ::fork();
  if (pid == 0) {
    const int devnull = ::open("/dev/null", O_RDWR);
    if (devnull >= 0) {
      ::dup2(devnull, STDIN_FILENO);
      ::dup2(devnull, STDOUT_FILENO);
      ::close(devnull);
    }
    ::execv(exe.c_str(), argv);
    ::_exit(127);
  }
  if (pid > 0) {
    int status = 0;
    bool exited = false;
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(10);
    while (true) {
      const pid_t r = ::waitpid(pid, &status, WNOHANG);
      if (r == pid) {
        exited = true;
        break;
      }
      if (r < 0) {
        if (errno == EINTR) continue;
        break;
      }
      if (std::chrono::steady_clock::now() >= deadline) break;
      std::this_thread::sleep_for(std::chrono::milliseconds(25));
    }
    if (!exited) {
      FCITX_WARN() << "sebtype: legacy store migration timed out after 10 s; terminating child";
      ::kill(pid, SIGTERM);
      const auto killDeadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(500);
      while (::waitpid(pid, &status, WNOHANG) == 0 && std::chrono::steady_clock::now() < killDeadline) {
        std::this_thread::sleep_for(std::chrono::milliseconds(25));
      }
      if (::waitpid(pid, &status, WNOHANG) == 0) {
        ::kill(pid, SIGKILL);
        while (::waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
      }
    } else if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
      FCITX_WARN() << "sebtype: legacy store migration exited with status " << status;
    }
  }
}

std::string zhDict() {
  return fcitx::StandardPaths::global().locate(fcitx::StandardPathsType::Data, "sebtype/zh.dict").string();
}

std::string wb86Dict() {
  return fcitx::StandardPaths::global().locate(fcitx::StandardPathsType::Data, "sebtype/wb86.dict").string();
}

std::string jaDict() {
  return fcitx::StandardPaths::global().locate(fcitx::StandardPathsType::Data, "sebtype/ja.dict").string();
}

// SebType's Chinese and Japanese models (#495, #565), installed beside the tray icons; found in XDG's data
// folders, so the tests' unpacked RPM finds its own. ggml is built for AVX2 with FMA and F16C
// (linux/CMakeLists.txt's GGML_NATIVE=OFF): an older CPU types with the base engine alone rather than crash Fcitx5.
bool cpuSupportsGgml() {
  __builtin_cpu_init();
  return __builtin_cpu_supports("avx2") && __builtin_cpu_supports("fma") && __builtin_cpu_supports("f16c");
}

std::string chineseModel() {
  if (!cpuSupportsGgml()) return {};
  return fcitx::StandardPaths::global().locate(fcitx::StandardPathsType::Data, "sebtype/chinese.gguf").string();
}

std::string japaneseModel() {
  if (!cpuSupportsGgml()) return {};
  return fcitx::StandardPaths::global().locate(fcitx::StandardPathsType::Data, "sebtype/japanese.gguf").string();
}

// Whether Japanese migration has completed (or there is no legacy Mozc profile to migrate from).
// When false (e.g. standalone build without sebtype-configurator), leave halfWidthSpace unset so
// JapaneseEngine can still honor config1.db's migratedHalfWidthSpace() on startup and reloadConfig().
bool hasMigratedJapanese() {
  std::error_code ec;
  return fs::exists(jaUserDir() / ".mozc-migrated", ec) || !fs::is_directory(legacyMozcProfile(), ec);
}

// Initializes settings after running one-time legacy Rime/Mozc migration so upgraded settings take effect on first start.
Settings initSettings() {
  maybeMigrateLegacy();
  return readSettings(/*defaultJapanese=*/hasMigratedJapanese());
}

}  // namespace

std::unique_ptr<Engine> SebTypeEngine::makeEngine(Lang lang) {
  if (lang == Lang::English) return nullptr;  // keys go to the app as typed
  const fs::path zhDir = zhUserDir();
  if (lang == Lang::Chinese) {
    std::error_code ec;
    fs::create_directories(zhDir, ec);
    maybeMigrateLegacy();
    static const std::string model = chineseModel();
    const unsigned cpus = std::thread::hardware_concurrency();
    const int threads = cpus >= 16 ? 4 : cpus >= 4 ? 2 : 1;
    if (activeScheme_ == ChineseScheme::Wubi86) {
      WubiPaths wbPaths;
      wbPaths.dictFile = wb86Dict();
      wbPaths.userDir = zhDir.string();
      if (const std::string pyDict = zhDict(); !pyDict.empty()) {
        wbPaths.pinyinFallback = makePinyin({pyDict, 0, 0, zhDir.string(), /*touch=*/false});
      }
      if (!model.empty()) {
        // Load chinese.gguf on a background thread so Fcitx5's event loop never stalls on the first
        // ambiguous 4-letter Wubi code; lmScore returns {} until the model is ready.
        struct WubiLm {
          std::atomic<bool> ready{false};
          std::unique_ptr<zh_lm::Model> model;
          std::thread loader;
          WubiLm(std::string path, int threads) {
            loader = std::thread([this, path = std::move(path), threads] {
              try {
                model = std::make_unique<zh_lm::Model>(path, threads, /*polling=*/false);
              } catch (const std::exception &e) {
                FCITX_WARN() << "sebtype: Wubi zh_lm load failed: " << e.what();
              }
              ready.store(true, std::memory_order_release);
            });
          }
          ~WubiLm() {
            if (loader.joinable()) loader.join();
          }
        };
        auto lm = std::make_shared<WubiLm>(model, threads);
        wbPaths.lmScore = [lm](const std::string &context,
                               const std::vector<std::string> &texts) -> std::vector<float> {
          if (context.empty() || texts.size() < 2) return {};
          if (!lm->ready.load(std::memory_order_acquire) || !lm->model) return {};
          try {
            return lm->model->plain(context, texts);
          } catch (const std::exception &e) {
            FCITX_WARN() << "sebtype: Wubi zh_lm score failed: " << e.what();
            return {};
          }
        };
      }
      return makeWubi(std::move(wbPaths));
    }
    auto pinyin = makePinyin({zhDict(), 0, 0, zhDir.string(), /*touch=*/false});
    if (model.empty()) return pinyin;
    // OpenCC and readings come directly from PinyinEngine (zh.dict) when opencc/readings paths are empty (#564).
    // Two threads on >=4 CPUs, four on >=16 CPUs; polling disabled to avoid spinning cores (#666).
    ChineseModelPaths paths{model, /*opencc=*/"", threads};
    paths.polling = false;
    paths.nextWords = false;  // the box shows only while typing, as without the model
    paths.fieldText = false;  // the context is what was typed since the last key the app took itself
    paths.readings = "";      // PinyinEngine provides charReadings() directly from zh.dict
    // The model's list arrives on its worker: drawn from Fcitx5's loop, in the box as it is (#495).
    return withChineseModel(std::move(pinyin), paths, [this] {
      instance_->eventDispatcher().schedule([this] { modelReady(Lang::Chinese); });
    });
  }
  const fs::path jaDir = jaUserDir();
  std::error_code ec;
  fs::create_directories(jaDir, ec);
  maybeMigrateLegacy();
  JapanesePaths jaPaths;
  jaPaths.dictFile = jaDict();
  jaPaths.userDir = jaDir.string();
  jaPaths.legacyMozcDir = legacyMozcProfile();
  jaPaths.touch = false;
  auto ja = makeJapanese(jaPaths);
  static const std::string jaModel = japaneseModel();
  if (jaModel.empty()) return ja;
  JapaneseModelPaths jaModelPaths;
  jaModelPaths.model = jaModel;
  jaModelPaths.threads = 2;
  jaModelPaths.nextWords = false;  // the box shows only while typing, as without the model
  jaModelPaths.fieldText = false;  // the context is what was typed since the last key the app took itself
  jaModelPaths.polling = false;    // disable llama.cpp spin-polling on PC (#666)
  return withJapaneseModel(std::move(ja), jaModelPaths, [this] {
    instance_->eventDispatcher().schedule([this] { modelReady(Lang::Japanese); });
  });
}

namespace {

// The Configurator's Picnic theme (pc/configurator/src/linux.rs). While a popup shows, its theme.conf is the
// pill's and the box's waits beside it (theme.box), so a restart after a crash puts the box's back.
fs::path picnicDir() {
  return fcitx::StandardPaths::global().userDirectory(fcitx::StandardPathsType::PkgData) / "themes" /
         "sebtype-picnic";
}
fs::path picnicTheme() { return picnicDir() / "theme.conf"; }
fs::path picnicBox() { return picnicDir() / "theme.box"; }

// The Configurator writes Picnic's files under the same lock (linux.rs, set_candidates), so neither swaps a
// theme.conf the other is writing (#628). Taken where the folder is: without it there is no Picnic to swap.
struct PicnicLock {
  int fd = ::open((picnicDir() / "theme.lock").c_str(), O_RDWR | O_CREAT | O_CLOEXEC, 0644);
  PicnicLock() {
    if (fd >= 0) ::flock(fd, LOCK_EX);
  }
  ~PicnicLock() {
    if (fd >= 0) ::close(fd);
  }
};

Lang langFromId(const std::string &id) {
  for (Lang l : {Lang::English, Lang::Chinese, Lang::Japanese})
    if (id == langId(l)) return l;
  return Lang::English;
}

class Word final : public fcitx::CandidateWord {
 public:
  Word(SebTypeEngine *engine, int index, const Candidate &c) : engine_(engine), index_(index) {
    setText(fcitx::Text(c.text));
    if (!c.comment.empty()) setComment(fcitx::Text(c.comment));
  }
  void select(fcitx::InputContext *ic) const override {
    engine_->core().select(index_);
    engine_->update(ic);
  }

 private:
  SebTypeEngine *engine_;
  int index_;
};

// One page from the core; the window's direction is classicui's (the Configurator's setting).
class List final : public fcitx::CandidateList, public fcitx::PageableCandidateList {
 public:
  List(SebTypeEngine *engine, fcitx::InputContext *ic, const Page &page)
      : engine_(engine), ic_(ic), cursor_(page.cursor), hasPrev_(page.hasPrev), hasNext_(page.hasNext) {
    setPageable(this);
    for (size_t i = 0; i < page.items.size(); ++i) {
      words_.push_back(std::make_unique<Word>(engine, static_cast<int>(i), page.items[i]));
      // Windows' "1." (#447): the core's labels end in a space, Rime's as "1 " and Mozc's as "1. ".
      std::string label = i < page.labels.size() ? page.labels[i] : "";
      while (!label.empty() && label.back() == ' ') label.pop_back();
      if (!label.empty() && label.back() != '.') label += '.';
      labels_.emplace_back(label.empty() ? label : label + " ");
    }
  }
  const fcitx::Text &label(int idx) const override { return labels_.at(idx); }
  const fcitx::CandidateWord &candidate(int idx) const override { return *words_.at(idx); }
  int size() const override { return static_cast<int>(words_.size()); }
  int cursorIndex() const override { return cursor_; }
  fcitx::CandidateLayoutHint layoutHint() const override { return fcitx::CandidateLayoutHint::NotSet; }
  bool hasPrev() const override { return hasPrev_; }
  bool hasNext() const override { return hasNext_; }
  void prev() override { page(false); }
  void next() override { page(true); }
  bool usedNextBefore() const override { return true; }

 private:
  void page(bool next) {
    engine_->core().changePage(next);
    engine_->update(ic_);
  }
  SebTypeEngine *engine_;
  fcitx::InputContext *ic_;
  std::vector<std::unique_ptr<Word>> words_;
  std::vector<fcitx::Text> labels_;
  int cursor_;
  bool hasPrev_, hasNext_;
};

uint32_t coreMods(fcitx::KeyStates s) {
  uint32_t m = 0;
  if (s.test(fcitx::KeyState::Shift)) m |= mod::Shift;
  if (s.test(fcitx::KeyState::CapsLock)) m |= mod::Lock;
  if (s.test(fcitx::KeyState::Ctrl)) m |= mod::Ctrl;
  if (s.test(fcitx::KeyState::Alt)) m |= mod::Alt;
  if (s.test(fcitx::KeyState::Super) || s.test(fcitx::KeyState::Super2)) m |= mod::Super;
  // X11 reports currently held mouse buttons in KeyStates (catches Shift+Drag / Drag+Shift; Wayland IM
  // protocols do not carry pointer state, though clicks that reset/blur the IC still disarm Shift in reset()).
  if (s.test(fcitx::KeyState::MousePressed)) m |= mod::NoTap;
  return m;
}

// Where the popup can go. Fcitx5 places it at the cursor the app gave, and at the screen's top-left corner
// when there is none (#446: Win+Space in a window with no text field; #717: unfocused Wayland IC or bogus
// cursor rect); the tray's icon says the switch then. On Wayland's input method protocols the compositor
// places it while the input context has focus, and the app's cursor is never Fcitx5's.
bool hasCaret(fcitx::InputContext *ic) {
  if (!ic->hasFocus() || ic->capabilityFlags().test(fcitx::CapabilityFlag::Disable)) return false;
  if (ic->frontendName().starts_with("wayland")) return true;
  const fcitx::Rect r = ic->cursorRect();
  if (r == fcitx::Rect()) return false;
  if (r.left() == 0 && r.top() == 0 && r.width() <= 1 && r.height() <= 1) return false;
  if (r.left() == -1 && r.top() == -1) return false;
  return true;
}

// The app whose language an input context has (#665): its program, as Fcitx5's per-program input state, or the
// input context itself when the frontend can't name the program.
std::string appOf(fcitx::InputContext *ic) {
  if (!ic->program().empty()) return ic->program();
  const auto &uuid = ic->uuid();
  return "ic:" + std::string(uuid.begin(), uuid.end());
}

// What a panel shows, to draw it only when that changed: its texts with their formats and cursors, its popup and
// its page.
std::string drawn(const fcitx::InputPanel &panel) {
  std::string s;
  const auto add = [&s](const fcitx::Text &t) {
    for (size_t i = 0; i < t.size(); ++i)
      s += t.stringAt(static_cast<int>(i)) + '\x1f' + std::to_string(t.formatAt(static_cast<int>(i)).toInteger()) + '\x1f';
    s += std::to_string(t.cursor()) + '\x1e';
  };
  add(panel.preedit());
  add(panel.clientPreedit());
  add(panel.auxUp());
  add(panel.auxDown());
  add(panel.overlayMessage());  // the popup (#387)
  if (const auto list = panel.candidateList()) {
    for (int i = 0; i < list->size(); ++i) {
      add(list->label(i));
      add(list->candidate(i).text());
      add(list->candidate(i).comment());
    }
    s += std::to_string(list->cursorIndex());
    if (const auto *pages = list->toPageable()) s += std::to_string(pages->hasPrev()) + std::to_string(pages->hasNext());
  }
  return s;
}

}  // namespace

// Nothing typed in a password field or one the app calls sensitive is learned (#270), and the field keeps
// what was learned before. Qt's ImhSensitiveData and text-input-v3's sensitive hint arrive as Sensitive:
// Chromium sets it in incognito windows on Wayland. Firefox's private windows set no hint on Linux, and
// fcitx5-gtk drops GTK's private hint.
void SebTypeEngine::followField(fcitx::InputContext *ic) {
  const bool learning = !ic->capabilityFlags().testAny(fcitx::CapabilityFlag::PasswordOrSensitive);
  if (learning != core_->fieldLearning()) core_->setField(Field::Text, learning);
}

std::tuple<std::string, bool, bool, std::string> Service::state() {
  auto &core = engine_->core();
  return {langId(core.language()), core.latin(), core.alternate(), SebTypeEngine::iconName(core.icon())};
}

std::string Service::forget(const std::string &id) {
  if (id != "zh" && id != "ja") return "no language to forget: '" + id + "' (zh or ja)";  // English learns nothing
  return engine_->forget(langFromId(id));
}

void Service::setLanguage(const std::string &id) {
  engine_->core().selectLanguage(langFromId(id));
  engine_->update(engine_->instance()->mostRecentInputContext());
}

SebTypeEngine::SebTypeEngine(fcitx::Instance *instance) : instance_(instance) {
  Settings initial = initSettings();
  activeScheme_ = initial.chineseScheme;
  core_ = std::make_unique<Core>([this](Lang l) { return makeEngine(l); }, std::move(initial));
  core_->setUiLanguage(systemLanguage());
  setPill("");
  icGone_ = instance_->watchEvent(fcitx::EventType::InputContextDestroyed, fcitx::EventWatcherPhase::Default,
                                  [this](fcitx::Event &event) {
                                    auto *ic = static_cast<fcitx::InputContextEvent &>(event).inputContext();
                                    if (ic->program().empty()) core_->forgetApp(appOf(ic));
                                  });
  // Fcitx5's own showInputMethodInformation (focus-in, group/layout change, switch events) bypasses hasCaret
  // and Picnic's pill and pops up "English"/"中文" unprompted, often at (0, 0) (#717). SebType shows its own
  // notices via showCustomInputMethodInformation; before flush() draws it, restore an active SebType popup if
  // Fcitx5 overwrote it, and clear any other foreign overlayMessage.
  uiWatch_ = instance_->watchEvent(
      fcitx::EventType::InputContextUpdateUI, fcitx::EventWatcherPhase::Default, [this](fcitx::Event &event) {
        auto &ui = static_cast<fcitx::InputContextUpdateUIEvent &>(event);
        if (ui.component() != fcitx::UserInterfaceComponent::InputPanel) return;
        auto *ic = ui.inputContext();
        if (!ic || instance_->inputMethod(ic) != "sebtype") return;
        auto &panel = ic->inputPanel();
        if (panel.overlayMessage().empty()) return;
        if (ic == shownIc_.get() && fcitx::now(CLOCK_MONOTONIC) < shownUntil_ && hasCaret(ic) && !shown_.empty()) {
          if (panel.overlayMessage().toString() != shown_) panel.setOverlayMessage(fcitx::Text(shown_));
          return;
        }
        panel.setOverlayMessage(fcitx::Text());
      });
  // If a client invalidates its cursor rect while a popup is showing, hide it immediately before classicui
  // repositions the window to (0, 0) (#717).
  cursorWatch_ = instance_->watchEvent(
      fcitx::EventType::InputContextCursorRectChanged, fcitx::EventWatcherPhase::PreInputMethod,
      [this](fcitx::Event &event) {
        auto *ic = static_cast<fcitx::InputContextEvent &>(event).inputContext();
        if (ic && ic == shownIc_.get() && !hasCaret(ic)) hidePopup(ic, /*immediate=*/true);
      });
  if (auto *dbus = instance_->addonManager().addon("dbus")) {
    auto *bus = dbus->call<fcitx::IDBusModule::bus>();
    service_ = std::make_unique<Service>(this);
    bus->addObjectVTable("/sebtype", "org.sebtype.Core1", *service_);
  }
}

SebTypeEngine::~SebTypeEngine() { setPill(""); }

// The entry's language is the current one (en, zh or ja), as keyboard-us's, rime's and mozc's were: classicui
// gives it to Pango (UseInputMethodLanguageToDisplayText), which picks the Chinese or Japanese forms of a glyph.
fcitx::InputMethodEntry SebTypeEngine::entry() const {
  fcitx::InputMethodEntry entry("sebtype", "SebType", langId(core_->language()), "sebtype");
  entry.setIcon(iconName("en")).setLabel("SebType");
  return entry;
}

std::vector<fcitx::InputMethodEntry> SebTypeEngine::listInputMethods() {
  std::vector<fcitx::InputMethodEntry> entries;
  entries.push_back(entry());
  return entries;
}

void SebTypeEngine::keyEvent(const fcitx::InputMethodEntry &, fcitx::KeyEvent &event) {
  followField(event.inputContext());
  const auto &raw = event.rawKey();
  // 日本語's undo of a commit (#376) deletes it only where the app gives the text before the cursor, and so can
  // delete it too.
  if (auto *ic = event.inputContext(); raw.sym() == FcitxKey_BackSpace && raw.states().test(fcitx::KeyState::Ctrl) &&
                                       !event.isRelease() &&
                                       ic->capabilityFlags().test(fcitx::CapabilityFlag::SurroundingText)) {
    const auto &st = ic->surroundingText();
    if (st.isValid()) {
      const std::string &text = st.text();
      const auto cursor = std::min<size_t>(st.cursor(), fcitx::utf8::length(text));
      core_->setContext(text.substr(0, fcitx::utf8::ncharByteLength(text.begin(), cursor)), {},
                        st.anchor() != st.cursor());
    }
  }
  const Key key{static_cast<uint32_t>(raw.sym()), coreMods(raw.states()), event.isRelease()};
  if (typesText(key)) shownUntil_ = 0;  // typing ends the popup at once (#449)
  if (core_->key(key)) event.filterAndAccept();
  update(event.inputContext());
}

void SebTypeEngine::activate(const fcitx::InputMethodEntry &, fcitx::InputContextEvent &event) {
  // Core::focusApp() resets Shift-English on app switches (including between two Chinese apps) while
  // preserving Shift-English across fields, menus, and find bars within the same app (#778), and always
  // disarms any pending Shift press.
  core_->focusApp(appOf(event.inputContext()));
  followField(event.inputContext());
  bool explicitSwitch = false;
  if (event.type() == fcitx::EventType::InputContextSwitchInputMethod) {
    const auto &sw = static_cast<const fcitx::InputContextSwitchInputMethodEvent &>(event);
    const bool userSwitch = !sw.oldInputMethod().empty() && sw.oldInputMethod() != "sebtype" &&
                            sw.reason() != fcitx::InputMethodSwitchedReason::GroupChange &&
                            sw.reason() != fcitx::InputMethodSwitchedReason::CapabilityChanged;
    if (userSwitch) {
      core_->endLatin(core_->language());  // switching into SebType from another IM starts fresh (#489)
    }
    const auto &list = instance_->inputMethodManager().currentGroup().inputMethodList();
    const bool isFirst = !list.empty() && list.front().name() == "sebtype";
    explicitSwitch = userSwitch && (!isFirst || instance_->globalConfig().showFirstInputMethodInformation());
  }
  update(event.inputContext(), explicitSwitch);
}

bool SebTypeEngine::preeditInPanel(fcitx::InputContext *ic) const {
  return (core_->language() == Lang::Chinese && core_->settings().pinyinRow) ||
         !ic->capabilityFlags().test(fcitx::CapabilityFlag::Preedit);
}

// Focus moving away, the app's reset (a click elsewhere in the text) or another input method types in what is
// being typed (#277): the app, or Fcitx5 for it, types in the preedit it shows (update() marks what it leaves
// out), so the core only drops it. A preedit in Fcitx5's own panel SebType types in itself.
void SebTypeEngine::reset(const fcitx::InputMethodEntry &, fcitx::InputContextEvent &event) {
  if (preeditInPanel(event.inputContext())) core_->focusOut();
  else core_->clear();
  update(event.inputContext());
}

// The popup stays with the app it was for: the next app's panel would show it again (update's reshown).
void SebTypeEngine::deactivate(const fcitx::InputMethodEntry &entry, fcitx::InputContextEvent &event) {
  hidePopup(event.inputContext());
  reset(entry, event);
}

std::string SebTypeEngine::subModeIconImpl(const fcitx::InputMethodEntry &, fcitx::InputContext &) {
  return iconName(core_->icon());
}

std::string SebTypeEngine::subModeLabelImpl(const fcitx::InputMethodEntry &, fcitx::InputContext &) {
  return langName(core_->language());
}

std::string SebTypeEngine::subMode(const fcitx::InputMethodEntry &, fcitx::InputContext &) {
  return langName(core_->language());
}

void SebTypeEngine::reloadConfig() {
  const Settings next = readSettings(/*defaultJapanese=*/hasMigratedJapanese());
  const bool schemeChanged = next.chineseScheme != activeScheme_;
  activeScheme_ = next.chineseScheme;
  if (schemeChanged) {
    if (auto *zh = core_->running(Lang::Chinese)) zh->save();
    core_->stop(Lang::Chinese);
    waiting_ = waitOver_ = false;
    if (waitEnd_) waitEnd_->setEnabled(false);
  }
  core_->setSettings(next);
  if (auto *ja = core_->running(Lang::Japanese)) {
    ja->save();
    ja->deploy();
  }
  update(instance_->mostRecentInputContext());
}

// Fcitx5's autosave and the sync's Save (#373): compacts WALs to disk once typing is idle.
// Fcitx5's own save before it exits is done at once.
void SebTypeEngine::save() {
  if (instance_->exiting()) return core_->forEachEngine([](Engine &e) { e.save(); });
  whenIdle(Core::Chore::Save, [this] { core_->forEachEngine([](Engine &e) { e.save(); }); });
}

// The Configurator's changes reload user stores at once. A sync's pull asks with -when-idle: those wait
// until typing is idle (#373). Legacy "mozc" / "mozc-when-idle" paths stay accepted alongside "japanese".
void SebTypeEngine::setSubConfig(const std::string &path, const fcitx::RawConfig &) {
  const auto deploy = [this] {
    core_->engine(Lang::Chinese);
    // Flush unsaved Japanese bigrams/WAL before generic deploy reloads every running engine.
    if (auto *ja = core_->running(Lang::Japanese)) ja->save();
    core_->forEachEngine([](Engine &e) { e.deploy(); });
    updateStatus(instance_->mostRecentInputContext());
  };
  const auto reloadJapanese = [this] {
    if (auto *ja = core_->running(Lang::Japanese)) {
      ja->save();
      ja->deploy();
    }
    update(instance_->mostRecentInputContext());
  };
  if (path == "deploy") deploy();
  else if (path == "mozc" || path == "japanese") reloadJapanese();
  else if (path == "deploy-when-idle") whenIdle(Core::Chore::Deploy, deploy);
  else if (path == "mozc-when-idle" || path == "japanese-when-idle")
    whenIdle(Core::Chore::ReloadJapanese, reloadJapanese);
}

void SebTypeEngine::whenIdle(Core::Chore chore, std::function<void()> work) {
  core_->whenIdle(chore, std::move(work));
  if (chores_) {
    chores_->setNextInterval(0);
    chores_->setOneShot();
    return;
  }
  chores_ = instance_->eventLoop().addTimeEvent(
      CLOCK_MONOTONIC, fcitx::now(CLOCK_MONOTONIC), 0, [this](fcitx::EventSourceTime *source, uint64_t) {
        if (core_->runChores()) {
          source->setNextInterval(1000000);
          source->setOneShot();
        }
        return true;
      });
}

std::string SebTypeEngine::forget(Lang lang) {
  Engine *e = core_->engine(lang);
  if (lang == Lang::Japanese) {
    // Flush and reload first so any peer snapshot already written on disk by sync (awaiting idle
    // reload) is loaded and watermarked by forget() too.
    e->save();
    e->deploy();
  }
  e->forget();
  std::string err = e->forgetError();
  // When forgetting 中文 while in Pinyin mode, also forget any Wubi 86 learned store so switching to Wubi
  // later never resurrects forgotten phrases (WubiEngine::forget already clears both Wubi and its Pinyin fallback).
  if (lang == Lang::Chinese && activeScheme_ == ChineseScheme::Pinyin) {
    const fs::path zhDir = zhUserDir();
    std::error_code ec;
    const bool hasWubi = fs::exists(zhDir / "wb86_learned.tsv", ec) || fs::exists(zhDir / "wb86_learned.wal", ec) ||
                         fs::exists(zhDir / "wb86_learned.forgotten", ec);
    if (hasWubi) {
      // Empty dictFile skips loading wb86.dict into memory; WubiStore still takes its profile lock,
      // persists wb86_learned.forgotten watermarks, and deletes wb86_learned.{tsv,wal}.
      auto wb = makeWubi({"", 0, 0, zhDir.string()});
      wb->forget();
      if (err.empty()) err = wb->forgetError();
    }
  }
  update(instance_->mostRecentInputContext());
  updateStatus(instance_->mostRecentInputContext());
  return err;
}

void SebTypeEngine::update(fcitx::InputContext *ic, bool showCurrent) {
  // Fcitx5 has no setter for an entry's language, so the entry it keeps is replaced in place.
  if (const auto *current = instance_->inputMethodManager().entry("sebtype");
      current && current->languageCode() != langId(core_->language()))
    const_cast<fcitx::InputMethodEntry &>(*current) = entry();
  const auto &config = instance_->globalConfig();
  if (showCurrent) core_->announce();
  auto notice = core_->takeNotice(config.compactInputMethodInformation());
  if (ic) {
    auto &panel = ic->inputPanel();
    const uint64_t now = fcitx::now(CLOCK_MONOTONIC);
    if (!config.showInputMethodInformation() || !hasCaret(ic)) notice.clear();
    // 日本語's undo of a commit (Ctrl+Backspace) deletes it: the characters before the cursor.
    const int deleteBefore = core_->takeEdit().deleteBefore;
    const std::string commit = core_->takeCommit();
    const bool app = deleteBefore || !commit.empty() || !notice.empty();  // the app's text, or the popup: at once
    // The preedit's text: in the panel (the pinyin row) or the app's own (the client preedit).
    const auto preeditText = [&](bool pinyinRow) {
      const Preedit p = core_->preedit();
      // What focus moving away types in leaves out some of what shows (Rime's spaces between syllables): those
      // bytes don't commit. It is the rest of the preedit, in order.
      const std::string typed = core_->unfinished();
      size_t at = 0;
      fcitx::Text text;
      for (const auto &s : p.segments) {
        fcitx::TextFormatFlags flags;
        if (s.underline && !pinyinRow) flags |= fcitx::TextFormatFlag::Underline;
        if (s.highlight) flags |= fcitx::TextFormatFlag::HighLight;
        for (size_t from = 0, to; from < s.text.size(); from = to) {
          const bool kept = at < typed.size() && s.text[from] == typed[at];
          for (to = from; to < s.text.size() && (at < typed.size() && s.text[to] == typed[at]) == kept; ++to)
            if (kept) ++at;
          text.append(s.text.substr(from, to - from), kept ? flags : flags | fcitx::TextFormatFlag::DontCommit);
        }
      }
      // The pinyin row is Windows' (#447): no underline, nor the cursor Rime keeps at the start.
      text.setCursor(pinyinRow ? -1 : p.cursor);
      return text;
    };
    // The list a key's change gets is coming (中文's model): until it does the panel shows what it showed, then
    // the key's pinyin and list together, as the reference keyboards draw a key once and never reorder its list
    // (#694). Not past kListWait, which only a machine short of CPU takes.
    constexpr uint64_t hold = std::chrono::microseconds(kListWait).count();
    if (Engine *e = core_->running(core_->language()); !app && e && e->listComing() && !waitOver_) {
      if (!waiting_) {
        waiting_ = true;
        if (!waitEnd_) {
          // Due within a millisecond: sd-event's default slack is 250 ms.
          waitEnd_ = instance_->eventLoop().addTimeEvent(CLOCK_MONOTONIC, now + hold, 1000, [this](fcitx::EventSourceTime *, uint64_t) {
            auto *ic = instance_->mostRecentInputContext();
            if (ic && ic->hasFocus()) {
              waitOver_ = true;
              update(ic);
            } else {
              waiting_ = false;  // focus went: its change drew the panel
            }
            return true;
          });
        } else {
          waitEnd_->setNextInterval(hold);
          waitEnd_->setOneShot();
        }
      }
      // Only the panel waits: the app's own preedit is its text, which focus moving away commits, so it takes
      // the key at once.
      if (!preeditInPanel(ic)) {
        panel.setClientPreedit(preeditText(false));
        ic->updatePreedit();
      }
      return updateStatus(ic);
    }
    waiting_ = waitOver_ = false;
    if (waitEnd_) waitEnd_->setEnabled(false);
    const std::string before = drawn(panel);
    panel.reset();
    const bool inPanel = preeditInPanel(ic), pinyinRow = inPanel && core_->language() == Lang::Chinese;
    const fcitx::Text text = preeditText(pinyinRow);
    if (inPanel) panel.setPreedit(text);
    else panel.setClientPreedit(text);
    const auto aux = core_->aux();
    const Page page = core_->page();
    if (!aux.empty()) panel.setAuxUp(fcitx::Text(inPanel && !text.empty() ? aux + " " : aux));
    // Windows' box keeps its top row, with the page arrows, over candidates alone (#447).
    else if (!page.empty() && (!inPanel || text.empty())) panel.setAuxUp(fcitx::Text(" "));
    if (!page.empty()) panel.setCandidateList(std::make_unique<List>(this, ic, page));
    // The key's release resets the panel too: a popup still showing over an empty panel stays for its
    // second (Fcitx5 hides it only while it is the panel's sole text). A new popup replaces it: Fcitx5
    // shows its popup (the overlay message) only over an empty panel (#387).
    const bool reshown = notice.empty() && aux.empty() && page.empty() && core_->preedit().segments.empty() &&
                         now < shownUntil_ && ic == shownIc_.get() && hasCaret(ic);
    if (reshown) {
      panel.setAuxUp(fcitx::Text(shown_));
      hidePopupLater(ic);
    }
    setPill(reshown || !notice.empty() ? core_->icon() : "");
    if (deleteBefore) ic->deleteSurroundingText(-deleteBefore, deleteBefore);
    if (!commit.empty()) ic->commitString(commit);
    if (app || drawn(panel) != before) {
      ic->updatePreedit();
      ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
    }
    if (!notice.empty()) {
      shown_ = notice;
      shownIc_ = ic->watch();
      shownUntil_ = now + 1000000;
      instance_->showCustomInputMethodInformation(ic, notice);
      hidePopupLater(ic);
    }
  }
  updateStatus(ic);
}

void SebTypeEngine::modelReady(Lang lang) {
  auto *ic = instance_->mostRecentInputContext();
  if (ic && ic->hasFocus() && core_->language() == lang && core_->running(lang)) update(ic);
}

void SebTypeEngine::hidePopupLater(fcitx::InputContext *ic) {
  hide_ = instance_->eventLoop().addTimeEvent(
      CLOCK_MONOTONIC, shownUntil_, 0, [this, ref = ic->watch()](fcitx::EventSourceTime *, uint64_t) {
        hidePopup(ref.get());
        return true;
      });
}

void SebTypeEngine::hidePopup(fcitx::InputContext *ic, bool immediate) {
  shownUntil_ = 0;
  shownIc_.unwatch();
  setPill("");
  if (!ic || shown_.empty()) return;
  auto &panel = ic->inputPanel();
  bool changed = false;
  if (panel.auxUp().toString() == shown_) {
    panel.setAuxUp(fcitx::Text());
    changed = true;
  }
  if (panel.overlayMessage().toString() == shown_) {
    panel.setOverlayMessage(fcitx::Text());
    changed = true;
  }
  if (changed) ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel, immediate);
}

// Fcitx5's theme has one content margin for every popup, so its left one, the pig's room, would stay blank
// beside a popup too low for the pig (#476). Windows' popup is the text with its 12 px margin round it
// (candidate_layout.cpp): 9 here, with the 3 px TextMargin. The pill is the box's cream and ink, its border the
// tray key's base colour (pc/icons/build.py). Fcitx5 reads a
// theme only from its file, and its classicui.conf stays as it is; Picnic's file is swapped and classicui
// reloads it before it draws.
void SebTypeEngine::setPill(const std::string &icon) {
  if (icon == pill_) return;
  pill_ = icon;
  auto *ui = instance_->addonManager().addon("classicui");
  std::error_code ec;
  const PicnicLock lock;
  // theme.conf itself says whether it is the pill's, not this process: one the Configurator wrote during a
  // popup stays, its theme.box gone, and after a crash the next start finds the pill and the box (#628). One
  // it can't read keeps the box's, which goes back.
  const std::string current = readFile(picnicTheme());
  const bool pill = current.empty() || current.find("Image=pill.svg") != std::string::npos;
  if (icon.empty()) {
    if (!fs::exists(picnicBox())) return;
    if (!pill) {
      fs::remove(picnicBox(), ec);
      return;
    }
    fs::rename(picnicBox(), picnicTheme(), ec);
  } else {
    fcitx::RawConfig config;
    if (!ui || instance_->currentUI() != "classicui" || !ui->getConfig()) return;
    ui->getConfig()->save(config);
    const auto *theme = config.valueByPath("Theme");
    if (!theme || *theme != "sebtype-picnic") return;
    if (!pill && !writeFile(picnicBox(), current)) return;
    const std::string box = readFile(picnicBox()), panel = readFile(picnicDir() / "panel.svg");
    if (box.empty() || panel.empty()) return;
    char stroke[24];
    std::snprintf(stroke, sizeof stroke, "stroke=\"#%06x\"", keycap::base(icon));
    const std::regex margin(R"((\[InputPanel/ContentMargin\]\nLeft=)\d+(\nRight=)\d+)");
    if (!writeFile(picnicDir() / "pill.svg", std::regex_replace(panel, std::regex(R"(stroke="#\w+")"), stroke)) ||
        !writeFile(picnicTheme(), std::regex_replace(std::regex_replace(box, margin, "$019$029"),
                                                     std::regex("Image=panel.svg"), "Image=pill.svg")))
      return;
  }
  if (!ec && ui) ui->reloadConfig();
}

void SebTypeEngine::updateStatus(fcitx::InputContext *ic) {
  const auto icon = core_->icon();
  if (ic && icon != lastIcon_) {
    lastIcon_ = icon;
    ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
  }
  if (auto *tray = dynamic_cast<NotificationItem *>(instance_->addonManager().addon("notificationitem"))) tray->update();
  if (!icon.ends_with("-wait") || (poll_ && poll_->isEnabled())) return;
  if (poll_) {
    poll_->setNextInterval(500000);
    poll_->setOneShot();
    return;
  }
  poll_ = instance_->eventLoop().addTimeEvent(
      CLOCK_MONOTONIC, fcitx::now(CLOCK_MONOTONIC) + 500000, 0, [this](fcitx::EventSourceTime *source, uint64_t) {
        updateStatus(instance_->mostRecentInputContext());
        if (core_->icon().ends_with("-wait")) {
          source->setNextInterval(500000);
          source->setOneShot();
        } else {
          hidePopup(instance_->mostRecentInputContext());  // its "getting ready" is over
        }
        return true;
      });
}

class SebTypeFactory : public fcitx::AddonFactory {
  fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
    return new SebTypeEngine(manager->instance());
  }
};

}  // namespace sebtype

FCITX_ADDON_FACTORY_V2(sebtype, sebtype::SebTypeFactory)
