// SebType Apache-2.0 system tray (org.kde.StatusNotifierItem + com.canonical.dbusmenu over sd-bus).
// Written from scratch for SebType. Apache-2.0, SebType.
#pragma once

#include <sebtype_capi.hpp>
#include <systemd/sd-bus.h>
#include <systemd/sd-event.h>

#include <cstdint>
#include <filesystem>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace sebtype::daemon {

class SebTypeApp;

// Decoded PNG pixmap in SNI network-byte-order straight ARGB32 (A, R, G, B).
struct TrayPixmap {
  int32_t width = 0;
  int32_t height = 0;
  std::vector<uint8_t> argb;
};

// Loads a single PNG file and converts it to straight ARGB32 (big-endian: A, R, G, B per pixel).
std::optional<TrayPixmap> loadPngAsArgb32(const std::filesystem::path &pngPath);

// Loads all multi-DPI sizes of `<trayDir>/<size>/<iconName>.png`, sorted ascending by size.
std::vector<TrayPixmap> loadTrayPixmapsForIcon(const std::filesystem::path &trayDir, const std::string &iconName);

struct TrayMenuEntry {
  enum class Kind { CoreItem, Separator, Restart, Exit };

  int32_t id = 0;
  Kind kind = Kind::Separator;
  MenuItem coreItem;
  std::string label;
  std::string iconName;
  bool isRadio = false;
  bool checked = false;
  bool enabled = true;

  bool operator==(const TrayMenuEntry &o) const {
    return id == o.id && kind == o.kind && label == o.label && iconName == o.iconName && isRadio == o.isRadio &&
           checked == o.checked && enabled == o.enabled && coreItem.kind == o.coreItem.kind &&
           coreItem.lang == o.coreItem.lang;
  }
};

// Pure DBusMenu state model: converts Core::menu() into numbered menu entries and tracks revision increments.
class TrayMenuModel {
 public:
  // Rebuilds the menu snapshot from Core::menu(). Returns true if the layout changed (and revision incremented).
  bool rebuild(const std::vector<MenuItem> &coreMenu);

  uint32_t revision() const { return revision_; }
  const std::vector<TrayMenuEntry> &entries() const { return entries_; }
  const TrayMenuEntry *findById(int32_t id) const;

 private:
  uint32_t revision_ = 0;
  std::vector<TrayMenuEntry> entries_;
};

// Accumulates StatusNotifierItem::Scroll deltas (120 units per detent on vertical axis).
class ScrollAccumulator {
 public:
  int add(int delta, std::string_view orientation);
  void reset() { accum_ = 0; }

 private:
  int accum_ = 0;
};

class TrayService {
 public:
  static constexpr const char *kWatcherService = "org.kde.StatusNotifierWatcher";
  static constexpr const char *kWatcherPath = "/StatusNotifierWatcher";
  static constexpr const char *kWatcherInterface = "org.kde.StatusNotifierWatcher";
  static constexpr const char *kSniPath = "/StatusNotifierItem";
  static constexpr const char *kSniInterface = "org.kde.StatusNotifierItem";
  static constexpr const char *kMenuPath = "/MenuBar";
  static constexpr const char *kMenuInterface = "com.canonical.dbusmenu";

  TrayService(SebTypeApp *app, sd_bus *sessionBus, sd_event *event);
  ~TrayService();

  TrayService(const TrayService &) = delete;
  TrayService &operator=(const TrayService &) = delete;

  void start();
  void stop();
  void update();
  bool isRegistered() const { return trayBus_ != nullptr; }

 private:
  void scheduleRegister(uint64_t delayMs);
  void cancelRegisterTimer();
  void registerWithWatcher();
  void unregisterTrayBus();
  const std::vector<TrayPixmap> &pixmapsForIcon(const std::string &icon);
  void scheduleMenuClick(const TrayMenuEntry &entry);
  void cancelClickTimer();

  static int onWatcherOwnerChanged(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onNameHasOwnerReply(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onRegisterTimer(sd_event_source *src, uint64_t usec, void *userdata);
  static int onRegisterReply(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onClickTimer(sd_event_source *src, uint64_t usec, void *userdata);

  // org.kde.StatusNotifierItem callbacks
  static const sd_bus_vtable kSniVtable[];
  static int getSniCategory(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniId(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniTitle(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniStatus(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniWindowId(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniEmptyString(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniEmptyPixmaps(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniIconPixmap(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniToolTip(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniItemIsMenu(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getSniMenu(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int onSniActivate(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSniNoopPoint(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSniProvideToken(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSniScroll(sd_bus_message *m, void *userdata, sd_bus_error *retError);

  // com.canonical.dbusmenu callbacks
  static const sd_bus_vtable kMenuVtable[];
  static int getMenuVersion(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getMenuStatus(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getMenuTextDirection(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int getMenuIconThemePath(sd_bus *b, const char *p, const char *i, const char *prop, sd_bus_message *reply, void *u, sd_bus_error *err);
  static int onMenuGetLayout(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onMenuGetGroupProperties(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onMenuGetProperty(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onMenuAboutToShow(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onMenuEvent(sd_bus_message *m, void *userdata, sd_bus_error *retError);

  SebTypeApp *app_ = nullptr;
  sd_bus *sessionBus_ = nullptr;
  sd_event *event_ = nullptr;

  sd_bus_slot *watcherMatchSlot_ = nullptr;
  sd_bus_slot *hasOwnerSlot_ = nullptr;
  sd_event_source *registerTimer_ = nullptr;
  sd_event_source *clickTimer_ = nullptr;

  sd_bus *trayBus_ = nullptr;
  sd_bus_slot *sniSlot_ = nullptr;
  sd_bus_slot *menuSlot_ = nullptr;
  sd_bus_slot *registerCallSlot_ = nullptr;

  TrayMenuModel menuModel_;
  ScrollAccumulator scroll_;
  std::optional<TrayMenuEntry> pendingClick_;
  std::unordered_map<std::string, std::vector<TrayPixmap>> pixmapCache_;
  std::string lastIcon_;
  std::string lastTooltipTitle_;
};

}  // namespace sebtype::daemon
