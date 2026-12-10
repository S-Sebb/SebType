// SebType D-Bus control service (dev.sebb.SebType / dev.sebb.SebType.Control1). Apache-2.0, SebType.
#include "control_service.h"

#include "app.h"

#include <cstdio>
#include <cstring>
#include <string>

namespace sebtype::daemon {

const sd_bus_vtable ControlService::kVtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_METHOD("State", "", "sbbs", &ControlService::onState, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SetLanguage", "s", "", &ControlService::onSetLanguage, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Forget", "s", "s", &ControlService::onForget, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("ReloadConfig", "", "", &ControlService::onReloadConfig, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Deploy", "b", "", &ControlService::onDeploy, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("ReloadJapanese", "b", "", &ControlService::onReloadJapanese, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Save", "", "", &ControlService::onSave, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Version", "", "s", &ControlService::onVersion, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("DebugInfo", "", "s", &ControlService::onDebugInfo, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Quit", "", "", &ControlService::onQuit, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_VTABLE_END,
};

ControlService::ControlService(SebTypeApp *app, sd_bus *bus) : app_(app), bus_(bus) {}

ControlService::~ControlService() { stop(); }

bool ControlService::start() {
  if (!bus_ || !app_) return false;
  int r = sd_bus_add_object_vtable(bus_, &vtableSlot_, kObjectPath, kInterface, kVtable, this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to add Control1 vtable: %s\n", std::strerror(-r));
    return false;
  }

  r = sd_bus_match_signal(bus_, &nameLostSlot_, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                          "org.freedesktop.DBus", "NameLost", &ControlService::onNameLost, this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: warning: NameLost match failed: %s\n", std::strerror(-r));
  }

  r = sd_bus_request_name(bus_, kBusName, SD_BUS_NAME_REPLACE_EXISTING | SD_BUS_NAME_ALLOW_REPLACEMENT);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to request bus name %s: %s\n", kBusName, std::strerror(-r));
    stop();
    return false;
  }
  nameAcquired_ = true;
  return true;
}

void ControlService::stop() {
  if (nameAcquired_ && bus_) {
    sd_bus_release_name(bus_, kBusName);
    nameAcquired_ = false;
  }
  if (nameLostSlot_) {
    sd_bus_slot_unref(nameLostSlot_);
    nameLostSlot_ = nullptr;
  }
  if (vtableSlot_) {
    sd_bus_slot_unref(vtableSlot_);
    vtableSlot_ = nullptr;
  }
}

int ControlService::onState(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  auto &core = self->app_->core();
  const char *lang = langId(core.language());
  const int latin = core.latin() ? 1 : 0;
  const int alternate = core.alternate() ? 1 : 0;
  const std::string icon = SebTypeApp::iconName(core.icon());
  return sd_bus_reply_method_return(m, "sbbs", lang, latin, alternate, icon.c_str());
}

int ControlService::onSetLanguage(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  const char *id = nullptr;
  int r = sd_bus_message_read(m, "s", &id);
  if (r < 0) return r;
  self->app_->selectLanguage(id ? std::string(id) : std::string{});
  return sd_bus_reply_method_return(m, "");
}

int ControlService::onForget(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  const char *id = nullptr;
  int r = sd_bus_message_read(m, "s", &id);
  if (r < 0) return r;
  const std::string err = self->app_->forget(id ? std::string(id) : std::string{});
  return sd_bus_reply_method_return(m, "s", err.c_str());
}

int ControlService::onReloadConfig(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  self->app_->reloadConfig();
  return sd_bus_reply_method_return(m, "");
}

int ControlService::onDeploy(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  int whenIdle = 0;
  int r = sd_bus_message_read(m, "b", &whenIdle);
  if (r < 0) return r;
  self->app_->deploy(whenIdle != 0);
  return sd_bus_reply_method_return(m, "");
}

int ControlService::onReloadJapanese(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  int whenIdle = 0;
  int r = sd_bus_message_read(m, "b", &whenIdle);
  if (r < 0) return r;
  self->app_->reloadJapanese(whenIdle != 0);
  return sd_bus_reply_method_return(m, "");
}

int ControlService::onSave(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  self->app_->save(/*immediate=*/false);
  return sd_bus_reply_method_return(m, "");
}

int ControlService::onVersion(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  return sd_bus_reply_method_return(m, "s", self->app_->options().version.c_str());
}

int ControlService::onDebugInfo(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  const std::string info = self->app_->debugInfo();
  return sd_bus_reply_method_return(m, "s", info.c_str());
}

int ControlService::onQuit(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  int r = sd_bus_reply_method_return(m, "");
  self->app_->requestQuit();
  return r;
}

int ControlService::onNameLost(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<ControlService *>(userdata);
  const char *name = nullptr;
  if (sd_bus_message_read(m, "s", &name) >= 0 && name && std::strcmp(name, kBusName) == 0 && self->nameAcquired_) {
    self->nameAcquired_ = false;
    self->app_->requestQuit();
  }
  return 0;
}

}  // namespace sebtype::daemon
