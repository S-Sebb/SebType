// SebType D-Bus control service (dev.sebb.SebType / dev.sebb.SebType.Control1). Apache-2.0, SebType.
#pragma once

#include <systemd/sd-bus.h>

namespace sebtype::daemon {

class SebTypeApp;

class ControlService {
 public:
  static constexpr const char *kBusName = "dev.sebb.SebType";
  static constexpr const char *kObjectPath = "/dev/sebb/SebType";
  static constexpr const char *kInterface = "dev.sebb.SebType.Control1";

  ControlService(SebTypeApp *app, sd_bus *bus);
  ~ControlService();

  ControlService(const ControlService &) = delete;
  ControlService &operator=(const ControlService &) = delete;

  bool start();
  void stop();

 private:
  static const sd_bus_vtable kVtable[];
  static int onState(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSetLanguage(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onForget(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onReloadConfig(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onDeploy(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onReloadJapanese(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onSave(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onVersion(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onDebugInfo(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onQuit(sd_bus_message *m, void *userdata, sd_bus_error *retError);
  static int onNameLost(sd_bus_message *m, void *userdata, sd_bus_error *retError);

  SebTypeApp *app_ = nullptr;
  sd_bus *bus_ = nullptr;
  sd_bus_slot *vtableSlot_ = nullptr;
  sd_bus_slot *nameLostSlot_ = nullptr;
  bool nameAcquired_ = false;
};

}  // namespace sebtype::daemon
