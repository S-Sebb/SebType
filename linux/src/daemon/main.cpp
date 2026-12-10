// SebType standalone Linux input method daemon (/usr/bin/sebtype-im). Apache-2.0, SebType.
#include "app.h"
#include "control_service.h"
#include "ibus_portal.h"
#include "tray_service.h"
#include "ui/popup_controller.h"
#include "wayland_im.h"
#include "xim_server.h"

#include <systemd/sd-bus.h>
#include <systemd/sd-event.h>

#include <cerrno>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>

#ifndef SEBTYPE_VERSION
#define SEBTYPE_VERSION "0.0.0"
#endif

namespace {

int onSignal(sd_event_source *, const struct signalfd_siginfo *, void *userdata) {
  auto *app = static_cast<sebtype::daemon::SebTypeApp *>(userdata);
  app->shutdown();
  sd_event_exit(app->eventLoop(), 0);
  return 0;
}

void printUsage(const char *argv0) {
  std::fprintf(stderr,
               "Usage: %s [OPTIONS]\n"
               "  --headless          Run without Wayland/X11 display (D-Bus, IBus portal, tray)\n"
               "  --config-dir PATH   Override configuration directory (sebtype.conf)\n"
               "  --data-dir PATH     Override user data / asset directory\n"
               "  --version           Print version and exit\n"
               "  -h, --help          Show this help\n",
               argv0);
}

}  // namespace

int main(int argc, char **argv) {
  sebtype::daemon::AppOptions opts;
  opts.version = SEBTYPE_VERSION;
  const char *wlSock = std::getenv("WAYLAND_SOCKET");
  opts.kwinManaged = (wlSock && *wlSock);

  for (int i = 1; i < argc; ++i) {
    const std::string arg = argv[i];
    if (arg == "--headless") {
      opts.headless = true;
    } else if (arg == "--version") {
      std::printf("sebtype-im %s\n", SEBTYPE_VERSION);
      return 0;
    } else if (arg == "-h" || arg == "--help") {
      printUsage(argv[0]);
      return 0;
    } else if (arg == "--config-dir") {
      if (i + 1 >= argc) {
        std::fprintf(stderr, "sebtype-im: --config-dir requires a path\n");
        return 2;
      }
      opts.configDir = argv[++i];
    } else if (arg.starts_with("--config-dir=")) {
      opts.configDir = arg.substr(std::strlen("--config-dir="));
    } else if (arg == "--data-dir") {
      if (i + 1 >= argc) {
        std::fprintf(stderr, "sebtype-im: --data-dir requires a path\n");
        return 2;
      }
      opts.dataDir = argv[++i];
    } else if (arg.starts_with("--data-dir=")) {
      opts.dataDir = arg.substr(std::strlen("--data-dir="));
    } else {
      std::fprintf(stderr, "sebtype-im: unknown option '%s'\n", arg.c_str());
      printUsage(argv[0]);
      return 2;
    }
  }

  // Block SIGTERM and SIGINT before creating sd-event signal handlers so shutdown runs cleanly on the loop.
  sigset_t mask;
  sigemptyset(&mask);
  sigaddset(&mask, SIGTERM);
  sigaddset(&mask, SIGINT);
  sigprocmask(SIG_BLOCK, &mask, nullptr);

  sd_event *event = nullptr;
  int r = sd_event_default(&event);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: sd_event_default failed: %s\n", std::strerror(-r));
    return 1;
  }

  sd_bus *bus = nullptr;
  r = sd_bus_open_user(&bus);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: sd_bus_open_user failed: %s\n", std::strerror(-r));
    sd_event_unref(event);
    return 1;
  }

  r = sd_bus_attach_event(bus, event, 0);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: sd_bus_attach_event failed: %s\n", std::strerror(-r));
    sd_bus_unref(bus);
    sd_event_unref(event);
    return 1;
  }

  sebtype::daemon::SebTypeApp app(event, std::move(opts));

  sd_event_source *sigtermSrc = nullptr;
  sd_event_source *sigintSrc = nullptr;
  sd_event_add_signal(event, &sigtermSrc, SIGTERM, &onSignal, &app);
  sd_event_add_signal(event, &sigintSrc, SIGINT, &onSignal, &app);

  sebtype::daemon::ControlService control(&app, bus);
  if (!control.start()) {
    std::fprintf(stderr, "sebtype-im: failed to export dev.sebb.SebType control service\n");
    sd_event_source_unref(sigtermSrc);
    sd_event_source_unref(sigintSrc);
    sd_bus_flush_close_unref(bus);
    sd_event_unref(event);
    return 1;
  }

  sebtype::daemon::ui::PopupController popup(&app, event, bus);
  app.setPopupController(&popup);
  popup.start();

  sebtype::daemon::TrayService tray(&app, bus, event);
  tray.start();

  sebtype::daemon::IbusPortal ibus(&app, bus, event);
  ibus.start();

  sebtype::daemon::WaylandIm wayland(&app, event, &popup);
  wayland.start();

  sebtype::daemon::XimServer xim(&app, event, &popup);
  xim.start();

  r = sd_event_loop(event);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: sd_event_loop exited with error: %s\n", std::strerror(-r));
  }

  app.shutdown();
  xim.stop();
  wayland.stop();
  ibus.stop();
  popup.stop();
  tray.stop();
  control.stop();

  sd_event_source_unref(sigtermSrc);
  sd_event_source_unref(sigintSrc);
  sd_bus_flush_close_unref(bus);
  sd_event_unref(event);
  return r < 0 ? 1 : 0;
}
