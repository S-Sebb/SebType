// SebType standalone Linux daemon host adapter over sebtype::Core. Apache-2.0, SebType.
#include "app.h"
#include "ui/popup_controller.h"

#include <sebtype/hosts.h>
#include <zh_lm.h>

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <sstream>
#include <thread>

#include <fcntl.h>
#include <sys/eventfd.h>
#include <sys/wait.h>
#include <unistd.h>

namespace sebtype::daemon {

namespace {

namespace fs = std::filesystem;

std::string envOr(const char *name, const std::string &fallback) {
  const char *v = std::getenv(name);
  return (v && *v) ? std::string(v) : fallback;
}

fs::path xdgConfigHome() { return envOr("XDG_CONFIG_HOME", envOr("HOME", "") + "/.config"); }
fs::path xdgDataHome() { return envOr("XDG_DATA_HOME", envOr("HOME", "") + "/.local/share"); }

std::string readFile(const fs::path &path) {
  std::ifstream f(path);
  if (!f) return {};
  std::ostringstream s;
  s << f.rdbuf();
  return s.str();
}

std::vector<fs::path> splitPaths(const std::string &colonList) {
  std::vector<fs::path> out;
  size_t pos = 0;
  while (pos <= colonList.size()) {
    size_t colon = colonList.find(':', pos);
    if (colon == std::string::npos) colon = colonList.size();
    if (colon > pos) out.emplace_back(colonList.substr(pos, colon - pos));
    if (colon == colonList.size()) break;
    pos = colon + 1;
  }
  return out;
}

fs::path legacyMozcProfile() {
  fs::path old = fs::path(envOr("HOME", "")) / ".mozc";
  std::error_code ec;
  return fs::is_directory(old, ec) ? old : (xdgConfigHome() / "mozc");
}

bool isUtf8Continuation(char c) { return (static_cast<unsigned char>(c) & 0xc0u) == 0x80u; }

std::string utf8Head(std::string_view s, size_t maxBytes) {
  if (s.size() <= maxBytes) return std::string(s);
  size_t n = maxBytes;
  while (n > 0 && isUtf8Continuation(s[n])) --n;
  return std::string(s.substr(0, n));
}

}  // namespace

SurroundingContext extractSurroundingContext(std::string_view text, uint32_t cursorBytes, uint32_t anchorBytes,
                                             size_t maxBeforeBytes, size_t maxAfterBytes) {
  const size_t cursor = std::min<size_t>(cursorBytes, text.size());
  const size_t anchor = std::min<size_t>(anchorBytes, text.size());
  size_t start = std::min(cursor, anchor);
  size_t end = std::max(cursor, anchor);
  while (start > 0 && start < text.size() && isUtf8Continuation(text[start])) --start;
  while (end < text.size() && isUtf8Continuation(text[end])) ++end;

  SurroundingContext out;
  out.before = RecentContext::utf8Tail(text.substr(0, start), maxBeforeBytes);
  out.after = utf8Head(text.substr(end), maxAfterBytes);
  out.selection = (cursor != anchor);
  return out;
}

SebTypeApp::SebTypeApp(sd_event *event, AppOptions options)
    : event_(event), options_(std::move(options)) {
  if (!options_.configDir.empty() || !options_.dataDir.empty()) {
    options_.allowLegacyMigration = false;
  }

  lmEventFd_ = ::eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
  if (lmEventFd_ >= 0 && event_) {
    sd_event_add_io(event_, &lmEventSource_, lmEventFd_, EPOLLIN, &SebTypeApp::onLmEventFd, this);
  }

  maybeMigrateLegacy();
  Settings initial = readSettings(/*defaultJapanese=*/hasMigratedJapanese());
  activeScheme_ = initial.chineseScheme;
  core_ = std::make_unique<Core>([this](Lang l) { return makeEngine(l); }, std::move(initial));
  uiLanguage_ = systemLanguage();
  core_->setUiLanguage(uiLanguage_);
  lastIcon_ = core_->icon();
  lastLang_ = core_->language();
  lastAlternate_ = core_->alternate();
}

SebTypeApp::~SebTypeApp() {
  shutdown();
  // Destroy Core and join all engine worker threads before closing eventfd / sd-event sources.
  core_.reset();
  if (lmEventSource_) sd_event_source_unref(lmEventSource_);
  if (waitTimer_) sd_event_source_unref(waitTimer_);
  if (pollTimer_) sd_event_source_unref(pollTimer_);
  if (choresTimer_) sd_event_source_unref(choresTimer_);
  if (quitDefer_) sd_event_source_unref(quitDefer_);
  if (lmEventFd_ >= 0) ::close(lmEventFd_);
}

fs::path SebTypeApp::configDir() const {
  if (!options_.configDir.empty()) return options_.configDir;
  return xdgConfigHome() / "sebtype";
}

fs::path SebTypeApp::settingsPath() const { return configDir() / "sebtype.conf"; }

fs::path SebTypeApp::userDataDir() const {
  if (!options_.dataDir.empty()) return options_.dataDir;
  return xdgDataHome() / "sebtype";
}

fs::path SebTypeApp::zhUserDir() const { return userDataDir() / "chinese"; }
fs::path SebTypeApp::jaUserDir() const { return userDataDir() / "japanese"; }

std::string SebTypeApp::locateAsset(const std::string &relativeName) const {
  std::error_code ec;
  auto check = [&](const fs::path &candidate) -> std::string {
    if (!candidate.empty() && fs::exists(candidate, ec)) return candidate.string();
    return {};
  };

  if (!options_.dataDir.empty()) {
    if (auto p = check(fs::path(options_.dataDir) / relativeName); !p.empty()) return p;
    if (auto p = check(fs::path(options_.dataDir) / "sebtype" / relativeName); !p.empty()) return p;
  }
  for (const auto &dir : splitPaths(envOr("XDG_DATA_DIRS", "/usr/local/share:/usr/share"))) {
    if (auto p = check(dir / "sebtype" / relativeName); !p.empty()) return p;
  }
  if (auto p = check(fs::path("/usr/share/sebtype") / relativeName); !p.empty()) return p;
  return {};
}

fs::path SebTypeApp::trayIconDir() const {
  if (std::string p = locateAsset("tray"); !p.empty()) return p;
  return "/usr/share/sebtype/tray";
}

Settings SebTypeApp::readSettings(bool defaultJapanese) const {
  Settings s = Settings::parse(readFile(settingsPath()));
  // Default omitted [Chinese] and [Japanese] keys explicitly so reverting a setting back to default
  // in sebtype.conf updates running engines on reloadConfig().
  if (!s.traditional) s.traditional = false;
  if (!s.fullWidthPunctuation) s.fullWidthPunctuation = true;
  if (!s.emoji) s.emoji = true;
  if (defaultJapanese && !s.halfWidthSpace) s.halfWidthSpace = false;
  return s;
}

bool SebTypeApp::hasMigratedJapanese() const {
  if (!options_.allowLegacyMigration) return true;
  std::error_code ec;
  return fs::exists(jaUserDir() / ".mozc-migrated", ec) || !fs::is_directory(legacyMozcProfile(), ec);
}

void SebTypeApp::maybeMigrateLegacy() {
  if (!options_.allowLegacyMigration || legacyMigrationTried_) return;
  legacyMigrationTried_ = true;

  std::error_code ec;
  const fs::path zhDir = zhUserDir();
  const fs::path rimeDir = xdgDataHome() / "fcitx5" / "rime";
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
  const fs::path userBin = xdgDataHome() / "sebtype" / "configurator" / "sebtype-configurator";
  const fs::path bin = ::access(sysBin.c_str(), X_OK) == 0 ? sysBin
                       : (::access(userBin.c_str(), X_OK) == 0 ? userBin : fs::path{});
  if (bin.empty()) return;

  const std::string exe = bin.string();
  char argFlag[] = "--migrate-stores";
  char *const argv[] = {const_cast<char *>(exe.c_str()), argFlag, nullptr};
  const pid_t pid = ::fork();
  if (pid == 0) {
    sigset_t empty;
    sigemptyset(&empty);
    ::sigprocmask(SIG_SETMASK, &empty, nullptr);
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
      std::fprintf(stderr, "sebtype-im: legacy store migration timed out after 10 s; terminating child\n");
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
      std::fprintf(stderr, "sebtype-im: legacy store migration exited with status %d\n", status);
    }
  }
}

std::unique_ptr<Engine> SebTypeApp::makeEngine(Lang lang) {
  if (lang == Lang::English) return nullptr;

  if (lang == Lang::Chinese) {
    const fs::path zhDir = zhUserDir();
    std::error_code ec;
    fs::create_directories(zhDir, ec);
    maybeMigrateLegacy();
    const std::string model = locateAsset("chinese.sblm");
    const unsigned cpus = std::thread::hardware_concurrency();
    const int threads = cpus >= 16 ? 4 : cpus >= 4 ? 2 : 1;

    if (activeScheme_ == ChineseScheme::Wubi86) {
      WubiPaths wbPaths;
      wbPaths.dictFile = locateAsset("wb86.dict");
      wbPaths.userDir = zhDir.string();
      if (const std::string pyDict = locateAsset("zh.dict"); !pyDict.empty()) {
        wbPaths.pinyinFallback = makePinyin({pyDict, 0, 0, zhDir.string(), /*touch=*/false});
      }
      if (!model.empty()) {
        struct WubiLm {
          std::atomic<bool> ready{false};
          std::unique_ptr<zh_lm::Model> model;
          std::thread loader;
          WubiLm(std::string path, int nThreads) {
            loader = std::thread([this, path = std::move(path), nThreads] {
              try {
                model = std::make_unique<zh_lm::Model>(path, nThreads, /*polling=*/false);
              } catch (const std::exception &e) {
                std::fprintf(stderr, "sebtype-im: Wubi zh_lm load failed: %s\n", e.what());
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
            std::fprintf(stderr, "sebtype-im: Wubi zh_lm score failed: %s\n", e.what());
            return {};
          }
        };
      }
      return makeWubi(std::move(wbPaths));
    }

    auto pinyin = makePinyin({locateAsset("zh.dict"), 0, 0, zhDir.string(), /*touch=*/false});
    if (model.empty()) return pinyin;
    // Empty readings path uses PinyinEngine's built-in zh.dict conversion and readings tables.
    ChineseModelPaths paths;
    paths.model = model;
    paths.threads = threads;
    paths.polling = false;
    paths.nextWords = false;
    paths.fieldText = false;
    paths.readings = "";
    return withChineseModel(std::move(pinyin), paths, [this] { notifyModelReady(Lang::Chinese); });
  }

  const fs::path jaDir = jaUserDir();
  std::error_code ec;
  fs::create_directories(jaDir, ec);
  maybeMigrateLegacy();
  JapanesePaths jaPaths;
  jaPaths.dictFile = locateAsset("ja.dict");
  jaPaths.userDir = jaDir.string();
  if (options_.allowLegacyMigration) jaPaths.legacyMozcDir = legacyMozcProfile().string();
  jaPaths.touch = false;
  auto ja = makeJapanese(jaPaths);

  const std::string jaModel = locateAsset("japanese.sblm");
  if (jaModel.empty()) return ja;
  JapaneseModelPaths jaModelPaths;
  jaModelPaths.model = jaModel;
  jaModelPaths.threads = 2;
  jaModelPaths.nextWords = false;
  jaModelPaths.fieldText = false;
  jaModelPaths.polling = false;
  return withJapaneseModel(std::move(ja), jaModelPaths, [this] { notifyModelReady(Lang::Japanese); });
}

void SebTypeApp::notifyModelReady(Lang lang) {
  const uint32_t bit = (lang == Lang::Chinese) ? 1u : 2u;
  readyMask_.fetch_or(bit, std::memory_order_release);
  if (lmEventFd_ >= 0) {
    const uint64_t one = 1;
    const ssize_t r = ::write(lmEventFd_, &one, sizeof(one));
    (void)r;
  }
}

int SebTypeApp::onLmEventFd(sd_event_source *, int fd, uint32_t, void *userdata) {
  auto *self = static_cast<SebTypeApp *>(userdata);
  uint64_t val = 0;
  while (::read(fd, &val, sizeof(val)) > 0) {}
  const uint32_t mask = self->readyMask_.exchange(0, std::memory_order_acq_rel);
  if (mask & 1u) self->modelReady(Lang::Chinese);
  if (mask & 2u) self->modelReady(Lang::Japanese);
  return 0;
}

void SebTypeApp::modelReady(Lang lang) {
  if (activeFrontend_ && core_->language() == lang && core_->running(lang)) {
    update(activeFrontend_);
  }
}

void SebTypeApp::focusApp(const std::string &app, bool preserveShift) {
  if (popupController_) popupController_->collapse(/*clearSwallow=*/true);
  activeAppId_ = app;
  core_->focusApp(app, preserveShift);
  updateStatus();
}

void SebTypeApp::rebindApp(const std::string &app) {
  activeAppId_ = app;
  core_->rebindApp(app);
  updateStatus();
}

void SebTypeApp::forgetApp(const std::string &app) {
  if (activeAppId_ == app) activeAppId_.clear();
  core_->forgetApp(app);
}

void SebTypeApp::setActiveFrontend(FrontendSink *sink) {
  activeFrontend_ = sink;
}

void SebTypeApp::clearActiveFrontend(FrontendSink *sink) {
  if (activeFrontend_ == sink) {
    activeFrontend_ = nullptr;
    disarmWaitTimer();
  }
}

bool SebTypeApp::processKey(const Key &key, FrontendSink *sink) {
  FrontendSink *target = sink ? sink : activeFrontend_;
  if (target && typesText(key)) target->hideNotice();
  if (popupController_ && popupController_->handleKey(key)) return true;
  const bool taken = core_->key(key);
  update(target);
  return taken;
}

void SebTypeApp::armWaitTimer() {
  if (!event_) return;
  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  constexpr uint64_t holdUs = std::chrono::microseconds(kListWait).count();
  if (!waitTimer_) {
    // 1 ms accuracy: sd-event's default slack is 250 ms.
    sd_event_add_time(event_, &waitTimer_, CLOCK_MONOTONIC, nowUs + holdUs, 1000, &SebTypeApp::onWaitTimeout, this);
  } else {
    sd_event_source_set_time(waitTimer_, nowUs + holdUs);
    sd_event_source_set_enabled(waitTimer_, SD_EVENT_ONESHOT);
  }
}

void SebTypeApp::disarmWaitTimer() {
  waiting_ = false;
  waitOver_ = false;
  if (waitTimer_) sd_event_source_set_enabled(waitTimer_, SD_EVENT_OFF);
}

int SebTypeApp::onWaitTimeout(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<SebTypeApp *>(userdata);
  if (self->activeFrontend_) {
    self->waitOver_ = true;
    self->update(self->activeFrontend_);
  } else {
    self->waiting_ = false;
  }
  return 0;
}

void SebTypeApp::update(FrontendSink *sink, bool showCurrent) {
  FrontendSink *target = sink ? sink : activeFrontend_;
  if (showCurrent) core_->announce();
  std::string notice = core_->takeNotice(/*compact=*/true);
  const int deleteBefore = core_->takeEdit().deleteBefore;
  std::string commit = core_->takeCommit();
  const bool immediate = deleteBefore != 0 || !commit.empty() || !notice.empty();

  if (Engine *e = core_->running(core_->language()); !immediate && e && e->listComing() && !waitOver_) {
    if (!waiting_) {
      waiting_ = true;
      armWaitTimer();
    }
    if (target && !target->wantsPreeditInPanel(core_->language(), core_->settings().pinyinRow)) {
      PanelUpdate u;
      u.preedit = core_->preedit();
      u.unfinished = core_->unfinished();
      u.preeditInPanel = false;
      u.holdPanel = true;
      target->applyUpdate(u);
    }
    updateStatus();
    return;
  }

  disarmWaitTimer();
  if (target) {
    PanelUpdate u;
    u.deleteBefore = deleteBefore;
    u.commit = std::move(commit);
    u.preedit = core_->preedit();
    u.unfinished = core_->unfinished();
    u.aux = core_->aux();
    u.page = core_->page();
    u.notice = std::move(notice);
    u.preeditInPanel = target->wantsPreeditInPanel(core_->language(), core_->settings().pinyinRow);
    u.holdPanel = false;
    target->applyUpdate(u);
  }
  updateStatus();
}

void SebTypeApp::armPollTimer() {
  if (!event_) return;
  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  constexpr uint64_t pollUs = 500000;
  if (!pollTimer_) {
    sd_event_add_time(event_, &pollTimer_, CLOCK_MONOTONIC, nowUs + pollUs, 50000, &SebTypeApp::onPollTimeout, this);
  } else {
    sd_event_source_set_time(pollTimer_, nowUs + pollUs);
    sd_event_source_set_enabled(pollTimer_, SD_EVENT_ONESHOT);
  }
}

int SebTypeApp::onPollTimeout(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<SebTypeApp *>(userdata);
  self->updateStatus();
  if (!self->core_->icon().ends_with("-wait") && self->activeFrontend_) {
    self->activeFrontend_->hideNotice();
  }
  return 0;
}

void SebTypeApp::updateStatus() {
  const std::string icon = core_->icon();
  const Lang lang = core_->language();
  const bool alt = core_->alternate();
  if (icon != lastIcon_ || lang != lastLang_ || alt != lastAlternate_) {
    lastIcon_ = icon;
    lastLang_ = lang;
    lastAlternate_ = alt;
    notifyStatusListeners();
  }
  if (icon.ends_with("-wait")) {
    int enabled = SD_EVENT_OFF;
    if (pollTimer_) sd_event_source_get_enabled(pollTimer_, &enabled);
    if (enabled == SD_EVENT_OFF) armPollTimer();
  } else if (pollTimer_) {
    sd_event_source_set_enabled(pollTimer_, SD_EVENT_OFF);
  }
}

void SebTypeApp::notifyStatusListeners() {
  for (auto &cb : statusListeners_) {
    if (cb) cb();
  }
}

Lang SebTypeApp::langFromId(const std::string &id) {
  for (Lang l : {Lang::English, Lang::Chinese, Lang::Japanese}) {
    if (id == langId(l)) return l;
  }
  return Lang::English;
}

void SebTypeApp::selectLanguage(Lang lang) {
  if (popupController_) popupController_->collapse(/*clearSwallow=*/true);
  core_->selectLanguage(lang);
  update(activeFrontend_);
}

void SebTypeApp::selectLanguage(const std::string &id) {
  selectLanguage(langFromId(id));
}

void SebTypeApp::toggleLanguage() {
  if (popupController_) popupController_->collapse(/*clearSwallow=*/true);
  core_->toggleLanguage();
  update(activeFrontend_);
}

void SebTypeApp::cycleLanguage(int steps) {
  const auto &langs = core_->settings().languages;
  if (langs.size() <= 1 || steps == 0) return;
  auto it = std::ranges::find(langs, core_->language());
  const ptrdiff_t cur = (it == langs.end()) ? 0 : (it - langs.begin());
  const ptrdiff_t n = static_cast<ptrdiff_t>(langs.size());
  const ptrdiff_t next = ((cur + steps) % n + n) % n;
  selectLanguage(langs[static_cast<size_t>(next)]);
}

void SebTypeApp::activateMenuItem(const MenuItem &item) {
  core_->activate(item);
  update(activeFrontend_);
}

std::string SebTypeApp::forget(const std::string &id) {
  if (id != "zh" && id != "ja") return "no language to forget: '" + id + "' (zh or ja)";
  return forget(langFromId(id));
}

std::string SebTypeApp::forget(Lang lang) {
  Engine *e = core_->engine(lang);
  if (!e) {
    core_->clearRecentContext();
    return {};
  }
  if (lang == Lang::Japanese) {
    e->save();
    e->deploy();
  }
  core_->forget(lang);
  std::string err = e->forgetError();
  if (lang == Lang::Chinese && activeScheme_ == ChineseScheme::Pinyin) {
    const fs::path zhDir = zhUserDir();
    std::error_code ec;
    const bool hasWubi = fs::exists(zhDir / "wb86_learned.tsv", ec) ||
                         fs::exists(zhDir / "wb86_learned.wal", ec) ||
                         fs::exists(zhDir / "wb86_learned.forgotten", ec);
    if (hasWubi) {
      WubiPaths wbPaths;
      wbPaths.userDir = zhDir.string();
      auto wb = makeWubi(std::move(wbPaths));
      wb->forget();
      if (err.empty()) err = wb->forgetError();
    }
  }
  update(activeFrontend_);
  updateStatus();
  return err;
}

void SebTypeApp::reloadConfig() {
  const Settings next = readSettings(/*defaultJapanese=*/hasMigratedJapanese());
  const bool schemeChanged = next.chineseScheme != activeScheme_;
  activeScheme_ = next.chineseScheme;
  if (schemeChanged) {
    if (auto *zh = core_->running(Lang::Chinese)) zh->save();
    core_->stop(Lang::Chinese);
    disarmWaitTimer();
  }
  core_->setSettings(next);
  if (auto *ja = core_->running(Lang::Japanese)) {
    ja->save();
    ja->deploy();
  }
  for (auto &cb : configReloadListeners_) {
    if (cb) cb();
  }
  notifyStatusListeners();
  update(activeFrontend_);
}

void SebTypeApp::deploy(bool idle) {
  auto work = [this] {
    core_->engine(Lang::Chinese);
    if (auto *ja = core_->running(Lang::Japanese)) ja->save();
    core_->forEachEngine([](Engine &e) { e.deploy(); });
    updateStatus();
  };
  if (idle) whenIdle(Core::Chore::Deploy, std::move(work));
  else work();
}

void SebTypeApp::reloadJapanese(bool idle) {
  auto work = [this] {
    if (auto *ja = core_->running(Lang::Japanese)) {
      ja->save();
      ja->deploy();
    }
    update(activeFrontend_);
  };
  if (idle) whenIdle(Core::Chore::ReloadJapanese, std::move(work));
  else work();
}

void SebTypeApp::save(bool immediate) {
  auto work = [this] { core_->forEachEngine([](Engine &e) { e.save(); }); };
  if (immediate) work();
  else whenIdle(Core::Chore::Save, std::move(work));
}

void SebTypeApp::whenIdle(Core::Chore chore, std::function<void()> work) {
  core_->whenIdle(chore, std::move(work));
  armChoresTimer(0);
}

void SebTypeApp::armChoresTimer(uint64_t delayUs) {
  if (!event_) return;
  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  if (!choresTimer_) {
    sd_event_add_time(event_, &choresTimer_, CLOCK_MONOTONIC, nowUs + delayUs, 100000, &SebTypeApp::onChoresTimeout,
                      this);
  } else {
    sd_event_source_set_time(choresTimer_, nowUs + delayUs);
    sd_event_source_set_enabled(choresTimer_, SD_EVENT_ONESHOT);
  }
}

int SebTypeApp::onChoresTimeout(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<SebTypeApp *>(userdata);
  if (self->core_->runChores()) {
    self->armChoresTimer(1000000);
  }
  return 0;
}

void SebTypeApp::softRestart() {
  save(/*immediate=*/true);
  core_->stop(Lang::Chinese);
  core_->stop(Lang::Japanese);
  disarmWaitTimer();
  reloadConfig();
  for (auto &cb : restartListeners_) {
    if (cb) cb();
  }
}

void SebTypeApp::requestQuit() {
  if (!event_) return;
  if (!quitDefer_) {
    sd_event_add_defer(event_, &quitDefer_, &SebTypeApp::onQuitDefer, this);
  } else {
    sd_event_source_set_enabled(quitDefer_, SD_EVENT_ONESHOT);
  }
}

int SebTypeApp::onQuitDefer(sd_event_source *, void *userdata) {
  auto *self = static_cast<SebTypeApp *>(userdata);
  self->shutdown();
  sd_event_exit(self->event_, 0);
  return 0;
}

void SebTypeApp::shutdown() {
  if (shutDown_) return;
  shutDown_ = true;
  if (core_) core_->forEachEngine([](Engine &e) { e.save(); });
}

std::string SebTypeApp::debugInfo() const {
  std::ostringstream out;
  out << "version=" << options_.version << "\n"
      << "pid=" << ::getpid() << "\n"
      << "headless=" << (options_.headless ? "true" : "false") << "\n"
      << "kwin_managed=" << (options_.kwinManaged ? "true" : "false") << "\n"
      << "language=" << langId(core_->language()) << "\n"
      << "scheme=" << chineseSchemeId(activeScheme_) << "\n"
      << "active_app=" << activeAppId_ << "\n"
      << "config_dir=" << configDir().string() << "\n"
      << "user_data_dir=" << userDataDir().string() << "\n";
  for (const auto &cb : debugContributors_) {
    if (cb) cb(out);
  }
  return out.str();
}

void SebTypeApp::addStatusListener(std::function<void()> cb) {
  statusListeners_.push_back(std::move(cb));
}

void SebTypeApp::addConfigReloadListener(std::function<void()> cb) {
  configReloadListeners_.push_back(std::move(cb));
}

void SebTypeApp::addRestartListener(std::function<void()> cb) {
  restartListeners_.push_back(std::move(cb));
}

void SebTypeApp::addDebugInfoContributor(std::function<void(std::ostringstream &)> cb) {
  debugContributors_.push_back(std::move(cb));
}

}  // namespace sebtype::daemon
