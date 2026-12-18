// SebType Apache-2.0 IBus Portal frontend (org.freedesktop.portal.IBus over sd-bus).
// Written from scratch for SebType. Apache-2.0, SebType.
#include "ibus_portal.h"
#include "ui/popup_controller.h"

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <unistd.h>

namespace sebtype::daemon {

namespace ibus {

Key keyFromIbus(uint32_t keyval, uint32_t state) {
  uint32_t mods = 0;
  if (state & kShiftMask) mods |= mod::Shift;
  if (state & kLockMask) mods |= mod::Lock;
  if (state & kControlMask) mods |= mod::Ctrl;
  if (state & kMod1Mask) mods |= mod::Alt;
  if (state & (kMod4Mask | kSuperMask)) mods |= mod::Super;
  if (state & kButtonMask) mods |= mod::NoTap;
  return Key{keyval, mods, (state & kReleaseMask) != 0};
}

ContentPolicy contentPolicyFromIbus(uint32_t purpose, uint32_t hints) {
  if (purpose == kPurposePassword || purpose == kPurposePin || (hints & kHintHiddenText)) {
    return ContentPolicy{/*bypassIme=*/true, Field::Password, /*learning=*/false};
  }
  if (hints & kHintPrivate) {
    return ContentPolicy{/*bypassIme=*/false, Field::Text, /*learning=*/false};
  }
  return ContentPolicy{/*bypassIme=*/false, Field::Text, /*learning=*/true};
}

std::string_view normalizeClientName(std::string_view name) {
  for (std::string_view prefix :
       {"gtk-im:", "gtk2-im:", "gtk3-im:", "gtk4-im:", "xim:", "ibus-x11:", "ibus:"}) {
    if (name.starts_with(prefix)) {
      name.remove_prefix(prefix.size());
      break;
    }
  }
  if (name.empty() || name == "(null)" || name == "QIBusInputContext" || name == "gtk-im" ||
      name == "gtk2-im" || name == "gtk3-im" || name == "gtk4-im" || name == "xim" ||
      name == "ibus-x11" || name == "ibus" || name == "fake") {
    return {};
  }
  return name;
}

bool isGenericClientName(std::string_view name) { return normalizeClientName(name).empty(); }

std::string scopeFromAuthenticatedPid(pid_t pid) {
  if (pid <= 0) return {};
  return "ibus-pid:" + std::to_string(pid);
}

size_t utf8CodePointCount(std::string_view text) {
  size_t count = 0;
  for (unsigned char c : text) {
    if ((c & 0xc0u) != 0x80u) ++count;
  }
  return count;
}

size_t utf8ByteOffsetForCodePoints(std::string_view text, size_t codePoints) {
  size_t seen = 0;
  size_t i = 0;
  while (i < text.size() && seen < codePoints) {
    const unsigned char c = static_cast<unsigned char>(text[i]);
    size_t step = 1;
    if ((c & 0x80u) == 0) step = 1;
    else if ((c & 0xe0u) == 0xc0u) step = 2;
    else if ((c & 0xf0u) == 0xe0u) step = 3;
    else if ((c & 0xf8u) == 0xf0u) step = 4;
    i = std::min(text.size(), i + step);
    ++seen;
  }
  return i;
}

uint32_t utf8CodePointsInPrefix(std::string_view text, size_t byteOffset) {
  const size_t clamped = std::min(byteOffset, text.size());
  return static_cast<uint32_t>(utf8CodePointCount(text.substr(0, clamped)));
}

SurroundingContext extractSurroundingContext(std::string_view text, uint32_t cursorCodePoints,
                                             uint32_t anchorCodePoints, size_t maxBeforeBytes, size_t maxAfterBytes) {
  const uint32_t cursorBytes = static_cast<uint32_t>(utf8ByteOffsetForCodePoints(text, cursorCodePoints));
  const uint32_t anchorBytes = static_cast<uint32_t>(utf8ByteOffsetForCodePoints(text, anchorCodePoints));
  return sebtype::daemon::extractSurroundingContext(text, cursorBytes, anchorBytes, maxBeforeBytes, maxAfterBytes);
}

PreeditData buildPreeditData(const Preedit &preedit) {
  PreeditData out;
  uint32_t cpPos = 0;
  for (const auto &seg : preedit.segments) {
    const uint32_t segLen = static_cast<uint32_t>(utf8CodePointCount(seg.text));
    out.text += seg.text;
    if (segLen > 0) {
      if (seg.underline) {
        out.attrs.push_back({kAttrTypeUnderline, kAttrUnderlineSingle, cpPos, cpPos + segLen});
      }
      if (seg.highlight) {
        out.attrs.push_back({kAttrTypeForeground, 0xffffffu, cpPos, cpPos + segLen});
        out.attrs.push_back({kAttrTypeBackground, 0xc2506au, cpPos, cpPos + segLen});
      }
    }
    cpPos += segLen;
  }
  out.visible = !out.text.empty();
  if (!out.visible) {
    out.cursorPos = 0;
  } else if (preedit.cursor < 0) {
    out.cursorPos = cpPos;
  } else {
    out.cursorPos = utf8CodePointsInPrefix(out.text, static_cast<size_t>(preedit.cursor));
  }
  return out;
}

}  // namespace ibus

namespace {

constexpr uint32_t kKeyBackSpace = 0xff08;
constexpr uint32_t kKeyCapsLock = 0xffe5;

int appendEmptyDict(sd_bus_message *m) {
  int r = sd_bus_message_open_container(m, 'a', "{sv}");
  if (r < 0) return r;
  return sd_bus_message_close_container(m);
}

int appendIbusAttributeVariant(sd_bus_message *m, const ibus::PreeditAttr &attr) {
  int r = sd_bus_message_open_container(m, 'v', "(sa{sv}uuuu)");
  if (r < 0) return r;
  r = sd_bus_message_open_container(m, 'r', "sa{sv}uuuu");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(m, 's', "IBusAttribute");
  if (r < 0) return r;
  r = appendEmptyDict(m);
  if (r < 0) return r;
  r = sd_bus_message_append(m, "uuuu", attr.type, attr.value, attr.start, attr.end);
  if (r < 0) return r;
  r = sd_bus_message_close_container(m);
  if (r < 0) return r;
  return sd_bus_message_close_container(m);
}

int appendIbusTextVariant(sd_bus_message *m, const std::string &text, const std::vector<ibus::PreeditAttr> &attrs = {}) {
  int r = sd_bus_message_open_container(m, 'v', "(sa{sv}sv)");
  if (r < 0) return r;
  r = sd_bus_message_open_container(m, 'r', "sa{sv}sv");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(m, 's', "IBusText");
  if (r < 0) return r;
  r = appendEmptyDict(m);
  if (r < 0) return r;
  r = sd_bus_message_append_basic(m, 's', text.c_str());
  if (r < 0) return r;

  // IBusAttrList variant: (sa{sv}av)
  r = sd_bus_message_open_container(m, 'v', "(sa{sv}av)");
  if (r < 0) return r;
  r = sd_bus_message_open_container(m, 'r', "sa{sv}av");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(m, 's', "IBusAttrList");
  if (r < 0) return r;
  r = appendEmptyDict(m);
  if (r < 0) return r;
  r = sd_bus_message_open_container(m, 'a', "v");
  if (r < 0) return r;
  for (const auto &attr : attrs) {
    r = appendIbusAttributeVariant(m, attr);
    if (r < 0) return r;
  }
  r = sd_bus_message_close_container(m);  // av
  if (r < 0) return r;
  r = sd_bus_message_close_container(m);  // (sa{sv}av)
  if (r < 0) return r;
  r = sd_bus_message_close_container(m);  // v
  if (r < 0) return r;

  r = sd_bus_message_close_container(m);  // (sa{sv}sv)
  if (r < 0) return r;
  return sd_bus_message_close_container(m);  // v
}

int appendIbusLookupTableVariant(sd_bus_message *m, const Page &page, uint32_t pageSize) {
  int r = sd_bus_message_open_container(m, 'v', "(sa{sv}uubbiavav)");
  if (r < 0) return r;
  r = sd_bus_message_open_container(m, 'r', "sa{sv}uubbiavav");
  if (r < 0) return r;
  r = sd_bus_message_append_basic(m, 's', "IBusLookupTable");
  if (r < 0) return r;
  r = appendEmptyDict(m);
  if (r < 0) return r;

  const uint32_t ps = pageSize > 0 ? pageSize : static_cast<uint32_t>(std::max<size_t>(1, page.items.size()));
  const uint32_t cursorPos = page.cursor >= 0 ? static_cast<uint32_t>(page.cursor) : 0u;
  const int cursorVisible = page.cursor >= 0 ? 1 : 0;
  const int round = 0;
  const int32_t orientation = 0;  // IBUS_ORIENTATION_HORIZONTAL
  r = sd_bus_message_append(m, "uubbi", ps, cursorPos, cursorVisible, round, orientation);
  if (r < 0) return r;

  // candidates: av of IBusText
  r = sd_bus_message_open_container(m, 'a', "v");
  if (r < 0) return r;
  for (const auto &item : page.items) {
    const std::string display = item.comment.empty() ? item.text : (item.text + " " + item.comment);
    r = appendIbusTextVariant(m, display);
    if (r < 0) return r;
  }
  r = sd_bus_message_close_container(m);
  if (r < 0) return r;

  // labels: av of IBusText
  r = sd_bus_message_open_container(m, 'a', "v");
  if (r < 0) return r;
  for (const auto &lbl : page.labels) {
    r = appendIbusTextVariant(m, lbl);
    if (r < 0) return r;
  }
  r = sd_bus_message_close_container(m);
  if (r < 0) return r;

  r = sd_bus_message_close_container(m);  // (sa{sv}uubbiavav)
  if (r < 0) return r;
  return sd_bus_message_close_container(m);  // v
}

// Extracts UTF-8 string from an IBusText variant `(sa{sv}sv)` (or plain string variant `s`).
bool readIbusTextVariant(sd_bus_message *m, std::string &out) {
  const char *contents = nullptr;
  char type = 0;
  if (sd_bus_message_peek_type(m, &type, &contents) <= 0 || type != 'v') return false;
  if (sd_bus_message_enter_container(m, 'v', contents) < 0) return false;

  bool ok = false;
  if (contents && std::strcmp(contents, "s") == 0) {
    const char *s = nullptr;
    if (sd_bus_message_read_basic(m, 's', &s) >= 0 && s) {
      out = s;
      ok = true;
    }
  } else if (contents && contents[0] == '(') {
    const std::string inner(contents + 1, std::strlen(contents) - 2);
    if (sd_bus_message_enter_container(m, 'r', inner.c_str()) >= 0) {
      const char *typeName = nullptr;
      const char *text = nullptr;
      if (sd_bus_message_read_basic(m, 's', &typeName) >= 0 &&
          sd_bus_message_skip(m, "a{sv}") >= 0 &&
          sd_bus_message_read_basic(m, 's', &text) >= 0 && text) {
        out = text;
        ok = true;
      }
      // Skip any remaining fields inside the struct (e.g. IBusAttrList variant).
      while (sd_bus_message_at_end(m, 0) == 0) {
        if (sd_bus_message_skip(m, nullptr) < 0) break;
      }
      sd_bus_message_exit_container(m);
    }
  } else {
    sd_bus_message_skip(m, contents);
  }

  sd_bus_message_exit_container(m);
  return ok;
}

std::string readProcComm(pid_t pid) {
  if (pid <= 0) return {};
  std::ifstream f("/proc/" + std::to_string(pid) + "/comm");
  std::string line;
  if (!std::getline(f, line)) return {};
  while (!line.empty() && (line.back() == '\n' || line.back() == '\r')) line.pop_back();
  return line;
}

}  // namespace

// --- IbusContext ---

const sd_bus_vtable IbusContext::kIcVtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_WRITABLE_PROPERTY("ContentType", "(uu)", &IbusContext::getContentTypeProp, &IbusContext::setContentTypeProp,
                             0, 0),
    SD_BUS_WRITABLE_PROPERTY("ClientCommitPreedit", "(b)", &IbusContext::getClientCommitPreeditProp,
                             &IbusContext::setClientCommitPreeditProp, 0, 0),
    SD_BUS_METHOD("ProcessKeyEvent", "uuu", "b", &IbusContext::onProcessKeyEvent, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("FocusIn", "", "", &IbusContext::onFocusInCall, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("FocusOut", "", "", &IbusContext::onFocusOutCall, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("Reset", "", "", &IbusContext::onResetCall, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SetCursorLocation", "iiii", "", &IbusContext::onSetCursorLocation, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SetCursorLocationRelative", "iiii", "", &IbusContext::onSetCursorLocationRelative,
                  SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SetCapabilities", "u", "", &IbusContext::onSetCapabilities, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SetContentType", "uu", "", &IbusContext::onSetContentType, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SetSurroundingText", "vuu", "", &IbusContext::onSetSurroundingText, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("PropertyActivate", "su", "", &IbusContext::onPropertyActivate, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SetEngine", "s", "", &IbusContext::onSetEngine, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_SIGNAL("CommitText", "v", 0),
    SD_BUS_SIGNAL("UpdatePreeditText", "vub", 0),
    SD_BUS_SIGNAL("UpdatePreeditTextWithMode", "vubu", 0),
    SD_BUS_SIGNAL("ShowPreeditText", "", 0),
    SD_BUS_SIGNAL("HidePreeditText", "", 0),
    SD_BUS_SIGNAL("UpdateAuxiliaryText", "vb", 0),
    SD_BUS_SIGNAL("ShowAuxiliaryText", "", 0),
    SD_BUS_SIGNAL("HideAuxiliaryText", "", 0),
    SD_BUS_SIGNAL("UpdateLookupTable", "vb", 0),
    SD_BUS_SIGNAL("ShowLookupTable", "", 0),
    SD_BUS_SIGNAL("HideLookupTable", "", 0),
    SD_BUS_SIGNAL("RequireSurroundingText", "", 0),
    SD_BUS_SIGNAL("DeleteSurroundingText", "iu", 0),
    SD_BUS_SIGNAL("ForwardKeyEvent", "uuu", 0),
    SD_BUS_SIGNAL("Enabled", "", 0),
    SD_BUS_SIGNAL("Disabled", "", 0),
    SD_BUS_VTABLE_END,
};

const sd_bus_vtable IbusContext::kServiceVtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_METHOD("Destroy", "", "", &IbusContext::onDestroy, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_VTABLE_END,
};

IbusContext::IbusContext(IbusPortal *portal, uint64_t id, std::string objectPath, std::string sender, std::string appId,
                         bool namedApp, std::string authScope)
    : portal_(portal),
      id_(id),
      objectPath_(std::move(objectPath)),
      sender_(std::move(sender)),
      appId_(std::move(appId)),
      namedApp_(namedApp),
      authScope_(std::move(authScope)) {}

IbusContext::~IbusContext() { unexport(); }

bool IbusContext::exportOnBus(sd_bus *bus) {
  bus_ = bus;
  int r = sd_bus_add_object_vtable(bus_, &icSlot_, objectPath_.c_str(), IbusPortal::kIcInterface, kIcVtable, this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to add IBus InputContext vtable %s: %s\n", objectPath_.c_str(),
                 std::strerror(-r));
    return false;
  }
  r = sd_bus_add_object_vtable(bus_, &serviceSlot_, objectPath_.c_str(), IbusPortal::kServiceInterface, kServiceVtable,
                               this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to add IBus Service vtable %s: %s\n", objectPath_.c_str(),
                 std::strerror(-r));
    unexport();
    return false;
  }
  return true;
}

void IbusContext::unexport() {
  if (serviceSlot_) {
    sd_bus_slot_unref(serviceSlot_);
    serviceSlot_ = nullptr;
  }
  if (icSlot_) {
    sd_bus_slot_unref(icSlot_);
    icSlot_ = nullptr;
  }
  bus_ = nullptr;
}

bool IbusContext::wantsPreeditInPanel(Lang lang, bool pinyinRowSetting) const {
  if ((capabilities_ & ibus::kCapPreeditText) == 0) return true;
  if (auto *popup = portal_->app()->popupController(); popup && popup->hasX11Popup()) {
    return lang == Lang::Chinese && pinyinRowSetting;
  }
  return false;
}

bool IbusContext::hasTrustedScope() const {
  return !authScope_.empty();
}

void IbusContext::invalidatePushedContext() {
  hasPushedContext_ = false;
  lastContext_ = {};
}

void IbusContext::forwardSurroundingContext(bool allowStart) {
  if (!portal_ || portal_->focusedContext() != this || !hasSurrounding_) return;
  if (policy_.bypassIme || policy_.field == Field::Password) return;
  auto *app = portal_->app();
  if (!app || app->core().field() == Field::Password) return;
  const Lang lang = app->core().language();
  Engine *e = app->core().running(lang);
  if (!e) {
    // Do not cold-start a stopped engine on FocusIn/SetSurroundingText; wait for a typing key.
    if (!allowStart || lang == Lang::English) return;
  } else if (e->composing()) {
    return;
  }

  const SurroundingContext next =
      ibus::extractSurroundingContext(surroundingText_, surroundingCursor_, surroundingAnchor_);
  if (hasPushedContext_ && lang == lastContextLang_ && next == lastContext_) return;
  hasPushedContext_ = true;
  lastContextLang_ = lang;
  lastContext_ = next;
  ++contextPushCount_;
  app->core().setContext(next.before, next.after, next.selection);
}

void IbusContext::onFocusIn() {
  auto *app = portal_->app();
  app->setActiveFrontend(this);
  app->focusApp(appId_);
  app->core().setScope(authScope_, hasTrustedScope());
  app->core().setField(policy_.field, policy_.learning);
  invalidatePushedContext();
  app->updateStatus();
  maybeRequestSurroundingText();
  forwardSurroundingContext();
}

void IbusContext::onFocusOut() {
  surroundingRequested_ = false;
  surroundingText_.clear();
  surroundingCursor_ = 0;
  surroundingAnchor_ = 0;
  hasSurrounding_ = false;
  invalidatePushedContext();
  auto *app = portal_->app();
  const bool inPanel = wantsPreeditInPanel(app->core().language(), app->core().settings().pinyinRow);
  if (!inPanel && clientCommitPreedit_) {
    app->core().clear();
  } else {
    app->core().focusOut();
  }
  app->update(this);
  app->core().setScope("", false);
  hideClientPreedit();
  hideLookupTable();
  hideAuxiliaryText();
  if (auto *popup = app->popupController()) popup->hide(/*immediate=*/true);
  app->clearActiveFrontend(this);
}

void IbusContext::onReset() {
  if (portal_->focusedContext() != this) return;
  invalidatePushedContext();
  auto *app = portal_->app();
  const bool inPanel = wantsPreeditInPanel(app->core().language(), app->core().settings().pinyinRow);
  if (!inPanel && clientCommitPreedit_) {
    app->core().clear();
  } else {
    app->core().focusOut();
  }
  app->update(this);
  hideClientPreedit();
  hideLookupTable();
  hideAuxiliaryText();
  if (auto *popup = app->popupController()) popup->hide(/*immediate=*/true);
}

void IbusContext::onContentType(uint32_t purpose, uint32_t hints) {
  purpose_ = purpose;
  hints_ = hints;
  policy_ = ibus::contentPolicyFromIbus(purpose, hints);
  if (policy_.bypassIme || policy_.field == Field::Password) {
    surroundingRequested_ = false;
    surroundingText_.clear();
    surroundingCursor_ = 0;
    surroundingAnchor_ = 0;
    hasSurrounding_ = false;
    invalidatePushedContext();
  }
  if (portal_->focusedContext() == this) {
    auto *app = portal_->app();
    app->core().setField(policy_.field, policy_.learning);
    if (policy_.bypassIme) {
      app->core().clear();
      hideClientPreedit();
      hideLookupTable();
      hideAuxiliaryText();
      if (auto *popup = app->popupController()) popup->hide(/*immediate=*/true);
    } else {
      maybeRequestSurroundingText();
      forwardSurroundingContext();
    }
  }
}

void IbusContext::onSurroundingText(std::string text, uint32_t cursorPos, uint32_t anchorPos) {
  if (policy_.bypassIme || policy_.field == Field::Password) {
    surroundingText_.clear();
    surroundingCursor_ = 0;
    surroundingAnchor_ = 0;
    hasSurrounding_ = false;
    invalidatePushedContext();
    return;
  }
  surroundingText_ = std::move(text);
  surroundingCursor_ = cursorPos;
  surroundingAnchor_ = anchorPos;
  hasSurrounding_ = true;
  if (portal_ && portal_->focusedContext() == this) {
    forwardSurroundingContext();
  }
}

void IbusContext::maybeRequestSurroundingText() {
  if (portal_->focusedContext() != this || policy_.bypassIme ||
      (capabilities_ & ibus::kCapSurroundingText) == 0) {
    surroundingRequested_ = false;
    return;
  }
  if (!surroundingRequested_) {
    surroundingRequested_ = true;
    emitSimpleSignal("RequireSurroundingText");
  }
}

sd_bus_message *IbusContext::newContextSignal(const char *member) const {
  if (!bus_ || sender_.empty()) return nullptr;
  sd_bus_message *sig = nullptr;
  if (sd_bus_message_new_signal(bus_, &sig, objectPath_.c_str(), IbusPortal::kIcInterface, member) < 0) {
    return nullptr;
  }
  if (sd_bus_message_set_destination(sig, sender_.c_str()) < 0) {
    sd_bus_message_unref(sig);
    return nullptr;
  }
  return sig;
}

void IbusContext::emitSimpleSignal(const char *member) const {
  sd_bus_message *sig = newContextSignal(member);
  if (!sig) return;
  sd_bus_send(bus_, sig, nullptr);
  sd_bus_message_unref(sig);
}

int IbusContext::checkOwner(sd_bus_message *m, sd_bus_error *retError) const {
  const char *caller = m ? sd_bus_message_get_sender(m) : nullptr;
  if (!caller || sender_.empty() || sender_ != caller) {
    return sd_bus_error_setf(retError, SD_BUS_ERROR_ACCESS_DENIED,
                             "InputContext %s belongs to another D-Bus connection", objectPath_.c_str());
  }
  return 0;
}

void IbusContext::applyUpdate(const PanelUpdate &u) {
  if (!bus_) return;

  if (u.deleteBefore > 0) {
    emitDeleteSurroundingText(-u.deleteBefore, static_cast<uint32_t>(u.deleteBefore));
    surroundingText_.clear();
    surroundingCursor_ = 0;
    surroundingAnchor_ = 0;
    hasSurrounding_ = false;
    invalidatePushedContext();
  }
  if (!u.commit.empty()) {
    if (preeditVisible_) hideClientPreedit();
    emitCommitText(u.commit);
    surroundingText_.clear();
    surroundingCursor_ = 0;
    surroundingAnchor_ = 0;
    hasSurrounding_ = false;
    invalidatePushedContext();
  }

  if ((capabilities_ & ibus::kCapPreeditText) && !u.preeditInPanel) {
    const ibus::PreeditData next = ibus::buildPreeditData(u.preedit);
    if (next != lastPreedit_ || next.visible != preeditVisible_) {
      emitPreedit(next);
    }
  } else if (preeditVisible_) {
    hideClientPreedit();
  }

  if (u.holdPanel) return;

  if (capabilities_ & ibus::kCapLookupTable) {
    if (!u.page.empty()) {
      emitLookupTable(u.page);
    } else if (lookupVisible_) {
      hideLookupTable();
    }
  }

  if (capabilities_ & ibus::kCapAuxiliaryText) {
    std::string auxText = u.aux;
    if (auxText.empty() && u.preeditInPanel && !u.preedit.empty()) {
      auxText = u.preedit.text();
    }
    if (auxText.empty() && !u.notice.empty()) {
      auxText = u.notice;
    }
    if (!auxText.empty()) {
      if (auxText != lastAux_ || !auxVisible_) emitAuxiliaryText(auxText);
    } else if (auxVisible_) {
      hideAuxiliaryText();
    }
  }

  if (auto *popup = portal_->app()->popupController(); popup && popup->hasX11Popup()) {
    auto *app = portal_->app();
    const bool trad = app->core().language() == Lang::Chinese && app->core().alternate();
    popup->showUpdate(ui::PopupBackend::X11, u, app->core().language(), app->uiLanguage(), trad, app->core().icon(),
                      ui::CaretRect{cursorX_, cursorY_, cursorW_, cursorH_, hasCursor_});
  }
}

void IbusContext::hideNotice() {
  if (auto *popup = portal_->app()->popupController()) {
    popup->hideNotice();
  }
}

void IbusContext::emitCommitText(const std::string &text) {
  sd_bus_message *sig = newContextSignal("CommitText");
  if (!sig) return;
  if (appendIbusTextVariant(sig, text) >= 0) {
    sd_bus_send(bus_, sig, nullptr);
  }
  sd_bus_message_unref(sig);
}

void IbusContext::emitDeleteSurroundingText(int32_t offset, uint32_t nchars) {
  sd_bus_message *sig = newContextSignal("DeleteSurroundingText");
  if (!sig) return;
  if (sd_bus_message_append(sig, "iu", offset, nchars) >= 0) {
    sd_bus_send(bus_, sig, nullptr);
  }
  sd_bus_message_unref(sig);
}

void IbusContext::emitPreedit(const ibus::PreeditData &data) {
  if (!bus_) return;
  const bool wasVisible = preeditVisible_;
  lastPreedit_ = data;
  preeditVisible_ = data.visible;

  const char *sigName = clientCommitPreedit_ ? "UpdatePreeditTextWithMode" : "UpdatePreeditText";
  sd_bus_message *sig = newContextSignal(sigName);
  if (!sig) return;
  int r = appendIbusTextVariant(sig, data.text, data.attrs);
  const int vis = data.visible ? 1 : 0;
  if (r >= 0) {
    if (clientCommitPreedit_) {
      r = sd_bus_message_append(sig, "ubu", data.cursorPos, vis, ibus::kPreeditCommit);
    } else {
      r = sd_bus_message_append(sig, "ub", data.cursorPos, vis);
    }
  }
  if (r >= 0) sd_bus_send(bus_, sig, nullptr);
  sd_bus_message_unref(sig);

  if (data.visible && !wasVisible) {
    emitSimpleSignal("ShowPreeditText");
  } else if (!data.visible && wasVisible) {
    emitSimpleSignal("HidePreeditText");
  }
}

void IbusContext::hideClientPreedit() {
  if (!preeditVisible_ && lastPreedit_.text.empty()) return;
  emitPreedit(ibus::PreeditData{});
}

void IbusContext::emitLookupTable(const Page &page) {
  if (!bus_) return;
  const bool wasVisible = lookupVisible_;
  lookupVisible_ = true;

  sd_bus_message *sig = newContextSignal("UpdateLookupTable");
  if (!sig) return;
  const uint32_t pageSize = static_cast<uint32_t>(std::max(1, portal_->app()->core().settings().pageSize));
  int r = appendIbusLookupTableVariant(sig, page, pageSize);
  const int vis = 1;
  if (r >= 0) r = sd_bus_message_append_basic(sig, 'b', &vis);
  if (r >= 0) sd_bus_send(bus_, sig, nullptr);
  sd_bus_message_unref(sig);

  if (!wasVisible) {
    emitSimpleSignal("ShowLookupTable");
  }
}

void IbusContext::hideLookupTable() {
  if (!lookupVisible_ || !bus_) return;
  lookupVisible_ = false;
  emitSimpleSignal("HideLookupTable");
}

void IbusContext::emitAuxiliaryText(const std::string &text) {
  if (!bus_) return;
  const bool wasVisible = auxVisible_;
  lastAux_ = text;
  auxVisible_ = true;

  sd_bus_message *sig = newContextSignal("UpdateAuxiliaryText");
  if (!sig) return;
  int r = appendIbusTextVariant(sig, text);
  const int vis = 1;
  if (r >= 0) r = sd_bus_message_append_basic(sig, 'b', &vis);
  if (r >= 0) sd_bus_send(bus_, sig, nullptr);
  sd_bus_message_unref(sig);

  if (!wasVisible) {
    emitSimpleSignal("ShowAuxiliaryText");
  }
}

void IbusContext::hideAuxiliaryText() {
  if (!auxVisible_ || !bus_) return;
  auxVisible_ = false;
  lastAux_.clear();
  emitSimpleSignal("HideAuxiliaryText");
}

int IbusContext::onProcessKeyEvent(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  uint32_t keyval = 0, keycode = 0, state = 0;
  int r = sd_bus_message_read(m, "uuu", &keyval, &keycode, &state);
  if (r < 0) return r;

  if (self->policy_.bypassIme) {
    const int taken = 0;
    return sd_bus_reply_method_return(m, "b", taken);
  }

  if (self->portal_->focusedContext() != self) {
    self->portal_->focusContext(self);
  }

  auto *app = self->portal_->app();
  if (app->core().field() != self->policy_.field || app->core().fieldLearning() != self->policy_.learning) {
    app->core().setField(self->policy_.field, self->policy_.learning);
  }

  const Key k = ibus::keyFromIbus(keyval, state);
  const Lang langBefore = app->core().language();
  if (k.sym == kKeyBackSpace && (k.mods & mod::Ctrl) && !k.release && self->hasSurrounding_ &&
      (self->capabilities_ & ibus::kCapSurroundingText)) {
    const size_t byteOff = ibus::utf8ByteOffsetForCodePoints(self->surroundingText_, self->surroundingCursor_);
    self->invalidatePushedContext();
    app->core().setContext(self->surroundingText_.substr(0, byteOff), {},
                           self->surroundingAnchor_ != self->surroundingCursor_);
  } else if (!k.release && typesText(k) && self->hasSurrounding_ && !self->hasPushedContext_) {
    self->forwardSurroundingContext(/*allowStart=*/true);
  }
  if (!k.release && !isModifier(k.sym)) self->invalidatePushedContext();

  const int taken = app->processKey(k, self) ? 1 : 0;
  if (app->core().language() != langBefore) {
    self->invalidatePushedContext();
    self->forwardSurroundingContext();
  } else if (!k.release && !isModifier(k.sym) && k.sym != kKeyCapsLock && !taken) {
    self->surroundingText_.clear();
    self->surroundingCursor_ = 0;
    self->surroundingAnchor_ = 0;
    self->hasSurrounding_ = false;
  }
  return sd_bus_reply_method_return(m, "b", taken);
}

int IbusContext::onFocusInCall(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  self->portal_->focusContext(self);
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onFocusOutCall(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  self->portal_->unfocusContext(self);
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onResetCall(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  self->onReset();
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onSetCursorLocation(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  int32_t x = 0, y = 0, w = 0, h = 0;
  int r = sd_bus_message_read(m, "iiii", &x, &y, &w, &h);
  if (r < 0) return r;
  self->cursorX_ = x;
  self->cursorY_ = y;
  self->cursorW_ = w;
  self->cursorH_ = h;
  self->hasCursor_ = true;
  if (self->portal_->focusedContext() == self) {
    if (auto *popup = self->portal_->app()->popupController()) {
      popup->repositionX11(ui::CaretRect{x, y, w, h, true});
    }
  }
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onSetCursorLocationRelative(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  int32_t x = 0, y = 0, w = 0, h = 0;
  int r = sd_bus_message_read(m, "iiii", &x, &y, &w, &h);
  if (r < 0) return r;
  // Surface-relative coordinates cannot be used directly as absolute X11 root coordinates.
  // Clear hasCursor_ so X11Popup falls back safely instead of jumping near the screen origin.
  self->hasCursor_ = false;
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onSetCapabilities(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  uint32_t caps = 0;
  int r = sd_bus_message_read(m, "u", &caps);
  if (r < 0) return r;
  self->capabilities_ = caps;
  self->maybeRequestSurroundingText();
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onSetContentType(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  uint32_t purpose = 0, hints = 0;
  int r = sd_bus_message_read(m, "uu", &purpose, &hints);
  if (r < 0) return r;
  self->onContentType(purpose, hints);
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onSetSurroundingText(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  std::string text;
  const bool parsed = readIbusTextVariant(m, text);
  uint32_t cursorPos = 0, anchorPos = 0;
  int r = sd_bus_message_read(m, "uu", &cursorPos, &anchorPos);
  if (r < 0) return r;
  if (parsed) {
    self->onSurroundingText(std::move(text), cursorPos, anchorPos);
  }
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onPropertyActivate(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  const char *name = nullptr;
  uint32_t state = 0;
  int r = sd_bus_message_read(m, "su", &name, &state);
  if (r < 0) return r;
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onSetEngine(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  const char *name = nullptr;
  int r = sd_bus_message_read(m, "s", &name);
  if (r < 0) return r;
  return sd_bus_reply_method_return(m, "");
}

int IbusContext::onDestroy(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusContext *>(userdata);
  if (int r = self->checkOwner(m, retError); r < 0) return r;
  const uint64_t id = self->id_;
  auto *portal = self->portal_;
  int r = sd_bus_reply_method_return(m, "");
  portal->scheduleDestroyContext(id);
  return r;
}

int IbusContext::getContentTypeProp(sd_bus *b, const char *, const char *, const char *, sd_bus_message *reply, void *u,
                                    sd_bus_error *err) {
  auto *self = static_cast<IbusContext *>(u);
  if (int r = self->checkOwner(sd_bus_get_current_message(b), err); r < 0) return r;
  return sd_bus_message_append(reply, "(uu)", self->purpose_, self->hints_);
}

int IbusContext::setContentTypeProp(sd_bus *b, const char *, const char *, const char *, sd_bus_message *val, void *u,
                                    sd_bus_error *err) {
  auto *self = static_cast<IbusContext *>(u);
  if (int r = self->checkOwner(sd_bus_get_current_message(b), err); r < 0) return r;
  uint32_t purpose = 0, hints = 0;
  int r = sd_bus_message_read(val, "(uu)", &purpose, &hints);
  if (r < 0) return r;
  self->onContentType(purpose, hints);
  return 0;
}

int IbusContext::getClientCommitPreeditProp(sd_bus *b, const char *, const char *, const char *, sd_bus_message *reply,
                                            void *u, sd_bus_error *err) {
  auto *self = static_cast<IbusContext *>(u);
  if (int r = self->checkOwner(sd_bus_get_current_message(b), err); r < 0) return r;
  const int bval = self->clientCommitPreedit_ ? 1 : 0;
  return sd_bus_message_append(reply, "(b)", bval);
}

int IbusContext::setClientCommitPreeditProp(sd_bus *b, const char *, const char *, const char *, sd_bus_message *val,
                                            void *u, sd_bus_error *err) {
  auto *self = static_cast<IbusContext *>(u);
  if (int r = self->checkOwner(sd_bus_get_current_message(b), err); r < 0) return r;
  int bval = 0;
  int r = sd_bus_message_read(val, "(b)", &bval);
  if (r < 0) return r;
  self->clientCommitPreedit_ = (bval != 0);
  return 0;
}

// --- IbusPortal ---

const sd_bus_vtable IbusPortal::kPortalVtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_METHOD("CreateInputContext", "s", "o", &IbusPortal::onCreateInputContext, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_VTABLE_END,
};

IbusPortal::IbusPortal(SebTypeApp *app, sd_bus *bus, sd_event *event) : app_(app), bus_(bus), event_(event) {}

IbusPortal::~IbusPortal() { stop(); }

bool IbusPortal::start() {
  if (!app_ || !bus_ || !event_) return false;

  app_->addDebugInfoContributor([this](std::ostringstream &out) {
    out << "ibus_portal=" << (nameAcquired_ ? "active" : "inactive") << "\n"
        << "ibus_contexts=" << contexts_.size() << "\n";
  });

  int r = sd_bus_add_object_vtable(bus_, &portalSlot_, kPortalPath, kPortalInterface, kPortalVtable, this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: failed to export IBus portal vtable: %s\n", std::strerror(-r));
    return false;
  }

  r = sd_bus_match_signal(bus_, &ownerWatchSlot_, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                          "org.freedesktop.DBus", "NameOwnerChanged", &IbusPortal::onNameOwnerChanged, this);
  if (r < 0) {
    std::fprintf(stderr, "sebtype-im: warning: IBus NameOwnerChanged watch failed: %s\n", std::strerror(-r));
  }

  r = sd_bus_request_name(bus_, kBusName, SD_BUS_NAME_REPLACE_EXISTING | SD_BUS_NAME_ALLOW_REPLACEMENT);
  if (r < 0) {
    // Non-fatal per design: another IBus daemon may already own org.freedesktop.portal.IBus.
    std::fprintf(stderr, "sebtype-im: warning: could not claim %s: %s\n", kBusName, std::strerror(-r));
    return false;
  }
  nameAcquired_ = true;
  return true;
}

void IbusPortal::stop() {
  if (destroyDefer_) {
    sd_event_source_unref(destroyDefer_);
    destroyDefer_ = nullptr;
  }
  pendingDestroy_.clear();
  if (focused_) {
    app_->core().setScope("", false);
    app_->clearActiveFrontend(focused_);
    focused_ = nullptr;
  }
  contexts_.clear();
  if (nameAcquired_ && bus_) {
    sd_bus_release_name(bus_, kBusName);
    nameAcquired_ = false;
  }
  if (ownerWatchSlot_) {
    sd_bus_slot_unref(ownerWatchSlot_);
    ownerWatchSlot_ = nullptr;
  }
  if (portalSlot_) {
    sd_bus_slot_unref(portalSlot_);
    portalSlot_ = nullptr;
  }
}

void IbusPortal::focusContext(IbusContext *ctx) {
  if (focused_ == ctx) return;
  if (focused_) focused_->onFocusOut();
  focused_ = ctx;
  if (focused_) focused_->onFocusIn();
}

void IbusPortal::unfocusContext(IbusContext *ctx) {
  if (focused_ != ctx) return;
  focused_->onFocusOut();
  focused_ = nullptr;
}

void IbusPortal::scheduleDestroyContext(uint64_t id) {
  pendingDestroy_.push_back(id);
  if (!event_) {
    destroyContextNow(id);
    return;
  }
  if (!destroyDefer_) {
    sd_event_add_defer(event_, &destroyDefer_, &IbusPortal::onDestroyDefer, this);
  } else {
    sd_event_source_set_enabled(destroyDefer_, SD_EVENT_ONESHOT);
  }
}

int IbusPortal::onDestroyDefer(sd_event_source *, void *userdata) {
  auto *self = static_cast<IbusPortal *>(userdata);
  auto ids = std::move(self->pendingDestroy_);
  self->pendingDestroy_.clear();
  for (uint64_t id : ids) {
    self->destroyContextNow(id);
  }
  return 0;
}

void IbusPortal::destroyContextNow(uint64_t id) {
  auto it = contexts_.find(id);
  if (it == contexts_.end()) return;
  IbusContext *ctx = it->second.get();
  if (focused_ == ctx) {
    app_->core().clear();
    app_->core().setScope("", false);
    focused_ = nullptr;
    app_->clearActiveFrontend(ctx);
  }
  if (!ctx->namedApp()) {
    app_->forgetApp(ctx->appId());
  }
  contexts_.erase(it);
}

void IbusPortal::destroyContextsForSender(const std::string &sender) {
  std::vector<uint64_t> toRemove;
  for (const auto &[id, ctx] : contexts_) {
    if (ctx->sender() == sender) toRemove.push_back(id);
  }
  for (uint64_t id : toRemove) {
    destroyContextNow(id);
  }
}

std::pair<std::string, bool> IbusPortal::resolveAppIdentity(sd_bus_message *m, const std::string &clientName,
                                                            uint64_t id) {
  if (const std::string_view normalized = ibus::normalizeClientName(clientName); !normalized.empty()) {
    return {std::string(normalized), true};
  }
  sd_bus_creds *creds = nullptr;
  if (sd_bus_query_sender_creds(m, SD_BUS_CREDS_PID | SD_BUS_CREDS_COMM, &creds) >= 0 && creds) {
    const char *comm = nullptr;
    if (sd_bus_creds_get_comm(creds, &comm) >= 0 && comm && *comm) {
      std::string name(comm);
      sd_bus_creds_unref(creds);
      return {std::move(name), true};
    }
    pid_t pid = 0;
    if (sd_bus_creds_get_pid(creds, &pid) >= 0 && pid > 0) {
      std::string procComm = readProcComm(pid);
      sd_bus_creds_unref(creds);
      if (!procComm.empty()) return {std::move(procComm), true};
    } else {
      sd_bus_creds_unref(creds);
    }
  }
  return {"ibus-ic-" + std::to_string(id), false};
}

std::string IbusPortal::resolveAuthenticatedScope(sd_bus_message *m) {
  if (!m) return {};
  sd_bus_creds *creds = nullptr;
  if (sd_bus_query_sender_creds(m, SD_BUS_CREDS_PID, &creds) < 0 || !creds) return {};
  pid_t pid = 0;
  const bool ok = (sd_bus_creds_get_pid(creds, &pid) >= 0 && pid > 0);
  sd_bus_creds_unref(creds);
  return ok ? ibus::scopeFromAuthenticatedPid(pid) : std::string{};
}

int IbusPortal::onCreateInputContext(sd_bus_message *m, void *userdata, sd_bus_error *retError) {
  auto *self = static_cast<IbusPortal *>(userdata);
  const char *clientName = nullptr;
  int r = sd_bus_message_read(m, "s", &clientName);
  if (r < 0) return r;

  const uint64_t id = self->nextId_++;
  // Include PID so restarting the daemon never reuses an InputContext object path;
  // Qt 5.15's QIBusPlatformInputContext reconnects without Qt::UniqueConnection and
  // would bind CommitText twice if the path matched (double-typing in WeChat).
  const std::string path =
      "/org/freedesktop/IBus/InputContext_" + std::to_string(::getpid()) + "_" + std::to_string(id);
  const char *senderCStr = sd_bus_message_get_sender(m);
  const std::string sender = senderCStr ? senderCStr : "";
  auto [appId, namedApp] = self->resolveAppIdentity(m, clientName ? clientName : "", id);
  std::string authScope = self->resolveAuthenticatedScope(m);

  auto ctx = std::make_unique<IbusContext>(self, id, path, sender, std::move(appId), namedApp, std::move(authScope));
  if (!ctx->exportOnBus(self->bus_)) {
    return sd_bus_error_set(retError, SD_BUS_ERROR_FAILED, "Failed to export IBus InputContext");
  }
  self->contexts_.emplace(id, std::move(ctx));
  return sd_bus_reply_method_return(m, "o", path.c_str());
}

int IbusPortal::onNameOwnerChanged(sd_bus_message *m, void *userdata, sd_bus_error *) {
  auto *self = static_cast<IbusPortal *>(userdata);
  const char *name = nullptr;
  const char *oldOwner = nullptr;
  const char *newOwner = nullptr;
  if (sd_bus_message_read(m, "sss", &name, &oldOwner, &newOwner) < 0) return 0;
  if (name && oldOwner && *oldOwner && std::strcmp(name, oldOwner) == 0 && (!newOwner || !*newOwner)) {
    self->destroyContextsForSender(oldOwner);
  }
  return 0;
}

}  // namespace sebtype::daemon
