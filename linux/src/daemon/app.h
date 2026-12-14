// SebType standalone Linux daemon host adapter over sebtype::Core. Apache-2.0, SebType.
#pragma once

#include <sebtype/core.h>
#include <systemd/sd-event.h>

#include <atomic>
#include <cstdint>
#include <filesystem>
#include <functional>
#include <memory>
#include <sstream>
#include <string>
#include <string_view>
#include <vector>

namespace sebtype::daemon {

inline constexpr size_t kMaxSurroundingBeforeBytes = 1000;
inline constexpr size_t kMaxSurroundingAfterBytes = 64;

struct SurroundingContext {
  std::string before;
  std::string after;
  bool selection = false;

  bool operator==(const SurroundingContext &) const = default;
};

// Extracts UTF-8-safe (before, after, selection) from surrounding text using UTF-8 byte offsets.
// `before` is the UTF-8-safe tail up to min(cursorBytes, anchorBytes) capped at maxBeforeBytes;
// `after` is the UTF-8-safe head from max(cursorBytes, anchorBytes) capped at maxAfterBytes.
SurroundingContext extractSurroundingContext(std::string_view text, uint32_t cursorBytes, uint32_t anchorBytes,
                                             size_t maxBeforeBytes = kMaxSurroundingBeforeBytes,
                                             size_t maxAfterBytes = kMaxSurroundingAfterBytes);

namespace ui {
class PopupController;
}  // namespace ui

struct AppOptions {
  bool headless = false;
  bool kwinManaged = false;
  std::string configDir;            // empty => $XDG_CONFIG_HOME/sebtype
  std::string dataDir;              // empty => user data in $XDG_DATA_HOME/sebtype; assets in XDG_DATA_DIRS/sebtype
  std::string version = "0.0.0";
  bool allowLegacyMigration = true;
};

// Rendered state snapshot handed from SebTypeApp to the active input frontend (IBus, Wayland, XIM).
struct PanelUpdate {
  int deleteBefore = 0;         // Unicode code points to delete before cursor
  std::string commit;           // Text to commit to the client
  Preedit preedit;              // Current composition segments and byte cursor
  std::string unfinished;       // Text that focus-out / client-commit should commit
  std::string aux;              // Auxiliary text
  Page page;                    // Candidate page
  std::string notice;           // One-shot language/mode/not-ready notice
  bool preeditInPanel = false;  // True when preedit belongs in the candidate box instead of client inline preedit
  bool holdPanel = false;       // True while waiting up to kListWait for async LM candidates
};

// Interface implemented by input frontends (IbusPortal, and in PR 2/3 WaylandIm / XimServer / PopupController).
class FrontendSink {
 public:
  virtual ~FrontendSink() = default;
  virtual bool wantsPreeditInPanel(Lang lang, bool pinyinRowSetting) const {
    return lang == Lang::Chinese && pinyinRowSetting;
  }
  virtual void applyUpdate(const PanelUpdate &update) = 0;
  virtual void hideNotice() {}
};

class SebTypeApp {
 public:
  SebTypeApp(sd_event *event, AppOptions options);
  ~SebTypeApp();

  SebTypeApp(const SebTypeApp &) = delete;
  SebTypeApp &operator=(const SebTypeApp &) = delete;

  Core &core() { return *core_; }
  const Core &core() const { return *core_; }
  Lang uiLanguage() const { return uiLanguage_; }
  sd_event *eventLoop() const { return event_; }
  const AppOptions &options() const { return options_; }

  void setPopupController(ui::PopupController *popup) { popupController_ = popup; }
  ui::PopupController *popupController() const { return popupController_; }

  std::filesystem::path configDir() const;
  std::filesystem::path settingsPath() const;
  std::filesystem::path userDataDir() const;
  std::filesystem::path zhUserDir() const;
  std::filesystem::path jaUserDir() const;
  std::filesystem::path trayIconDir() const;
  std::string locateAsset(const std::string &relativeName) const;

  const std::string &activeAppId() const { return activeAppId_; }
  void focusApp(const std::string &app, bool preserveShift = false);
  void rebindApp(const std::string &app);
  void forgetApp(const std::string &app);

  void setActiveFrontend(FrontendSink *sink);
  void clearActiveFrontend(FrontendSink *sink);
  FrontendSink *activeFrontend() const { return activeFrontend_; }

  // Feeds a key to Core, updates the active frontend/tray, and returns whether Core consumed it.
  bool processKey(const Key &key, FrontendSink *sink = nullptr);
  // Computes and dispatches commit/preedit/candidates/notice to sink (or activeFrontend_).
  void update(FrontendSink *sink = nullptr, bool showCurrent = false);
  // Refreshes tray/status listeners and readiness poll timer.
  void updateStatus();

  void selectLanguage(Lang lang);
  void selectLanguage(const std::string &id);
  void toggleLanguage();
  void cycleLanguage(int steps);
  void activateMenuItem(const MenuItem &item);

  // Synchronous forget for "zh" or "ja"; returns empty string on success or error message.
  std::string forget(const std::string &id);
  std::string forget(Lang lang);

  void reloadConfig();
  void deploy(bool whenIdle);
  void reloadJapanese(bool whenIdle);
  void save(bool immediate = false);

  // Soft in-process restart: flushes engines, stops them, reloads config, notifies hooks.
  void softRestart();
  // Cleanly schedules sd_event_exit(event_, 0) so in-flight D-Bus replies finish first.
  void requestQuit();
  // Flushes all running engines immediately (called before exit).
  void shutdown();

  std::string debugInfo() const;

  void addStatusListener(std::function<void()> cb);
  void addConfigReloadListener(std::function<void()> cb);
  void addRestartListener(std::function<void()> cb);
  void addDebugInfoContributor(std::function<void(std::ostringstream &)> cb);

  static std::string iconName(const std::string &icon) { return "sebtype-" + icon; }
  static Lang langFromId(const std::string &id);

 private:
  std::unique_ptr<Engine> makeEngine(Lang lang);
  void notifyModelReady(Lang lang);
  void modelReady(Lang lang);
  void whenIdle(Core::Chore chore, std::function<void()> work);
  void maybeMigrateLegacy();
  bool hasMigratedJapanese() const;
  Settings readSettings(bool defaultJapanese) const;
  void armWaitTimer();
  void disarmWaitTimer();
  void armPollTimer();
  void armChoresTimer(uint64_t delayUs);
  void notifyStatusListeners();

  static int onLmEventFd(sd_event_source *src, int fd, uint32_t revents, void *userdata);
  static int onWaitTimeout(sd_event_source *src, uint64_t usec, void *userdata);
  static int onPollTimeout(sd_event_source *src, uint64_t usec, void *userdata);
  static int onChoresTimeout(sd_event_source *src, uint64_t usec, void *userdata);
  static int onQuitDefer(sd_event_source *src, void *userdata);

  sd_event *event_ = nullptr;
  AppOptions options_;
  ChineseScheme activeScheme_ = ChineseScheme::Pinyin;
  std::unique_ptr<Core> core_;
  FrontendSink *activeFrontend_ = nullptr;
  ui::PopupController *popupController_ = nullptr;
  Lang uiLanguage_ = Lang::English;
  std::string activeAppId_;
  std::string lastIcon_;
  Lang lastLang_ = Lang::English;
  bool lastAlternate_ = false;
  bool legacyMigrationTried_ = false;
  bool shutDown_ = false;

  int lmEventFd_ = -1;
  std::atomic<uint32_t> readyMask_{0};
  sd_event_source *lmEventSource_ = nullptr;

  bool waiting_ = false;
  bool waitOver_ = false;
  sd_event_source *waitTimer_ = nullptr;
  sd_event_source *pollTimer_ = nullptr;
  sd_event_source *choresTimer_ = nullptr;
  sd_event_source *quitDefer_ = nullptr;

  std::vector<std::function<void()>> statusListeners_;
  std::vector<std::function<void()>> configReloadListeners_;
  std::vector<std::function<void()>> restartListeners_;
  std::vector<std::function<void(std::ostringstream &)>> debugContributors_;
};

}  // namespace sebtype::daemon
