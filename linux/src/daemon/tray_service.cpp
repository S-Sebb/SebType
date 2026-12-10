// SebType Apache-2.0 system tray (org.kde.StatusNotifierItem + com.canonical.dbusmenu over sd-bus).
// Written from scratch for SebType. Apache-2.0, SebType.
#include "tray_service.h"

#include "app.h"

#include <png.h>

#include <algorithm>
#include <cctype>
#include <charconv>
#include <csetjmp>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <unordered_set>

namespace sebtype::daemon {

namespace {

namespace fs = std::filesystem;

constexpr uint64_t kWatcherRegisterDelayMs = 300;
constexpr uint64_t kMenuClickDelayUs = 30000;  // 30 ms so keyboard focus returns from Plasma panel

bool iequals(std::string_view a, std::string_view b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); ++i) {
    if (std::tolower(static_cast<unsigned char>(a[i])) != std::tolower(static_cast<unsigned char>(b[i]))) {
      return false;
    }
  }
  return true;
}

bool wantsProperty(const std::unordered_set<std::string> &filter, const char *name) {
  return filter.empty() || filter.contains(name);
}

int appendStringProp(sd_bus_message *reply, const char *key, const std::string &val) {
  int r = sd_bus_message_open_container(reply, 'e', "sv");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 's', key);
  if (r < 0) return r;
  r = sd_bus_message_open_container(reply, 'v', "s");
  if (r < 0) return r;
  const char *cstr = val.c_str();
  r = sd_bus_message_append_basic(reply, 's', cstr);
  if (r < 0) return r;
  r = sd_bus_message_close_container(reply);
  if (r < 0) return r;
  return sd_bus_message_close_container(reply);
}

int appendBoolProp(sd_bus_message *reply, const char *key, bool val) {
  int r = sd_bus_message_open_container(reply, 'e', "sv");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 's', key);
  if (r < 0) return r;
  r = sd_bus_message_open_container(reply, 'v', "b");
  if (r < 0) return r;
  const int b = val ? 1 : 0;
  r = sd_bus_message_append_basic(reply, 'b', &b);
  if (r < 0) return r;
  r = sd_bus_message_close_container(reply);
  if (r < 0) return r;
  return sd_bus_message_close_container(reply);
}

int appendIntProp(sd_bus_message *reply, const char *key, int32_t val) {
  int r = sd_bus_message_open_container(reply, 'e', "sv");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 's', key);
  if (r < 0) return r;
  r = sd_bus_message_open_container(reply, 'v', "i");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 'i', &val);
  if (r < 0) return r;
  r = sd_bus_message_close_container(reply);
  if (r < 0) return r;
  return sd_bus_message_close_container(reply);
}

int appendEntryProperties(sd_bus_message *reply, const TrayMenuEntry &entry,
                          const std::unordered_set<std::string> &filter) {
  int r = sd_bus_message_open_container(reply, 'a', "{sv}");
  if (r < 0) return r;

  if (entry.kind == TrayMenuEntry::Kind::Separator) {
    if (wantsProperty(filter, "type")) {
      r = appendStringProp(reply, "type", "separator");
      if (r < 0) return r;
    }
    if (wantsProperty(filter, "visible")) {
      r = appendBoolProp(reply, "visible", true);
      if (r < 0) return r;
    }
  } else {
    if (wantsProperty(filter, "label")) {
      r = appendStringProp(reply, "label", entry.label);
      if (r < 0) return r;
    }
    if (!entry.iconName.empty() && wantsProperty(filter, "icon-name")) {
      r = appendStringProp(reply, "icon-name", entry.iconName);
      if (r < 0) return r;
    }
    if (entry.isRadio) {
      if (wantsProperty(filter, "toggle-type")) {
        r = appendStringProp(reply, "toggle-type", "radio");
        if (r < 0) return r;
      }
      if (wantsProperty(filter, "toggle-state")) {
        r = appendIntProp(reply, "toggle-state", entry.checked ? 1 : 0);
        if (r < 0) return r;
      }
    }
    if (wantsProperty(filter, "enabled")) {
      r = appendBoolProp(reply, "enabled", entry.enabled);
      if (r < 0) return r;
    }
    if (wantsProperty(filter, "visible")) {
      r = appendBoolProp(reply, "visible", true);
      if (r < 0) return r;
    }
  }

  return sd_bus_message_close_container(reply);
}

int appendRootProperties(sd_bus_message *reply, const std::unordered_set<std::string> &filter) {
  int r = sd_bus_message_open_container(reply, 'a', "{sv}");
  if (r < 0) return r;
  if (wantsProperty(filter, "children-display")) {
    r = appendStringProp(reply, "children-display", "submenu");
    if (r < 0) return r;
  }
  return sd_bus_message_close_container(reply);
}

int appendEntryLayout(sd_bus_message *reply, const TrayMenuEntry &entry,
                      const std::unordered_set<std::string> &filter) {
  int r = sd_bus_message_open_container(reply, 'r', "ia{sv}av");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 'i', &entry.id);
  if (r < 0) return r;
  r = appendEntryProperties(reply, entry, filter);
  if (r < 0) return r;
  r = sd_bus_message_open_container(reply, 'a', "v");
  if (r < 0) return r;
  r = sd_bus_message_close_container(reply);
  if (r < 0) return r;
  return sd_bus_message_close_container(reply);
}

int readStringArray(sd_bus_message *m, std::unordered_set<std::string> &out) {
  int r = sd_bus_message_enter_container(m, 'a', "s");
  if (r < 0) return r;
  const char *s = nullptr;
  while ((r = sd_bus_message_read_basic(m, 's', &s)) > 0) {
    if (s) out.emplace(s);
  }
  if (r < 0) return r;
  return sd_bus_message_exit_container(m);
}

// Plain-C libpng reader so setjmp/longjmp never crosses C++ objects with non-trivial destructors.
bool readPngRgbaRaw(FILE *fp, uint32_t *outWidth, uint32_t *outHeight, uint8_t **outRgba) {
  png_structp png = png_create_read_struct(PNG_LIBPNG_VER_STRING, nullptr, nullptr, nullptr);
  if (!png) return false;
  png_infop info = png_create_info_struct(png);
  if (!info) {
    png_destroy_read_struct(&png, nullptr, nullptr);
    return false;
  }

  uint8_t *volatile rgbaBuf = nullptr;
  png_bytep *volatile rowPtrs = nullptr;
  if (setjmp(png_jmpbuf(png))) {
    std::free(rowPtrs);
    std::free(rgbaBuf);
    png_destroy_read_struct(&png, &info, nullptr);
    return false;
  }

  png_init_io(png, fp);
  png_set_sig_bytes(png, 8);
  png_read_info(png, info);

  const uint32_t width = png_get_image_width(png, info);
  const uint32_t height = png_get_image_height(png, info);
  const int bitDepth = png_get_bit_depth(png, info);
  const int colorType = png_get_color_type(png, info);

  if (width == 0 || height == 0 || width > 4096 || height > 4096) {
    png_destroy_read_struct(&png, &info, nullptr);
    return false;
  }

  if (bitDepth == 16) png_set_strip_16(png);
  if (colorType == PNG_COLOR_TYPE_PALETTE) png_set_palette_to_rgb(png);
  if (colorType == PNG_COLOR_TYPE_GRAY && bitDepth < 8) png_set_expand_gray_1_2_4_to_8(png);
  if (png_get_valid(png, info, PNG_INFO_tRNS)) png_set_tRNS_to_alpha(png);
  if (colorType == PNG_COLOR_TYPE_GRAY || colorType == PNG_COLOR_TYPE_GRAY_ALPHA) png_set_gray_to_rgb(png);
  if (colorType == PNG_COLOR_TYPE_RGB || colorType == PNG_COLOR_TYPE_GRAY || colorType == PNG_COLOR_TYPE_PALETTE) {
    png_set_filler(png, 0xff, PNG_FILLER_AFTER);
  }
  png_read_update_info(png, info);

  const size_t rowBytes = static_cast<size_t>(width) * 4;
  uint8_t *buf = static_cast<uint8_t *>(std::malloc(rowBytes * height));
  png_bytep *rows = static_cast<png_bytep *>(std::malloc(sizeof(png_bytep) * height));
  if (!buf || !rows) {
    std::free(rows);
    std::free(buf);
    png_destroy_read_struct(&png, &info, nullptr);
    return false;
  }
  rgbaBuf = buf;
  rowPtrs = rows;
  for (uint32_t y = 0; y < height; ++y) {
    rows[y] = buf + static_cast<size_t>(y) * rowBytes;
  }
  png_read_image(png, rows);
  png_read_end(png, nullptr);
  png_destroy_read_struct(&png, &info, nullptr);
  std::free(rows);

  *outWidth = width;
  *outHeight = height;
  *outRgba = buf;
  return true;
}

}  // namespace

std::optional<TrayPixmap> loadPngAsArgb32(const fs::path &pngPath) {
  FILE *fp = std::fopen(pngPath.c_str(), "rb");
  if (!fp) return std::nullopt;

  uint8_t sig[8] = {};
  if (std::fread(sig, 1, sizeof(sig), fp) != sizeof(sig) || png_sig_cmp(sig, 0, sizeof(sig)) != 0) {
    std::fclose(fp);
    return std::nullopt;
  }

  uint32_t width = 0, height = 0;
  uint8_t *rgba = nullptr;
  const bool ok = readPngRgbaRaw(fp, &width, &height, &rgba);
  std::fclose(fp);
  if (!ok || !rgba) return std::nullopt;

  const size_t byteCount = static_cast<size_t>(width) * static_cast<size_t>(height) * 4;
  TrayPixmap out;
  out.width = static_cast<int32_t>(width);
  out.height = static_cast<int32_t>(height);
  out.argb.resize(byteCount);
  // Convert straight RGBA -> SNI network-byte-order straight ARGB (A, R, G, B).
  for (size_t i = 0; i < byteCount; i += 4) {
    out.argb[i + 0] = rgba[i + 3];
    out.argb[i + 1] = rgba[i + 0];
    out.argb[i + 2] = rgba[i + 1];
    out.argb[i + 3] = rgba[i + 2];
  }
  std::free(rgba);
  return out;
}

std::vector<TrayPixmap> loadTrayPixmapsForIcon(const fs::path &trayDir, const std::string &iconName) {
  std::vector<std::pair<int, fs::path>> sizedFiles;
  std::error_code ec;
  if (!fs::is_directory(trayDir, ec)) return {};

  for (const auto &entry : fs::directory_iterator(trayDir, ec)) {
    if (!entry.is_directory(ec)) continue;
    const std::string dirName = entry.path().filename().string();
    int size = 0;
    const auto [ptr, parseEc] = std::from_chars(dirName.data(), dirName.data() + dirName.size(), size);
    if (parseEc != std::errc() || ptr != dirName.data() + dirName.size() || size <= 0) continue;
    const fs::path pngPath = entry.path() / (iconName + ".png");
    if (fs::is_regular_file(pngPath, ec)) {
      sizedFiles.emplace_back(size, pngPath);
    }
  }

  std::ranges::sort(sizedFiles, [](const auto &a, const auto &b) { return a.first < b.first; });
  std::vector<TrayPixmap> pixmaps;
  pixmaps.reserve(sizedFiles.size());
  for (const auto &[size, path] : sizedFiles) {
    if (auto pm = loadPngAsArgb32(path)) {
      pixmaps.push_back(std::move(*pm));
    }
  }
  return pixmaps;
}

bool TrayMenuModel::rebuild(const std::vector<MenuItem> &coreMenu) {
  std::vector<TrayMenuEntry> next;
  next.reserve(coreMenu.size() + 3);

  auto pushSeparator = [&] {
    if (!next.empty() && next.back().kind != TrayMenuEntry::Kind::Separator) {
      TrayMenuEntry sep;
      sep.kind = TrayMenuEntry::Kind::Separator;
      next.push_back(std::move(sep));
    }
  };

  for (const auto &item : coreMenu) {
    if (item.kind == MenuItem::Separator) {
      pushSeparator();
      continue;
    }
    TrayMenuEntry e;
    e.kind = TrayMenuEntry::Kind::CoreItem;
    e.coreItem = item;
    e.label = item.label;
    if (item.kind == MenuItem::Language) {
      e.iconName = "sebtype-" + item.icon;
      e.isRadio = true;
      e.checked = item.checked;
    }
    next.push_back(std::move(e));
  }

  pushSeparator();

  TrayMenuEntry restart;
  restart.kind = TrayMenuEntry::Kind::Restart;
  restart.label = "Restart";
  restart.iconName = "view-refresh";
  next.push_back(std::move(restart));

  TrayMenuEntry quit;
  quit.kind = TrayMenuEntry::Kind::Exit;
  quit.label = "Exit";
  quit.iconName = "application-exit";
  next.push_back(std::move(quit));

  for (size_t i = 0; i < next.size(); ++i) {
    next[i].id = static_cast<int32_t>(i + 1);
  }

  if (next == entries_ && revision_ > 0) return false;
  entries_ = std::move(next);
  ++revision_;
  return true;
}

const TrayMenuEntry *TrayMenuModel::findById(int32_t id) const {
  for (const auto &e : entries_) {
    if (e.id == id) return &e;
  }
  return nullptr;
}

int ScrollAccumulator::add(int delta, std::string_view orientation) {
  if (!iequals(orientation, "vertical")) return 0;
  accum_ += delta;
  const int steps = accum_ / 120;
  accum_ -= steps * 120;
  return steps;
}

const sd_bus_vtable TrayService::kSniVtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_PROPERTY("Category", "s", &TrayService::getSniCategory, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Id", "s", &TrayService::getSniId, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Title", "s", &TrayService::getSniTitle, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Status", "s", &TrayService::getSniStatus, 0, 0),
    SD_BUS_PROPERTY("WindowId", "i", &TrayService::getSniWindowId, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("IconName", "s", &TrayService::getSniEmptyString, 0, 0),
    SD_BUS_PROPERTY("IconPixmap", "a(iiay)", &TrayService::getSniIconPixmap, 0, 0),
    SD_BUS_PROPERTY("OverlayIconName", "s", &TrayService::getSniEmptyString, 0, 0),
    SD_BUS_PROPERTY("OverlayIconPixmap", "a(iiay)", &TrayService::getSniEmptyPixmaps, 0, 0),
    SD_BUS_PROPERTY("AttentionIconName", "s", &TrayService::getSniEmptyString, 0, 0),
    SD_BUS_PROPERTY("AttentionIconPixmap", "a(iiay)", &TrayService::getSniEmptyPixmaps, 0, 0),
    SD_BUS_PROPERTY("AttentionMovieName", "s", &TrayService::getSniEmptyString, 0, 0),
    SD_BUS_PROPERTY("ToolTip", "(sa(iiay)ss)", &TrayService::getSniToolTip, 0, 0),
    SD_BUS_PROPERTY("ItemIsMenu", "b", &TrayService::getSniItemIsMenu, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Menu", "o", &TrayService::getSniMenu, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("IconThemePath", "s", &TrayService::getSniEmptyString, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_METHOD("Activate", "ii", "", &TrayService::onSniActivate, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SecondaryActivate", "ii", "", &TrayService::onSniNoopPoint, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("ContextMenu", "ii", "", &TrayService::onSniNoopPoint, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("ProvideXdgActivationToken", "s", "", &TrayService::onSniProvideToken, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Scroll", "is", "", &TrayService::onSniScroll, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_SIGNAL("NewIcon", "", 0),
    SD_BUS_SIGNAL("NewToolTip", "", 0),
    SD_BUS_SIGNAL("NewStatus", "s", 0),
    SD_BUS_SIGNAL("NewTitle", "", 0),
    SD_BUS_VTABLE_END,
};

const sd_bus_vtable TrayService::kMenuVtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_PROPERTY("Version", "u", &TrayService::getMenuVersion, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("Status", "s", &TrayService::getMenuStatus, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("TextDirection", "s", &TrayService::getMenuTextDirection, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("IconThemePath", "as", &TrayService::getMenuIconThemePath, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_METHOD("GetLayout", "iias", "u(ia{sv}av)", &TrayService::onMenuGetLayout, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("GetGroupProperties", "aias", "a(ia{sv})", &TrayService::onMenuGetGroupProperties,
                  SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("GetProperty", "is", "v", &TrayService::onMenuGetProperty, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("AboutToShow", "i", "b", &TrayService::onMenuAboutToShow, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Event", "isvu", "", &TrayService::onMenuEvent, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_SIGNAL("LayoutUpdated", "ui", 0),
    SD_BUS_SIGNAL("ItemsPropertiesUpdated", "a(ia{sv})a(ias)", 0),
    SD_BUS_VTABLE_END,
};

TrayService::TrayService(SebTypeApp *app, sd_bus *sessionBus, sd_event *event)
    : app_(app), sessionBus_(sessionBus), event_(event) {}

TrayService::~TrayService() { stop(); }

void TrayService::start() {
  if (!app_ || !sessionBus_ || !event_) return;

  menuModel_.rebuild(app_->core().menu());
  lastIcon_ = app_->core().icon();
  lastTooltipTitle_ = langName(app_->core().language());

  app_->addStatusListener([this] { update(); });
  app_->addRestartListener([this] {
    pixmapCache_.clear();
    update();
  });
  app_->addDebugInfoContributor([this](std::ostringstream &out) {
    out << "tray_registered=" << (isRegistered() ? "true" : "false") << "\n";
  });

  sd_bus_match_signal(sessionBus_, &watcherMatchSlot_, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                      "org.freedesktop.DBus", "NameOwnerChanged", &TrayService::onWatcherOwnerChanged, this);

  sd_bus_call_method_async(sessionBus_, &hasOwnerSlot_, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                           "org.freedesktop.DBus", "NameHasOwner", &TrayService::onNameHasOwnerReply, this, "s",
                           kWatcherService);
}

void TrayService::stop() {
  cancelClickTimer();
  cancelRegisterTimer();
  unregisterTrayBus();
  if (hasOwnerSlot_) {
    sd_bus_slot_unref(hasOwnerSlot_);
    hasOwnerSlot_ = nullptr;
  }
  if (watcherMatchSlot_) {
    sd_bus_slot_unref(watcherMatchSlot_);
    watcherMatchSlot_ = nullptr;
  }
}

void TrayService::update() {
  if (!app_) return;
  const bool menuChanged = menuModel_.rebuild(app_->core().menu());
  const std::string icon = app_->core().icon();
  const std::string title = langName(app_->core().language());
  const bool iconChanged = (icon != lastIcon_);
  const bool tooltipChanged = (iconChanged || title != lastTooltipTitle_);
  lastIcon_ = icon;
  lastTooltipTitle_ = title;

  if (!trayBus_) return;
  if (menuChanged) {
    sd_bus_emit_signal(trayBus_, kMenuPath, kMenuInterface, "LayoutUpdated", "ui", menuModel_.revision(), 0);
  }
  if (iconChanged) {
    sd_bus_emit_signal(trayBus_, kSniPath, kSniInterface, "NewIcon", "");
  }
  if (tooltipChanged) {
    sd_bus_emit_signal(trayBus_, kSniPath, kSniInterface, "NewToolTip", "");
  }
}

int TrayService::onWatcherOwnerChanged(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  const char *name = nullptr;
  const char *oldOwner = nullptr;
  const char *newOwner = nullptr;
  if (sd_bus_message_read(m, "sss", &name, &oldOwner, &newOwner) < 0) return 0;
  if (!name || std::strcmp(name, kWatcherService) != 0) return 0;

  if (newOwner && *newOwner) {
    self->unregisterTrayBus();
    self->scheduleRegister(kWatcherRegisterDelayMs);
  } else {
    self->cancelRegisterTimer();
    self->unregisterTrayBus();
  }
  return 0;
}

int TrayService::onNameHasOwnerReply(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  if (self->hasOwnerSlot_) {
    sd_bus_slot_unref(self->hasOwnerSlot_);
    self->hasOwnerSlot_ = nullptr;
  }
  if (sd_bus_message_is_method_error(m, nullptr)) return 0;
  int hasOwner = 0;
  if (sd_bus_message_read(m, "b", &hasOwner) >= 0 && hasOwner) {
    self->scheduleRegister(kWatcherRegisterDelayMs);
  }
  return 0;
}

void TrayService::scheduleRegister(uint64_t delayMs) {
  if (!event_) return;
  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  const uint64_t targetUs = nowUs + delayMs * 1000;
  if (!registerTimer_) {
    sd_event_add_time(event_, &registerTimer_, CLOCK_MONOTONIC, targetUs, 10000, &TrayService::onRegisterTimer, this);
  } else {
    sd_event_source_set_time(registerTimer_, targetUs);
    sd_event_source_set_enabled(registerTimer_, SD_EVENT_ONESHOT);
  }
}

void TrayService::cancelRegisterTimer() {
  if (registerTimer_) {
    sd_event_source_unref(registerTimer_);
    registerTimer_ = nullptr;
  }
}

int TrayService::onRegisterTimer(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<TrayService *>(userdata);
  self->registerWithWatcher();
  return 0;
}

void TrayService::registerWithWatcher() {
  unregisterTrayBus();

  sd_bus *bus = nullptr;
  int r = sd_bus_open_user(&bus);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to open private tray D-Bus connection: %s\n", std::strerror(-r));
    return;
  }

  r = sd_bus_attach_event(bus, event_, 0);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to attach tray bus to sd-event: %s\n", std::strerror(-r));
    sd_bus_flush_close_unref(bus);
    return;
  }

  trayBus_ = bus;
  r = sd_bus_add_object_vtable(trayBus_, &sniSlot_, kSniPath, kSniInterface, kSniVtable, this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to export StatusNotifierItem vtable: %s\n", std::strerror(-r));
    unregisterTrayBus();
    return;
  }
  r = sd_bus_add_object_vtable(trayBus_, &menuSlot_, kMenuPath, kMenuInterface, kMenuVtable, this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to export DBusMenu vtable: %s\n", std::strerror(-r));
    unregisterTrayBus();
    return;
  }

  const char *uniqueName = nullptr;
  r = sd_bus_get_unique_name(trayBus_, &uniqueName);
  if (r < 0 || !uniqueName || !*uniqueName) {
    std::fprintf(stderr, "sebtype-im: failed to obtain tray bus unique name\n");
    unregisterTrayBus();
    return;
  }

  r = sd_bus_call_method_async(trayBus_, &registerCallSlot_, kWatcherService, kWatcherPath, kWatcherInterface,
                               "RegisterStatusNotifierItem", &TrayService::onRegisterReply, this, "s", uniqueName);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: RegisterStatusNotifierItem failed: %s\n", std::strerror(-r));
    unregisterTrayBus();
  }
}

int TrayService::onRegisterReply(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  if (self->registerCallSlot_) {
    sd_bus_slot_unref(self->registerCallSlot_);
    self->registerCallSlot_ = nullptr;
  }
  if (sd_bus_message_is_method_error(m, nullptr)) {
    const sd_bus_error *err = sd_bus_message_get_error(m);
    std::fprintf(stderr, "sebtype-im: StatusNotifierWatcher rejected registration: %s\n",
                 err && err->message ? err->message : "unknown error");
  }
  return 0;
}

void TrayService::unregisterTrayBus() {
  if (registerCallSlot_) {
    sd_bus_slot_unref(registerCallSlot_);
    registerCallSlot_ = nullptr;
  }
  if (menuSlot_) {
    sd_bus_slot_unref(menuSlot_);
    menuSlot_ = nullptr;
  }
  if (sniSlot_) {
    sd_bus_slot_unref(sniSlot_);
    sniSlot_ = nullptr;
  }
  if (trayBus_) {
    sd_bus_detach_event(trayBus_);
    sd_bus_flush_close_unref(trayBus_);
    trayBus_ = nullptr;
  }
}

const std::vector<TrayPixmap> &TrayService::pixmapsForIcon(const std::string &icon) {
  auto it = pixmapCache_.find(icon);
  if (it != pixmapCache_.end()) return it->second;
  auto [inserted, _] = pixmapCache_.emplace(icon, loadTrayPixmapsForIcon(app_->trayIconDir(), icon));
  return inserted->second;
}

void TrayService::scheduleMenuClick(const TrayMenuEntry &entry) {
  pendingClick_ = entry;
  if (!event_) return;
  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  if (!clickTimer_) {
    sd_event_add_time(event_, &clickTimer_, CLOCK_MONOTONIC, nowUs + kMenuClickDelayUs, 5000,
                      &TrayService::onClickTimer, this);
  } else {
    sd_event_source_set_time(clickTimer_, nowUs + kMenuClickDelayUs);
    sd_event_source_set_enabled(clickTimer_, SD_EVENT_ONESHOT);
  }
}

void TrayService::cancelClickTimer() {
  pendingClick_.reset();
  if (clickTimer_) {
    sd_event_source_unref(clickTimer_);
    clickTimer_ = nullptr;
  }
}

int TrayService::onClickTimer(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<TrayService *>(userdata);
  if (!self->pendingClick_) return 0;
  const TrayMenuEntry entry = *self->pendingClick_;
  self->pendingClick_.reset();

  switch (entry.kind) {
    case TrayMenuEntry::Kind::CoreItem:
      self->app_->activateMenuItem(entry.coreItem);
      break;
    case TrayMenuEntry::Kind::Restart:
      self->app_->softRestart();
      break;
    case TrayMenuEntry::Kind::Exit:
      self->app_->requestQuit();
      break;
    case TrayMenuEntry::Kind::Separator:
      break;
  }
  return 0;
}

// --- org.kde.StatusNotifierItem property & method callbacks ---

int TrayService::getSniCategory(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 's', "SystemServices");
}

int TrayService::getSniId(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 's', "SebType");
}

int TrayService::getSniTitle(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 's', "SebType");
}

int TrayService::getSniStatus(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 's', "Active");
}

int TrayService::getSniWindowId(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  const int32_t winId = 0;
  return sd_bus_message_append_basic(reply, 'i', &winId);
}

int TrayService::getSniEmptyString(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 's', "");
}

int TrayService::getSniEmptyPixmaps(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  int r = sd_bus_message_open_container(reply, 'a', "(iiay)");
  if (r < 0) return r;
  return sd_bus_message_close_container(reply);
}

int TrayService::getSniIconPixmap(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *u, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(u);
  const auto &pixmaps = self->pixmapsForIcon(self->app_->core().icon());
  int r = sd_bus_message_open_container(reply, 'a', "(iiay)");
  if (r < 0) return r;
  for (const auto &pm : pixmaps) {
    r = sd_bus_message_open_container(reply, 'r', "iiay");
    if (r < 0) return r;
    r = sd_bus_message_append_basic(reply, 'i', &pm.width);
    if (r < 0) return r;
    r = sd_bus_message_append_basic(reply, 'i', &pm.height);
    if (r < 0) return r;
    r = sd_bus_message_append_array(reply, 'y', pm.argb.data(), pm.argb.size());
    if (r < 0) return r;
    r = sd_bus_message_close_container(reply);
    if (r < 0) return r;
  }
  return sd_bus_message_close_container(reply);
}

int TrayService::getSniToolTip(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *u, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(u);
  const std::string icon = SebTypeApp::iconName(self->app_->core().icon());
  const std::string title = langName(self->app_->core().language());
  int r = sd_bus_message_open_container(reply, 'r', "sa(iiay)ss");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 's', icon.c_str());
  if (r < 0) return r;
  r = sd_bus_message_open_container(reply, 'a', "(iiay)");
  if (r < 0) return r;
  r = sd_bus_message_close_container(reply);
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 's', title.c_str());
  if (r < 0) return r;
  r = sd_bus_message_append_basic(reply, 's', "");
  if (r < 0) return r;
  return sd_bus_message_close_container(reply);
}

int TrayService::getSniItemIsMenu(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  const int b = 0;
  return sd_bus_message_append_basic(reply, 'b', &b);
}

int TrayService::getSniMenu(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 'o', kMenuPath);
}

int TrayService::onSniActivate(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  int32_t x = 0, y = 0;
  int r = sd_bus_message_read(m, "ii", &x, &y);
  if (r < 0) return r;
  self->app_->toggleLanguage();
  return sd_bus_reply_method_return(m, "");
}

int TrayService::onSniNoopPoint(sd_bus_message *m, void *, sd_bus_error *) {
  int32_t x = 0, y = 0;
  int r = sd_bus_message_read(m, "ii", &x, &y);
  if (r < 0) return r;
  return sd_bus_reply_method_return(m, "");
}

int TrayService::onSniProvideToken(sd_bus_message *m, void *, sd_bus_error *) {
  const char *token = nullptr;
  int r = sd_bus_message_read(m, "s", &token);
  if (r < 0) return r;
  return sd_bus_reply_method_return(m, "");
}

int TrayService::onSniScroll(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  int32_t delta = 0;
  const char *orientation = nullptr;
  int r = sd_bus_message_read(m, "is", &delta, &orientation);
  if (r < 0) return r;
  if (orientation) {
    const int steps = self->scroll_.add(delta, orientation);
    if (steps != 0) self->app_->cycleLanguage(steps);
  }
  return sd_bus_reply_method_return(m, "");
}

// --- com.canonical.dbusmenu property & method callbacks ---

int TrayService::getMenuVersion(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  const uint32_t ver = 2;
  return sd_bus_message_append_basic(reply, 'u', &ver);
}

int TrayService::getMenuStatus(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 's', "normal");
}

int TrayService::getMenuTextDirection(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  return sd_bus_message_append_basic(reply, 's', "ltr");
}

int TrayService::getMenuIconThemePath(sd_bus *, const char *, const char *, const char *, sd_bus_message *reply, void *, sd_bus_error *) {
  int r = sd_bus_message_open_container(reply, 'a', "s");
  if (r < 0) return r;
  return sd_bus_message_close_container(reply);
}

int TrayService::onMenuGetLayout(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<TrayService *>(userdata);
  int32_t parentId = 0;
  int32_t recursionDepth = -1;
  int r = sd_bus_message_read(m, "ii", &parentId, &recursionDepth);
  if (r < 0) return r;
  std::unordered_set<std::string> props;
  r = readStringArray(m, props);
  if (r < 0) return r;

  self->menuModel_.rebuild(self->app_->core().menu());

  sd_bus_message *reply = nullptr;
  r = sd_bus_message_new_method_return(m, &reply);
  if (r < 0) return r;

  const uint32_t rev = self->menuModel_.revision();
  r = sd_bus_message_append_basic(reply, 'u', &rev);
  if (r < 0) {
    sd_bus_message_unref(reply);
    return r;
  }

  if (parentId == 0) {
    r = sd_bus_message_open_container(reply, 'r', "ia{sv}av");
    if (r >= 0) r = sd_bus_message_append_basic(reply, 'i', &parentId);
    if (r >= 0) r = appendRootProperties(reply, props);
    if (r >= 0) r = sd_bus_message_open_container(reply, 'a', "v");
    if (r >= 0 && recursionDepth != 0) {
      for (const auto &entry : self->menuModel_.entries()) {
        r = sd_bus_message_open_container(reply, 'v', "(ia{sv}av)");
        if (r >= 0) r = appendEntryLayout(reply, entry, props);
        if (r >= 0) r = sd_bus_message_close_container(reply);
        if (r < 0) break;
      }
    }
    if (r >= 0) r = sd_bus_message_close_container(reply);
    if (r >= 0) r = sd_bus_message_close_container(reply);
  } else if (const auto *entry = self->menuModel_.findById(parentId)) {
    r = appendEntryLayout(reply, *entry, props);
  } else {
    sd_bus_message_unref(reply);
    return sd_bus_error_set(retError, SD_BUS_ERROR_INVALID_ARGS, "Unknown menu item id");
  }

  if (r < 0) {
    sd_bus_message_unref(reply);
    return r;
  }
  r = sd_bus_send(nullptr, reply, nullptr);
  sd_bus_message_unref(reply);
  return r < 0 ? r : 1;
}

int TrayService::onMenuGetGroupProperties(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  std::vector<int32_t> ids;
  int r = sd_bus_message_enter_container(m, 'a', "i");
  if (r < 0) return r;
  int32_t id = 0;
  while ((r = sd_bus_message_read_basic(m, 'i', &id)) > 0) {
    ids.push_back(id);
  }
  if (r < 0) return r;
  r = sd_bus_message_exit_container(m);
  if (r < 0) return r;

  std::unordered_set<std::string> props;
  r = readStringArray(m, props);
  if (r < 0) return r;

  self->menuModel_.rebuild(self->app_->core().menu());

  sd_bus_message *reply = nullptr;
  r = sd_bus_message_new_method_return(m, &reply);
  if (r < 0) return r;

  r = sd_bus_message_open_container(reply, 'a', "(ia{sv})");
  if (r >= 0) {
    auto emitId = [&](int32_t itemId) -> int {
      if (itemId == 0) {
        int rc = sd_bus_message_open_container(reply, 'r', "ia{sv}");
        if (rc >= 0) rc = sd_bus_message_append_basic(reply, 'i', &itemId);
        if (rc >= 0) rc = appendRootProperties(reply, props);
        if (rc >= 0) rc = sd_bus_message_close_container(reply);
        return rc;
      }
      if (const auto *entry = self->menuModel_.findById(itemId)) {
        int rc = sd_bus_message_open_container(reply, 'r', "ia{sv}");
        if (rc >= 0) rc = sd_bus_message_append_basic(reply, 'i', &entry->id);
        if (rc >= 0) rc = appendEntryProperties(reply, *entry, props);
        if (rc >= 0) rc = sd_bus_message_close_container(reply);
        return rc;
      }
      return 0;
    };

    if (ids.empty()) {
      for (const auto &entry : self->menuModel_.entries()) {
        r = emitId(entry.id);
        if (r < 0) break;
      }
    } else {
      for (int32_t reqId : ids) {
        r = emitId(reqId);
        if (r < 0) break;
      }
    }
  }
  if (r >= 0) r = sd_bus_message_close_container(reply);

  if (r < 0) {
    sd_bus_message_unref(reply);
    return r;
  }
  r = sd_bus_send(nullptr, reply, nullptr);
  sd_bus_message_unref(reply);
  return r < 0 ? r : 1;
}

int TrayService::onMenuGetProperty(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<TrayService *>(userdata);
  int32_t id = 0;
  const char *name = nullptr;
  int r = sd_bus_message_read(m, "is", &id, &name);
  if (r < 0) return r;
  if (!name) return sd_bus_error_set(retError, SD_BUS_ERROR_INVALID_ARGS, "Missing property name");

  self->menuModel_.rebuild(self->app_->core().menu());

  sd_bus_message *reply = nullptr;
  r = sd_bus_message_new_method_return(m, &reply);
  if (r < 0) return r;

  auto replyString = [&](const std::string &v) -> int {
    int rc = sd_bus_message_open_container(reply, 'v', "s");
    if (rc >= 0) rc = sd_bus_message_append_basic(reply, 's', v.c_str());
    if (rc >= 0) rc = sd_bus_message_close_container(reply);
    return rc;
  };
  auto replyBool = [&](bool v) -> int {
    const int b = v ? 1 : 0;
    int rc = sd_bus_message_open_container(reply, 'v', "b");
    if (rc >= 0) rc = sd_bus_message_append_basic(reply, 'b', &b);
    if (rc >= 0) rc = sd_bus_message_close_container(reply);
    return rc;
  };
  auto replyInt = [&](int32_t v) -> int {
    int rc = sd_bus_message_open_container(reply, 'v', "i");
    if (rc >= 0) rc = sd_bus_message_append_basic(reply, 'i', &v);
    if (rc >= 0) rc = sd_bus_message_close_container(reply);
    return rc;
  };

  bool found = false;
  if (id == 0) {
    if (std::strcmp(name, "children-display") == 0) {
      r = replyString("submenu");
      found = true;
    }
  } else if (const auto *entry = self->menuModel_.findById(id)) {
    if (entry->kind == TrayMenuEntry::Kind::Separator) {
      if (std::strcmp(name, "type") == 0) {
        r = replyString("separator");
        found = true;
      } else if (std::strcmp(name, "visible") == 0) {
        r = replyBool(true);
        found = true;
      }
    } else {
      if (std::strcmp(name, "label") == 0) {
        r = replyString(entry->label);
        found = true;
      } else if (std::strcmp(name, "icon-name") == 0 && !entry->iconName.empty()) {
        r = replyString(entry->iconName);
        found = true;
      } else if (std::strcmp(name, "toggle-type") == 0 && entry->isRadio) {
        r = replyString("radio");
        found = true;
      } else if (std::strcmp(name, "toggle-state") == 0 && entry->isRadio) {
        r = replyInt(entry->checked ? 1 : 0);
        found = true;
      } else if (std::strcmp(name, "enabled") == 0) {
        r = replyBool(entry->enabled);
        found = true;
      } else if (std::strcmp(name, "visible") == 0) {
        r = replyBool(true);
        found = true;
      }
    }
  }

  if (!found) {
    sd_bus_message_unref(reply);
    return sd_bus_error_set(retError, SD_BUS_ERROR_UNKNOWN_PROPERTY, "Unknown menu property");
  }
  if (r < 0) {
    sd_bus_message_unref(reply);
    return r;
  }
  r = sd_bus_send(nullptr, reply, nullptr);
  sd_bus_message_unref(reply);
  return r < 0 ? r : 1;
}

int TrayService::onMenuAboutToShow(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  int32_t id = 0;
  int r = sd_bus_message_read(m, "i", &id);
  if (r < 0) return r;
  const bool changed = self->menuModel_.rebuild(self->app_->core().menu());
  const int needUpdate = changed ? 1 : 0;
  return sd_bus_reply_method_return(m, "b", needUpdate);
}

int TrayService::onMenuEvent(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<TrayService *>(userdata);
  int32_t id = 0;
  const char *eventId = nullptr;
  int r = sd_bus_message_read(m, "is", &id, &eventId);
  if (r < 0) return r;
  r = sd_bus_message_skip(m, "v");
  if (r < 0) return r;
  uint32_t timestamp = 0;
  r = sd_bus_message_read(m, "u", &timestamp);
  if (r < 0) return r;

  if (eventId && std::strcmp(eventId, "clicked") == 0) {
    if (const auto *entry = self->menuModel_.findById(id)) {
      self->scheduleMenuClick(*entry);
    }
  }
  return sd_bus_reply_method_return(m, "");
}

}  // namespace sebtype::daemon
