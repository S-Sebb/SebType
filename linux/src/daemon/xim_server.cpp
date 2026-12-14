// SebType Apache-2.0 self-owned XIM server (XMODIFIERS=@im=sebtype over raw libxcb + libxkbcommon).
// Written from scratch for SebType. Apache-2.0, SebType.
#include "xim_server.h"

#include "ui/popup_controller.h"

#include <xkbcommon/xkbcommon-keysyms.h>
#include <xkbcommon/xkbcommon-names.h>

#include <algorithm>
#include <cctype>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <sstream>

namespace sebtype::daemon {

namespace xim {

// --- WireReader ---

bool WireReader::skip(size_t n) {
  if (n > remaining()) return false;
  pos_ += n;
  return true;
}

bool WireReader::skipPad4() { return skip(pad4(pos_)); }

bool WireReader::readU8(uint8_t &out) {
  if (remaining() < 1) return false;
  out = data_[pos_++];
  return true;
}

bool WireReader::readU16(uint16_t &out) {
  if (remaining() < 2) return false;
  const uint16_t b0 = data_[pos_];
  const uint16_t b1 = data_[pos_ + 1];
  pos_ += 2;
  out = (order_ == ByteOrder::Big) ? static_cast<uint16_t>((b0 << 8) | b1)
                                   : static_cast<uint16_t>(b0 | (b1 << 8));
  return true;
}

bool WireReader::readI16(int16_t &out) {
  uint16_t u = 0;
  if (!readU16(u)) return false;
  out = static_cast<int16_t>(u);
  return true;
}

bool WireReader::readU32(uint32_t &out) {
  if (remaining() < 4) return false;
  const uint32_t b0 = data_[pos_];
  const uint32_t b1 = data_[pos_ + 1];
  const uint32_t b2 = data_[pos_ + 2];
  const uint32_t b3 = data_[pos_ + 3];
  pos_ += 4;
  out = (order_ == ByteOrder::Big) ? ((b0 << 24) | (b1 << 16) | (b2 << 8) | b3)
                                   : (b0 | (b1 << 8) | (b2 << 16) | (b3 << 24));
  return true;
}

bool WireReader::readBytes(size_t n, std::span<const uint8_t> &out) {
  if (n > remaining()) return false;
  out = data_.subspan(pos_, n);
  pos_ += n;
  return true;
}

bool WireReader::readStr8(std::string &out) {
  uint8_t len = 0;
  if (!readU8(len)) return false;
  std::span<const uint8_t> bytes;
  if (!readBytes(len, bytes)) return false;
  out.assign(reinterpret_cast<const char *>(bytes.data()), bytes.size());
  return true;
}

bool WireReader::readStr16(std::string &out) {
  uint16_t len = 0;
  if (!readU16(len)) return false;
  std::span<const uint8_t> bytes;
  if (!readBytes(len, bytes)) return false;
  out.assign(reinterpret_cast<const char *>(bytes.data()), bytes.size());
  return true;
}

// --- WireWriter ---

void WireWriter::writeU8(uint8_t v) { buf_.push_back(v); }

void WireWriter::writeU16(uint16_t v) {
  if (order_ == ByteOrder::Big) {
    buf_.push_back(static_cast<uint8_t>((v >> 8) & 0xffu));
    buf_.push_back(static_cast<uint8_t>(v & 0xffu));
  } else {
    buf_.push_back(static_cast<uint8_t>(v & 0xffu));
    buf_.push_back(static_cast<uint8_t>((v >> 8) & 0xffu));
  }
}

void WireWriter::writeI16(int16_t v) { writeU16(static_cast<uint16_t>(v)); }

void WireWriter::writeU32(uint32_t v) {
  if (order_ == ByteOrder::Big) {
    buf_.push_back(static_cast<uint8_t>((v >> 24) & 0xffu));
    buf_.push_back(static_cast<uint8_t>((v >> 16) & 0xffu));
    buf_.push_back(static_cast<uint8_t>((v >> 8) & 0xffu));
    buf_.push_back(static_cast<uint8_t>(v & 0xffu));
  } else {
    buf_.push_back(static_cast<uint8_t>(v & 0xffu));
    buf_.push_back(static_cast<uint8_t>((v >> 8) & 0xffu));
    buf_.push_back(static_cast<uint8_t>((v >> 16) & 0xffu));
    buf_.push_back(static_cast<uint8_t>((v >> 24) & 0xffu));
  }
}

void WireWriter::writeBytes(std::span<const uint8_t> bytes) {
  buf_.insert(buf_.end(), bytes.begin(), bytes.end());
}

void WireWriter::writeString(std::string_view s) {
  buf_.insert(buf_.end(), s.begin(), s.end());
}

void WireWriter::padTo4() {
  const size_t p = pad4(buf_.size());
  for (size_t i = 0; i < p; ++i) buf_.push_back(0u);
}

std::vector<uint8_t> WireWriter::finishPacket(uint8_t majorOpcode, uint8_t minorOpcode) {
  padTo4();
  const size_t units = buf_.size() / 4u;
  if (units > 0xffffu) return {};
  std::vector<uint8_t> pkt;
  pkt.reserve(4u + buf_.size());
  pkt.push_back(majorOpcode);
  pkt.push_back(minorOpcode);
  const uint16_t len16 = static_cast<uint16_t>(units);
  if (order_ == ByteOrder::Big) {
    pkt.push_back(static_cast<uint8_t>((len16 >> 8) & 0xffu));
    pkt.push_back(static_cast<uint8_t>(len16 & 0xffu));
  } else {
    pkt.push_back(static_cast<uint8_t>(len16 & 0xffu));
    pkt.push_back(static_cast<uint8_t>((len16 >> 8) & 0xffu));
  }
  pkt.insert(pkt.end(), buf_.begin(), buf_.end());
  return pkt;
}

// --- Pure helpers ---

std::string encodeCompoundTextUtf8(std::string_view utf8) {
  if (utf8.empty()) return {};
  bool pureAscii = true;
  for (unsigned char c : utf8) {
    if (!((c >= 0x20u && c <= 0x7eu) || c == '\t' || c == '\n')) {
      pureAscii = false;
      break;
    }
  }
  if (pureAscii) return std::string(utf8);
  // ISO-2022 UTF-8 escape sequence recognized natively by libX11's lcUTF8.c (X11R6.6+).
  std::string out;
  out.reserve(utf8.size() + 6u);
  out.append("\x1b%G", 3);
  out.append(utf8);
  out.append("\x1b%@", 3);
  return out;
}

std::string encodeText(std::string_view utf8, TextEncoding encoding) {
  if (encoding == TextEncoding::Utf8String) return std::string(utf8);
  return encodeCompoundTextUtf8(utf8);
}

std::string parseWmClass(std::string_view raw) {
  if (raw.empty()) return {};
  const size_t firstNul = raw.find('\0');
  const std::string_view instance = (firstNul == std::string_view::npos) ? raw : raw.substr(0, firstNul);
  std::string_view resClass;
  if (firstNul != std::string_view::npos && firstNul + 1u < raw.size()) {
    const std::string_view rest = raw.substr(firstNul + 1u);
    const size_t secondNul = rest.find('\0');
    resClass = (secondNul == std::string_view::npos) ? rest : rest.substr(0, secondNul);
  }
  if (!resClass.empty()) return std::string(resClass);
  return std::string(instance);
}

uint32_t keyModsFromX11State(uint16_t state) {
  uint32_t mods = 0;
  if (state & 0x0001u) mods |= mod::Shift;
  if (state & 0x0002u) mods |= mod::Lock;
  if (state & 0x0004u) mods |= mod::Ctrl;
  if (state & 0x0008u) mods |= mod::Alt;
  if (state & 0x0040u) mods |= mod::Super;
  if (state & 0x1f00u) mods |= mod::NoTap;  // Button1Mask..Button5Mask
  return mods;
}

XkbRuleNamesData parseXkbRulesNames(std::string_view raw) {
  XkbRuleNamesData out;
  std::string *fields[5] = {&out.rules, &out.model, &out.layout, &out.variant, &out.options};
  size_t pos = 0;
  for (int i = 0; i < 5 && pos < raw.size(); ++i) {
    const size_t nul = raw.find('\0', pos);
    if (nul == std::string_view::npos) {
      *fields[i] = std::string(raw.substr(pos));
      break;
    }
    *fields[i] = std::string(raw.substr(pos, nul - pos));
    pos = nul + 1u;
  }
  return out;
}

std::string buildLocalesReply(std::string_view envLocale) {
  std::vector<std::string> locales = {
      "C",     "POSIX", "en",    "en_US", "en_GB", "en_AU", "en_CA", "zh",    "zh_CN", "zh_TW", "zh_HK",
      "zh_SG", "ja",    "ja_JP", "ko",    "ko_KR", "fr",    "fr_FR", "fr_CA", "de",    "de_DE", "de_AT",
      "de_CH", "es",    "es_ES", "es_MX", "pt",    "pt_BR", "pt_PT", "it",    "it_IT", "nl",    "nl_NL",
      "pl",    "pl_PL", "ru",    "ru_RU", "sv",    "sv_SE", "tr",    "tr_TR", "vi",    "vi_VN", "th",
      "th_TH", "uk",    "uk_UA", "cs",    "cs_CZ",
  };

  auto maybeAdd = [&](std::string_view loc) {
    if (loc.empty()) return;
    const size_t cut = loc.find_first_of(".@");
    if (cut != std::string_view::npos) loc = loc.substr(0, cut);
    if (loc.empty() || loc.size() > 32) return;
    for (unsigned char c : loc) {
      if (!(std::isalnum(c) || c == '_' || c == '-')) return;
    }
    if (std::ranges::find(locales, loc) == locales.end()) {
      locales.emplace_back(loc);
    }
    if (const size_t under = loc.find('_'); under != std::string_view::npos && under > 0) {
      const std::string_view lang = loc.substr(0, under);
      if (std::ranges::find(locales, lang) == locales.end()) {
        locales.emplace_back(lang);
      }
    }
  };

  if (!envLocale.empty()) {
    maybeAdd(envLocale);
  } else {
    for (const char *var : {"LC_ALL", "LC_CTYPE", "LANG"}) {
      if (const char *v = std::getenv(var); v && *v) {
        maybeAdd(v);
        break;
      }
    }
  }

  std::string reply = "@locale=";
  for (size_t i = 0; i < locales.size(); ++i) {
    if (i > 0) reply.push_back(',');
    reply += locales[i];
  }
  return reply;
}

uint32_t lookupCoreKeysym(std::span<const uint32_t> keysyms, uint8_t minKeycode, uint8_t maxKeycode,
                          uint8_t symsPerKeycode, uint8_t keycode, uint16_t state) {
  if (symsPerKeycode == 0 || keycode < minKeycode || keycode > maxKeycode) return 0u;
  const size_t base = static_cast<size_t>(keycode - minKeycode) * symsPerKeycode;
  if (base >= keysyms.size()) return 0u;

  auto symAt = [&](size_t col) -> uint32_t {
    if (col >= symsPerKeycode || base + col >= keysyms.size()) return 0u;
    return keysyms[base + col];
  };

  const size_t group = static_cast<size_t>((state >> 13) & 0x03u);
  size_t colBase = 0u;
  if (group > 0u && (group * 2u) < symsPerKeycode && symAt(group * 2u) != 0u) {
    colBase = group * 2u;
  }

  const uint32_t col0 = symAt(colBase);
  const uint32_t col1 = symAt(colBase + 1u);
  if (col0 == 0u && col1 == 0u) return 0u;

  const bool shifted = (state & 0x0001u) != 0;
  const bool locked = (state & 0x0002u) != 0;
  const bool numLock = (state & 0x0010u) != 0;
  const bool isKeypadNav = (col0 >= XKB_KEY_KP_Home && col0 <= XKB_KEY_KP_Delete);

  if (numLock && isKeypadNav && col1 != 0u) {
    return shifted ? col0 : col1;
  }
  if (shifted) {
    if (col1 != 0u) return col1;
    return static_cast<uint32_t>(xkb_keysym_to_upper(static_cast<xkb_keysym_t>(col0)));
  }
  if (locked) {
    return static_cast<uint32_t>(xkb_keysym_to_upper(static_cast<xkb_keysym_t>(col0)));
  }
  return col0;
}

bool parseX11KeyEvent(std::span<const uint8_t> bytes, ByteOrder order, X11KeyEventData &out) {
  if (bytes.size() < 32u) return false;
  WireReader r(bytes.subspan(0, 32u), order);
  uint8_t pad0 = 0;
  if (!r.readU8(out.responseType) || !r.readU8(out.detail) || !r.readU16(out.sequence) || !r.readU32(out.time) ||
      !r.readU32(out.root) || !r.readU32(out.event) || !r.readU32(out.child) || !r.readI16(out.rootX) ||
      !r.readI16(out.rootY) || !r.readI16(out.eventX) || !r.readI16(out.eventY) || !r.readU16(out.state) ||
      !r.readU8(out.sameScreen) || !r.readU8(pad0)) {
    return false;
  }
  return true;
}

std::array<uint8_t, 32> serializeX11KeyEvent(const X11KeyEventData &ev, ByteOrder order) {
  WireWriter w(order);
  w.writeU8(ev.responseType);
  w.writeU8(ev.detail);
  w.writeU16(ev.sequence);
  w.writeU32(ev.time);
  w.writeU32(ev.root);
  w.writeU32(ev.event);
  w.writeU32(ev.child);
  w.writeI16(ev.rootX);
  w.writeI16(ev.rootY);
  w.writeI16(ev.eventX);
  w.writeI16(ev.eventY);
  w.writeU16(ev.state);
  w.writeU8(ev.sameScreen);
  w.writeU8(0u);
  std::array<uint8_t, 32> arr{};
  std::memcpy(arr.data(), w.bytes().data(), 32u);
  return arr;
}

}  // namespace xim

namespace {

struct AttrSpec {
  uint16_t id;
  uint16_t type;
  const char *name;
};

constexpr AttrSpec kImAttrs[] = {
    {xim::kImAttrQueryInputStyle, xim::kTypeXimStyles, "queryInputStyle"},
};

constexpr AttrSpec kIcAttrs[] = {
    {xim::kIcAttrInputStyle, xim::kTypeLong, "inputStyle"},
    {xim::kIcAttrClientWindow, xim::kTypeWindow, "clientWindow"},
    {xim::kIcAttrFocusWindow, xim::kTypeWindow, "focusWindow"},
    {xim::kIcAttrFilterEvents, xim::kTypeLong, "filterEvents"},
    {xim::kIcAttrPreeditAttributes, xim::kTypeNestedList, "preeditAttributes"},
    {xim::kIcAttrStatusAttributes, xim::kTypeNestedList, "statusAttributes"},
    {xim::kIcAttrSpotLocation, xim::kTypeXPoint, "spotLocation"},
    {xim::kIcAttrArea, xim::kTypeXRectangle, "area"},
    {xim::kIcAttrAreaNeeded, xim::kTypeXRectangle, "areaNeeded"},
    {xim::kIcAttrFontSet, xim::kTypeXFontSet, "fontSet"},
    {xim::kIcAttrForeground, xim::kTypeLong, "foreground"},
    {xim::kIcAttrBackground, xim::kTypeLong, "background"},
    {xim::kIcAttrLineSpace, xim::kTypeLong, "lineSpace"},
    {xim::kIcAttrSeparatorOfNestedList, xim::kTypeSeparatorOfNestedList, "separatorofNestedList"},
    {xim::kIcAttrPreeditState, xim::kTypePreeditState, "preeditState"},
    {xim::kIcAttrResetState, xim::kTypeResetState, "resetState"},
    {xim::kIcAttrColorMap, xim::kTypeLong, "colorMap"},
    {xim::kIcAttrStdColorMap, xim::kTypeLong, "stdColorMap"},
    {xim::kIcAttrBackgroundPixmap, xim::kTypeLong, "backgroundPixmap"},
    {xim::kIcAttrCursor, xim::kTypeLong, "cursor"},
    {xim::kIcAttrResourceName, xim::kTypeChar, "resourceName"},
    {xim::kIcAttrResourceClass, xim::kTypeChar, "resourceClass"},
};

void appendAttrSpecList(xim::WireWriter &w, std::span<const AttrSpec> specs) {
  for (const auto &s : specs) {
    const std::string_view name(s.name);
    w.writeU16(s.id);
    w.writeU16(s.type);
    w.writeU16(static_cast<uint16_t>(name.size()));
    w.writeString(name);
    w.padTo4();
  }
}

void writeAttribute(xim::WireWriter &w, uint16_t id, std::span<const uint8_t> value) {
  w.writeU16(id);
  w.writeU16(static_cast<uint16_t>(value.size()));
  w.writeBytes(value);
  w.padTo4();
}

std::string readProcComm(uint32_t pid) {
  if (pid == 0) return {};
  std::ifstream f("/proc/" + std::to_string(pid) + "/comm");
  std::string line;
  if (!std::getline(f, line)) return {};
  while (!line.empty() && (line.back() == '\n' || line.back() == '\r')) line.pop_back();
  return line;
}

constexpr uint64_t kReconnectBackoffUs[] = {
    2000000ULL,   // 2 s
    5000000ULL,   // 5 s
    10000000ULL,  // 10 s
};

}  // namespace

// --- XimProtocol ---

XimProtocol::XimProtocol(SebTypeApp *app, XimTransportSink *sink) : app_(app), sink_(sink) {}

XimProtocol::~XimProtocol() { clearAll(); }

size_t XimProtocol::imCount() const {
  size_t n = 0;
  for (const auto &[_, c] : clients_) n += c.ims.size();
  return n;
}

size_t XimProtocol::icCount() const {
  size_t n = 0;
  for (const auto &[_, c] : clients_) {
    for (const auto &[__, im] : c.ims) n += im.ics.size();
  }
  return n;
}

void XimProtocol::addClient(uint32_t clientId) {
  if (clientId == 0) return;
  if (clients_.contains(clientId)) removeClient(clientId);
  ClientState st;
  st.clientId = clientId;
  clients_.emplace(clientId, std::move(st));
}

void XimProtocol::removeClient(uint32_t clientId) {
  auto it = clients_.find(clientId);
  if (it == clients_.end()) return;

  if (focusedClientId_ == clientId) {
    unfocusCurrent(/*allowCommit=*/false);
  }
  for (auto &[_, im] : it->second.ims) {
    for (auto &[__, ic] : im.ics) {
      if (!ic.namedApp && !ic.program.empty() && app_) {
        app_->forgetApp(ic.program);
      }
    }
  }
  clients_.erase(it);
}

void XimProtocol::clearAll() {
  if (hasFocusedIc()) {
    unfocusCurrent(/*allowCommit=*/false);
  }
  for (auto &[_, c] : clients_) {
    for (auto &[__, im] : c.ims) {
      for (auto &[___, ic] : im.ics) {
        if (!ic.namedApp && !ic.program.empty() && app_) {
          app_->forgetApp(ic.program);
        }
      }
    }
  }
  clients_.clear();
}

void XimProtocol::onSoftRestart() {
  if (hasFocusedIc()) {
    unfocusCurrent(/*allowCommit=*/false);
  }
}

XimProtocol::ClientState *XimProtocol::findClient(uint32_t clientId) {
  auto it = clients_.find(clientId);
  return it != clients_.end() ? &it->second : nullptr;
}

XimProtocol::InputMethod *XimProtocol::findIm(uint32_t clientId, uint16_t imid) {
  ClientState *c = findClient(clientId);
  if (!c) return nullptr;
  auto it = c->ims.find(imid);
  return it != c->ims.end() ? &it->second : nullptr;
}

XimProtocol::InputContext *XimProtocol::findIc(uint32_t clientId, uint16_t imid, uint16_t icid) {
  InputMethod *im = findIm(clientId, imid);
  if (!im) return nullptr;
  auto it = im->ics.find(icid);
  return it != im->ics.end() ? &it->second : nullptr;
}

void XimProtocol::sendSyncReplyIfConnected(uint32_t clientId, uint16_t imid, uint16_t icid) {
  ClientState *client = findClient(clientId);
  if (!client || !sink_) return;
  xim::WireWriter w(client->byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  sink_->sendPacket(clientId, w.finishPacket(xim::kOpSyncReply));
}

void XimProtocol::sendError(ClientState &client, uint16_t imid, uint16_t icid, uint16_t errorCode,
                            std::string_view detail) {
  if (!sink_) return;
  uint16_t flags = 0;
  if (imid != 0) flags |= xim::kErrorFlagImValid;
  if (icid != 0) flags |= xim::kErrorFlagIcValid;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  w.writeU16(flags);
  w.writeU16(errorCode);
  w.writeU16(static_cast<uint16_t>(detail.size()));
  w.writeU16(0u);  // default error detail type
  w.writeString(detail);
  w.padTo4();
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpError));
}

void XimProtocol::sendCommit(ClientState &client, const InputMethod &im, uint16_t icid, std::string_view utf8) {
  if (!sink_ || utf8.empty()) return;
  const std::string encoded = xim::encodeText(utf8, im.encoding);
  if (encoded.empty() || encoded.size() > 0xfff0u) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(im.imid);
  w.writeU16(icid);
  w.writeU16(xim::kCommitFlagLookupChars);
  w.writeU16(static_cast<uint16_t>(encoded.size()));
  w.writeString(encoded);
  w.padTo4();
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpCommit));
}

void XimProtocol::sendForwardEventBack(ClientState &client, uint16_t imid, uint16_t icid, uint16_t serial,
                                       std::span<const uint8_t> wireEvent) {
  if (!sink_ || wireEvent.size() < 32u) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  w.writeU16(0u);  // flag = 0 (asynchronous pass-through; server does not wait for client sync reply)
  w.writeU16(serial);
  w.writeBytes(wireEvent.subspan(0, 32u));
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpForwardEvent));
}

void XimProtocol::sendSetEventMask(ClientState &client, uint16_t imid, uint16_t icid) {
  if (!sink_) return;
  constexpr uint32_t kMask = xim::kX11KeyPressMask | xim::kX11KeyReleaseMask;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  w.writeU32(kMask);  // forward_event_mask
  w.writeU32(kMask);  // synchronous_event_mask (static full-synchronous event flow)
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpSetEventMask));
}

void XimProtocol::handlePacket(uint32_t clientId, std::span<const uint8_t> rawPacket) {
  if (rawPacket.size() < 4u) return;
  ClientState *client = findClient(clientId);
  if (!client) return;

  const uint8_t major = rawPacket[0];

  // XIM_CONNECT carries the connection's byte order in payload byte 0 (packet byte 4),
  // and its own header length (packet bytes 2..3) is already encoded in that byte order.
  if (major == xim::kOpConnect) {
    if (rawPacket.size() < 8u) return;
    const uint8_t orderByte = rawPacket[4];
    if (orderByte == static_cast<uint8_t>(xim::ByteOrder::Big)) {
      client->byteOrder = xim::ByteOrder::Big;
    } else if (orderByte == static_cast<uint8_t>(xim::ByteOrder::Little)) {
      client->byteOrder = xim::ByteOrder::Little;
    } else {
      return;
    }
  }

  const uint16_t b2 = rawPacket[2];
  const uint16_t b3 = rawPacket[3];
  const uint16_t lengthUnits = (client->byteOrder == xim::ByteOrder::Big)
                                   ? static_cast<uint16_t>((b2 << 8) | b3)
                                   : static_cast<uint16_t>(b2 | (b3 << 8));
  const size_t payloadBytes = static_cast<size_t>(lengthUnits) * 4u;
  if (4u + payloadBytes > rawPacket.size()) {
    // If a truncated XIM_FORWARD_EVENT already carries imid/icid/flag with the synchronous bit,
    // arm SyncReplyGuard before returning XIM_ERROR so libX11 never deadlocks waiting for XIM_SYNC_REPLY.
    if (major == xim::kOpForwardEvent && rawPacket.size() >= 10u) {
      xim::WireReader tr(rawPacket.subspan(4u, 6u), client->byteOrder);
      uint16_t imid = 0;
      uint16_t icid = 0;
      uint16_t flag = 0;
      if (tr.readU16(imid) && tr.readU16(icid) && tr.readU16(flag)) {
        SyncReplyGuard syncGuard(this, clientId, imid, icid, (flag & xim::kForwardFlagSynchronous) != 0);
        if (client->connected) {
          sendError(*client, imid, icid, xim::kErrorBadProtocol, "truncated XIM_FORWARD_EVENT");
        }
        return;
      }
    }
    if (client->connected) {
      sendError(*client, 0, 0, xim::kErrorBadProtocol, "truncated packet");
    }
    return;
  }

  xim::WireReader reader(rawPacket.subspan(4u, payloadBytes), client->byteOrder);

  switch (major) {
    case xim::kOpConnect: handleConnect(*client, reader); break;
    case xim::kOpDisconnect: handleDisconnect(*client); break;
    case xim::kOpOpen: handleOpen(*client, reader); break;
    case xim::kOpClose: handleClose(*client, reader); break;
    case xim::kOpTriggerNotify: handleTriggerNotify(*client, reader); break;
    case xim::kOpEncodingNegotiation: handleEncodingNegotiation(*client, reader); break;
    case xim::kOpQueryExtension: handleQueryExtension(*client, reader); break;
    case xim::kOpGetImValues: handleGetImValues(*client, reader); break;
    case xim::kOpCreateIc: handleCreateIc(*client, reader); break;
    case xim::kOpDestroyIc: handleDestroyIc(*client, reader); break;
    case xim::kOpSetIcValues: handleSetIcValues(*client, reader); break;
    case xim::kOpGetIcValues: handleGetIcValues(*client, reader); break;
    case xim::kOpSetIcFocus: handleSetIcFocus(*client, reader); break;
    case xim::kOpUnsetIcFocus: handleUnsetIcFocus(*client, reader); break;
    case xim::kOpForwardEvent: handleForwardEvent(*client, reader); break;
    case xim::kOpSync: handleSync(*client, reader); break;
    case xim::kOpSyncReply: break;  // client sync reply (nothing pending on server)
    case xim::kOpResetIc: handleResetIc(*client, reader); break;
    default:
      if (client->connected) {
        sendError(*client, 0, 0, xim::kErrorBadProtocol, "unsupported opcode");
      }
      break;
  }
}

void XimProtocol::handleConnect(ClientState &client, xim::WireReader &reader) {
  uint8_t byteOrder = 0;
  uint8_t unused = 0;
  uint16_t majorVer = 0;
  uint16_t minorVer = 0;
  uint16_t authCount = 0;
  if (!reader.readU8(byteOrder) || !reader.readU8(unused) || !reader.readU16(majorVer) || !reader.readU16(minorVer) ||
      !reader.readU16(authCount)) {
    return;
  }
  client.connected = true;
  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(1u);  // server major protocol version 1
  w.writeU16(0u);  // server minor protocol version 0
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpConnectReply));
}

void XimProtocol::handleDisconnect(ClientState &client) {
  const uint32_t cid = client.clientId;
  if (sink_) {
    xim::WireWriter w(client.byteOrder);
    sink_->sendPacket(cid, w.finishPacket(xim::kOpDisconnectReply));
  }
  removeClient(cid);
  if (sink_) sink_->closeClient(cid);
}

void XimProtocol::handleOpen(ClientState &client, xim::WireReader &reader) {
  std::string locale;
  if (!reader.readStr8(locale)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_OPEN");
    return;
  }

  if (client.ims.size() >= 65534u) {
    sendError(client, 0, 0, xim::kErrorBadSomething, "too many open IMs");
    return;
  }
  uint16_t imid = client.nextImId++;
  if (imid == 0) imid = client.nextImId++;
  while (client.ims.contains(imid)) {
    imid = client.nextImId++;
    if (imid == 0) imid = client.nextImId++;
  }

  InputMethod im;
  im.imid = imid;
  im.locale = std::move(locale);
  client.ims.emplace(imid, std::move(im));

  if (!sink_) return;
  xim::WireWriter imAttrs(client.byteOrder);
  appendAttrSpecList(imAttrs, kImAttrs);
  xim::WireWriter icAttrs(client.byteOrder);
  appendAttrSpecList(icAttrs, kIcAttrs);

  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(static_cast<uint16_t>(imAttrs.size()));
  w.writeBytes(imAttrs.bytes());
  w.writeU16(static_cast<uint16_t>(icAttrs.size()));
  w.writeU16(0u);  // 2-byte unused alignment before LISTofXICATTR
  w.writeBytes(icAttrs.bytes());
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpOpenReply));
}

void XimProtocol::handleClose(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  if (!reader.readU16(imid)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_CLOSE");
    return;
  }
  auto it = client.ims.find(imid);
  if (it != client.ims.end()) {
    if (focusedClientId_ == client.clientId && focusedImId_ == imid) {
      unfocusCurrent(/*allowCommit=*/false);
    }
    for (auto &[_, ic] : it->second.ics) {
      if (!ic.namedApp && !ic.program.empty() && app_) {
        app_->forgetApp(ic.program);
      }
    }
    client.ims.erase(it);
  }
  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(0u);
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpCloseReply));
}

void XimProtocol::handleTriggerNotify(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid)) return;
  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpTriggerNotifyReply));
}

void XimProtocol::handleEncodingNegotiation(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t namesLen = 0;
  if (!reader.readU16(imid) || !reader.readU16(namesLen)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_ENCODING_NEGOTIATION");
    return;
  }
  std::span<const uint8_t> namesSpan;
  if (!reader.readBytes(namesLen, namesSpan)) {
    sendError(client, imid, 0, xim::kErrorBadProtocol, "truncated encoding list");
    return;
  }

  InputMethod *im = findIm(client.clientId, imid);
  if (!im) {
    sendError(client, imid, 0, xim::kErrorBadSomething, "unknown imid");
    return;
  }

  int16_t utf8Idx = -1;
  int16_t ctIdx = -1;
  xim::WireReader nr(namesSpan, client.byteOrder);
  int16_t idx = 0;
  while (nr.remaining() > 0) {
    std::string enc;
    if (!nr.readStr8(enc)) break;
    if (enc == "UTF8_STRING" && utf8Idx < 0) {
      utf8Idx = idx;
    } else if (enc == "COMPOUND_TEXT" && ctIdx < 0) {
      ctIdx = idx;
    }
    ++idx;
  }

  int16_t chosenIdx = -1;
  if (utf8Idx >= 0) {
    im->encoding = xim::TextEncoding::Utf8String;
    chosenIdx = utf8Idx;
  } else if (ctIdx >= 0) {
    im->encoding = xim::TextEncoding::CompoundText;
    chosenIdx = ctIdx;
  } else {
    im->encoding = xim::TextEncoding::CompoundText;
    chosenIdx = -1;
  }

  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(0u);  // category 0: encoding by name
  w.writeI16(chosenIdx);
  w.writeU16(0u);
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpEncodingNegotiationReply));
}

void XimProtocol::handleQueryExtension(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t extLen = 0;
  if (!reader.readU16(imid) || !reader.readU16(extLen)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_QUERY_EXTENSION");
    return;
  }
  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(0u);  // empty extension list
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpQueryExtensionReply));
}

void XimProtocol::handleGetImValues(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t idsLen = 0;
  if (!reader.readU16(imid) || !reader.readU16(idsLen)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_GET_IM_VALUES");
    return;
  }
  std::span<const uint8_t> idsSpan;
  if (!reader.readBytes(idsLen, idsSpan)) {
    sendError(client, imid, 0, xim::kErrorBadProtocol, "truncated im attribute ids");
    return;
  }
  if (!findIm(client.clientId, imid)) {
    sendError(client, imid, 0, xim::kErrorBadSomething, "unknown imid");
    return;
  }

  xim::WireWriter attrs(client.byteOrder);
  xim::WireReader ir(idsSpan, client.byteOrder);
  while (ir.remaining() >= 2u) {
    uint16_t attrId = 0;
    if (!ir.readU16(attrId)) break;
    if (attrId == xim::kImAttrQueryInputStyle) {
      constexpr uint32_t kStyles[] = {
          xim::kStylePreeditPosition | xim::kStyleStatusNothing,
          xim::kStylePreeditPosition | xim::kStyleStatusNone,
          xim::kStylePreeditNothing | xim::kStyleStatusNothing,
          xim::kStylePreeditNothing | xim::kStyleStatusNone,
          xim::kStylePreeditNone | xim::kStyleStatusNone,
      };
      xim::WireWriter val(client.byteOrder);
      // XIMStyles wire encoding (X11R6 IM Protocol): CARD16 count, CARD16 unused, LISTofCARD32 styles.
      val.writeU16(static_cast<uint16_t>(std::size(kStyles)));
      val.writeU16(0u);
      for (uint32_t st : kStyles) val.writeU32(st);
      writeAttribute(attrs, xim::kImAttrQueryInputStyle, val.bytes());
    }
  }

  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(static_cast<uint16_t>(attrs.size()));
  w.writeBytes(attrs.bytes());
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpGetImValuesReply));
}

void XimProtocol::parseIcAttributes(xim::WireReader &reader, InputContext &ic, bool &spotChanged, bool &windowChanged,
                                    int depth) {
  if (depth > 4) return;
  while (reader.remaining() >= 4u) {
    uint16_t attrId = 0;
    uint16_t valLen = 0;
    if (!reader.readU16(attrId) || !reader.readU16(valLen)) break;
    std::span<const uint8_t> valBytes;
    if (!reader.readBytes(valLen, valBytes)) break;
    (void)reader.skip(xim::pad4(valLen));

    xim::WireReader vr(valBytes, reader.order());
    switch (attrId) {
      case xim::kIcAttrInputStyle: {
        uint32_t v = 0;
        if (vr.readU32(v)) ic.inputStyle = v;
        break;
      }
      case xim::kIcAttrClientWindow: {
        uint32_t v = 0;
        if (vr.readU32(v) && v != ic.clientWindow) {
          ic.clientWindow = v;
          windowChanged = true;
        }
        break;
      }
      case xim::kIcAttrFocusWindow: {
        uint32_t v = 0;
        if (vr.readU32(v) && v != ic.focusWindow) {
          ic.focusWindow = v;
          windowChanged = true;
        }
        break;
      }
      case xim::kIcAttrPreeditAttributes:
      case xim::kIcAttrStatusAttributes: {
        parseIcAttributes(vr, ic, spotChanged, windowChanged, depth + 1);
        break;
      }
      case xim::kIcAttrSpotLocation: {
        int16_t x = 0;
        int16_t y = 0;
        if (vr.readI16(x) && vr.readI16(y)) {
          if (!ic.hasSpot || ic.spotX != x || ic.spotY != y) {
            ic.hasSpot = true;
            ic.spotX = x;
            ic.spotY = y;
            spotChanged = true;
          }
        }
        break;
      }
      case xim::kIcAttrArea: {
        int16_t x = 0, y = 0;
        uint16_t w = 0, h = 0;
        if (vr.readI16(x) && vr.readI16(y) && vr.readU16(w) && vr.readU16(h)) {
          ic.areaX = x;
          ic.areaY = y;
          ic.areaW = w;
          ic.areaH = h;
        }
        break;
      }
      case xim::kIcAttrForeground: {
        uint32_t v = 0;
        if (vr.readU32(v)) ic.foreground = v;
        break;
      }
      case xim::kIcAttrBackground: {
        uint32_t v = 0;
        if (vr.readU32(v)) ic.background = v;
        break;
      }
      case xim::kIcAttrLineSpace: {
        uint32_t v = 0;
        if (vr.readU32(v)) ic.lineSpace = v;
        break;
      }
      default: break;
    }
  }
}

void XimProtocol::resolveIcApp(uint32_t clientId, InputContext &ic) {
  std::string resolved;
  if (sink_ && (ic.clientWindow != 0 || ic.focusWindow != 0)) {
    resolved = sink_->resolveClientApp(ic.clientWindow, ic.focusWindow);
  }
  if (!resolved.empty()) {
    if (!ic.namedApp && !ic.program.empty() && app_) {
      app_->forgetApp(ic.program);
    }
    ic.program = std::move(resolved);
    ic.namedApp = true;
  } else if (ic.program.empty()) {
    ic.program = "xim-ic-" + std::to_string(clientId) + "-" + std::to_string(ic.imid) + "-" + std::to_string(ic.icid);
    ic.namedApp = false;
  }
}

void XimProtocol::handleCreateIc(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t attrsLen = 0;
  if (!reader.readU16(imid) || !reader.readU16(attrsLen)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_CREATE_IC");
    return;
  }
  std::span<const uint8_t> attrsSpan;
  if (!reader.readBytes(attrsLen, attrsSpan)) {
    sendError(client, imid, 0, xim::kErrorBadProtocol, "truncated ic attributes");
    return;
  }
  InputMethod *im = findIm(client.clientId, imid);
  if (!im) {
    sendError(client, imid, 0, xim::kErrorBadSomething, "unknown imid");
    return;
  }

  if (im->ics.size() >= 65534u) {
    sendError(client, imid, 0, xim::kErrorBadSomething, "too many open ICs");
    return;
  }
  uint16_t icid = im->nextIcId++;
  if (icid == 0) icid = im->nextIcId++;
  while (im->ics.contains(icid)) {
    icid = im->nextIcId++;
    if (icid == 0) icid = im->nextIcId++;
  }

  InputContext ic;
  ic.imid = imid;
  ic.icid = icid;

  bool spotChanged = false;
  bool windowChanged = false;
  xim::WireReader ar(attrsSpan, client.byteOrder);
  parseIcAttributes(ar, ic, spotChanged, windowChanged, /*depth=*/0);
  resolveIcApp(client.clientId, ic);

  im->ics.emplace(icid, std::move(ic));

  if (sink_) {
    xim::WireWriter w(client.byteOrder);
    w.writeU16(imid);
    w.writeU16(icid);
    sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpCreateIcReply));
    sendSetEventMask(client, imid, icid);
  }
}

void XimProtocol::destroyIcState(uint32_t clientId, InputMethod &im, uint16_t icid) {
  auto it = im.ics.find(icid);
  if (it == im.ics.end()) return;
  if (focusedClientId_ == clientId && focusedImId_ == im.imid && focusedIcId_ == icid) {
    unfocusCurrent(/*allowCommit=*/false);
  }
  if (!it->second.namedApp && !it->second.program.empty() && app_) {
    app_->forgetApp(it->second.program);
  }
  im.ics.erase(it);
}

void XimProtocol::handleDestroyIc(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_DESTROY_IC");
    return;
  }
  if (InputMethod *im = findIm(client.clientId, imid)) {
    destroyIcState(client.clientId, *im, icid);
  }
  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpDestroyIcReply));
}

void XimProtocol::handleSetIcValues(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  uint16_t attrsLen = 0;
  uint16_t unused = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid) || !reader.readU16(attrsLen) || !reader.readU16(unused)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_SET_IC_VALUES");
    return;
  }
  std::span<const uint8_t> attrsSpan;
  if (!reader.readBytes(attrsLen, attrsSpan)) {
    sendError(client, imid, icid, xim::kErrorBadProtocol, "truncated ic attributes");
    return;
  }
  InputContext *ic = findIc(client.clientId, imid, icid);
  if (!ic) {
    sendError(client, imid, icid, xim::kErrorBadSomething, "unknown icid");
    return;
  }

  bool spotChanged = false;
  bool windowChanged = false;
  xim::WireReader ar(attrsSpan, client.byteOrder);
  parseIcAttributes(ar, *ic, spotChanged, windowChanged, /*depth=*/0);
  if (windowChanged) {
    ic->focusResolveTried = false;
    resolveIcApp(client.clientId, *ic);
  }

  const bool isFocused = (focusedClientId_ == client.clientId && focusedImId_ == imid && focusedIcId_ == icid);
  if (isFocused && windowChanged && app_) {
    app_->focusApp(ic->program);
    app_->core().setScope(ic->program, ic->namedApp && !ic->program.empty());
  }

  if (sink_) {
    xim::WireWriter w(client.byteOrder);
    w.writeU16(imid);
    w.writeU16(icid);
    sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpSetIcValuesReply));

    if (isFocused && spotChanged && ic->hasSpot) {
      const uint32_t targetWin = ic->focusWindow ? ic->focusWindow : ic->clientWindow;
      const ui::CaretRect caret = sink_->resolveCaretRect(targetWin, true, ic->spotX, ic->spotY, /*forNotice=*/false);
      sink_->onPopupReposition(caret);
    }
  }
}

void XimProtocol::handleGetIcValues(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  uint16_t idsLen = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid) || !reader.readU16(idsLen)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_GET_IC_VALUES");
    return;
  }
  std::span<const uint8_t> idsSpan;
  if (!reader.readBytes(idsLen, idsSpan)) {
    sendError(client, imid, icid, xim::kErrorBadProtocol, "truncated ic attribute ids");
    return;
  }
  InputContext *ic = findIc(client.clientId, imid, icid);
  if (!ic) {
    sendError(client, imid, icid, xim::kErrorBadSomething, "unknown icid");
    return;
  }

  auto appendOneAttr = [&](xim::WireWriter &dst, uint16_t attrId) {
    xim::WireWriter val(client.byteOrder);
    switch (attrId) {
      case xim::kIcAttrFilterEvents:
        val.writeU32(xim::kX11KeyPressMask | xim::kX11KeyReleaseMask);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrInputStyle:
        val.writeU32(ic->inputStyle);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrClientWindow:
        val.writeU32(ic->clientWindow);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrFocusWindow:
        val.writeU32(ic->focusWindow);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrSpotLocation:
        val.writeI16(ic->spotX);
        val.writeI16(ic->spotY);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrArea:
      case xim::kIcAttrAreaNeeded:
        val.writeI16(ic->areaX);
        val.writeI16(ic->areaY);
        val.writeU16(ic->areaW);
        val.writeU16(ic->areaH);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrForeground:
        val.writeU32(ic->foreground);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrBackground:
        val.writeU32(ic->background);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrLineSpace:
        val.writeU32(ic->lineSpace);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrPreeditState:
        val.writeU32(xim::kPreeditEnable);
        writeAttribute(dst, attrId, val.bytes());
        break;
      case xim::kIcAttrResetState:
        val.writeU32(xim::kResetInitialState);
        writeAttribute(dst, attrId, val.bytes());
        break;
      default: break;
    }
  };

  std::vector<uint16_t> ids;
  xim::WireReader ir(idsSpan, client.byteOrder);
  while (ir.remaining() >= 2u) {
    uint16_t id = 0;
    if (!ir.readU16(id)) break;
    ids.push_back(id);
  }

  xim::WireWriter attrs(client.byteOrder);
  for (size_t i = 0; i < ids.size() && attrs.size() < 0xf000u; ++i) {
    const uint16_t id = ids[i];
    if (id == xim::kIcAttrPreeditAttributes || id == xim::kIcAttrStatusAttributes) {
      xim::WireWriter nested(client.byteOrder);
      ++i;
      while (i < ids.size() && ids[i] != xim::kIcAttrSeparatorOfNestedList) {
        appendOneAttr(nested, ids[i]);
        ++i;
      }
      writeAttribute(attrs, id, nested.bytes());
    } else if (id != xim::kIcAttrSeparatorOfNestedList) {
      appendOneAttr(attrs, id);
    }
  }

  if (!sink_) return;
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  w.writeU16(static_cast<uint16_t>(attrs.size()));
  w.writeU16(0u);  // 2-byte unused alignment before LISTofXICATTRIBUTE
  w.writeBytes(attrs.bytes());
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpGetIcValuesReply));
}

void XimProtocol::focusIc(uint32_t clientId, uint16_t imid, uint16_t icid) {
  if (focusedClientId_ == clientId && focusedImId_ == imid && focusedIcId_ == icid) return;
  if (hasFocusedIc()) {
    unfocusCurrent(/*allowCommit=*/true);
  }
  InputContext *ic = findIc(clientId, imid, icid);
  if (!ic) return;
  if (!ic->namedApp && !ic->focusResolveTried) {
    ic->focusResolveTried = true;
    resolveIcApp(clientId, *ic);
  }
  focusedClientId_ = clientId;
  focusedImId_ = imid;
  focusedIcId_ = icid;
  if (app_) {
    app_->setActiveFrontend(this);
    app_->focusApp(ic->program);
    app_->core().setScope(ic->program, ic->namedApp && !ic->program.empty());
    app_->core().setField(Field::Text, /*learning=*/true);
    app_->updateStatus();
  }
}

void XimProtocol::unfocusCurrent(bool allowCommit) {
  if (!hasFocusedIc()) return;
  if (app_) {
    if (allowCommit) {
      app_->core().focusOut();
      app_->update(this);
    } else {
      app_->core().clear();
    }
    app_->core().setScope("", false);
    app_->clearActiveFrontend(this);
  }
  if (sink_) sink_->onPopupHide();
  focusedClientId_ = 0;
  focusedImId_ = 0;
  focusedIcId_ = 0;
}

void XimProtocol::handleSetIcFocus(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid)) return;
  if (!findIc(client.clientId, imid, icid)) return;
  focusIc(client.clientId, imid, icid);
}

void XimProtocol::handleUnsetIcFocus(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid)) return;
  if (focusedClientId_ == client.clientId && focusedImId_ == imid && focusedIcId_ == icid) {
    unfocusCurrent(/*allowCommit=*/true);
  }
}

void XimProtocol::handleForwardEvent(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  uint16_t flag = 0;
  uint16_t serial = 0;
  std::span<const uint8_t> wireEvent;
  if (!reader.readU16(imid) || !reader.readU16(icid) || !reader.readU16(flag) || !reader.readU16(serial)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_FORWARD_EVENT");
    return;
  }

  // CRITICAL deadlock guard: once we know imid/icid/flag, EVERY exit path from this function
  // guarantees XIM_SYNC_REPLY when kForwardFlagSynchronous is set (even if the IC is unknown,
  // destroyed mid-event, or the packet is malformed).
  const uint32_t clientId = client.clientId;
  const xim::ByteOrder order = client.byteOrder;
  SyncReplyGuard syncGuard(this, clientId, imid, icid, (flag & xim::kForwardFlagSynchronous) != 0);

  if (!reader.readBytes(32u, wireEvent)) {
    if (ClientState *c = findClient(clientId)) {
      sendError(*c, imid, icid, xim::kErrorBadProtocol, "truncated XIM_FORWARD_EVENT");
    }
    return;
  }

  // Copy wireEvent before calling out to app_/sink_ in case callbacks mutate state.
  std::array<uint8_t, 32> rawEvCopy{};
  std::memcpy(rawEvCopy.data(), wireEvent.data(), 32u);

  InputContext *ic = findIc(clientId, imid, icid);
  if (!ic) {
    if (ClientState *c = findClient(clientId)) {
      sendError(*c, imid, icid, xim::kErrorBadSomething, "unknown icid");
    }
    return;
  }

  xim::X11KeyEventData ev;
  if (!xim::parseX11KeyEvent(rawEvCopy, order, ev)) {
    if (ClientState *c = findClient(clientId)) {
      sendForwardEventBack(*c, imid, icid, serial, rawEvCopy);
    }
    return;
  }

  const uint8_t evType = ev.responseType & 0x7fu;
  if (evType != xim::kX11KeyPress && evType != xim::kX11KeyRelease) {
    if (ClientState *c = findClient(clientId)) {
      sendForwardEventBack(*c, imid, icid, serial, rawEvCopy);
    }
    return;
  }

  const bool isRelease = (evType == xim::kX11KeyRelease);
  focusIc(clientId, imid, icid);

  const uint32_t sym = sink_ ? sink_->translateKeycode(ev.detail, ev.state) : 0u;
  const uint32_t mods = xim::keyModsFromX11State(ev.state);
  const Key key{sym, mods, isRelease};

  const bool taken = app_ ? app_->processKey(key, this) : false;

  // Re-lookup client and IC because processKey -> applyUpdate -> sink callbacks could
  // theoretically destroy an IC or disconnect a client.
  ClientState *liveClient = findClient(clientId);
  if (!liveClient) return;
  InputContext *liveIc = findIc(clientId, imid, icid);

  bool forwardBack = false;
  if (!isRelease) {
    if (taken) {
      if (liveIc) liveIc->swallowedKeys.insert(ev.detail);
      forwardBack = false;
    } else {
      if (liveIc) liveIc->forwardedKeys.insert(ev.detail);
      forwardBack = true;
    }
  } else {
    // Balanced press/release invariant: always forward KeyRelease if the matching KeyPress
    // was forwarded (even when Core::key(release) returned true on a bare Shift tap!).
    if (liveIc && liveIc->forwardedKeys.erase(ev.detail) > 0) {
      forwardBack = true;
    } else if (liveIc && liveIc->swallowedKeys.erase(ev.detail) > 0) {
      forwardBack = false;
    } else {
      forwardBack = !taken;
    }
  }

  if (forwardBack) {
    sendForwardEventBack(*liveClient, imid, icid, serial, rawEvCopy);
  }
  // syncGuard destructor sends XIM_SYNC_REPLY here (after any XIM_COMMIT / XIM_FORWARD_EVENT).
}

void XimProtocol::handleSync(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid)) return;
  sendSyncReplyIfConnected(client.clientId, imid, icid);
}

void XimProtocol::handleResetIc(ClientState &client, xim::WireReader &reader) {
  uint16_t imid = 0;
  uint16_t icid = 0;
  if (!reader.readU16(imid) || !reader.readU16(icid)) {
    sendError(client, 0, 0, xim::kErrorBadProtocol, "malformed XIM_RESET_IC");
    return;
  }
  InputMethod *im = findIm(client.clientId, imid);
  InputContext *ic = im ? findIc(client.clientId, imid, icid) : nullptr;
  if (!im || !ic) {
    sendError(client, imid, icid, xim::kErrorBadSomething, "unknown icid");
    return;
  }

  std::string committed;
  if (focusedClientId_ == client.clientId && focusedImId_ == imid && focusedIcId_ == icid && app_) {
    app_->core().focusOut();
    committed = app_->core().takeCommit();
    if (sink_) sink_->onPopupHide();
    app_->updateStatus();
  }

  if (!sink_) return;
  const std::string encoded = xim::encodeText(committed, im->encoding);
  xim::WireWriter w(client.byteOrder);
  w.writeU16(imid);
  w.writeU16(icid);
  w.writeU16(static_cast<uint16_t>(std::min<size_t>(encoded.size(), 0xfff0u)));
  if (!encoded.empty()) {
    w.writeString(std::string_view(encoded).substr(0, std::min<size_t>(encoded.size(), 0xfff0u)));
  }
  w.padTo4();
  sink_->sendPacket(client.clientId, w.finishPacket(xim::kOpResetIcReply));
}

void XimProtocol::applyUpdate(const PanelUpdate &update) {
  if (!hasFocusedIc()) return;
  ClientState *client = findClient(focusedClientId_);
  InputMethod *im = client ? findIm(focusedClientId_, focusedImId_) : nullptr;
  InputContext *ic = im ? findIc(focusedClientId_, focusedImId_, focusedIcId_) : nullptr;
  if (!client || !im || !ic) return;

  if (!update.commit.empty()) {
    sendCommit(*client, *im, focusedIcId_, update.commit);
  }
  if (update.holdPanel || !sink_) return;

  const bool hasCandidates =
      !update.page.empty() || (update.preeditInPanel && !update.preedit.empty()) || !update.aux.empty();
  const bool forNotice = !hasCandidates && !update.notice.empty();
  const uint32_t targetWin = ic->focusWindow ? ic->focusWindow : ic->clientWindow;
  const ui::CaretRect caret = sink_->resolveCaretRect(targetWin, ic->hasSpot, ic->spotX, ic->spotY, forNotice);
  sink_->onPopupUpdate(update, caret);
}

void XimProtocol::hideNotice() {
  if (sink_) sink_->onPopupHideNotice();
}

// --- XimServer ---

XimServer::XimServer(SebTypeApp *app, sd_event *event, ui::PopupController *popupController)
    : app_(app), event_(event), popupController_(popupController), protocol_(app, this) {}

XimServer::~XimServer() { stop(); }

bool XimServer::start() {
  if (started_) return connected();
  started_ = true;

  if (app_ && !debugRegistered_) {
    debugRegistered_ = true;
    app_->addRestartListener([this] { protocol_.onSoftRestart(); });
    app_->addDebugInfoContributor([this](std::ostringstream &out) {
      const char *state = "inactive";
      if (app_->options().headless) {
        state = "headless";
      } else if (connected()) {
        state = "active";
      } else if (reconnecting()) {
        state = "reconnecting";
      }
      out << "xim_server=" << state << "\n"
          << "xim_clients=" << protocol_.clientCount() << "\n"
          << "xim_ims=" << protocol_.imCount() << "\n"
          << "xim_ics=" << protocol_.icCount() << "\n";
    });
  }

  if (!app_ || !event_ || app_->options().headless) return false;
  const char *disp = std::getenv("DISPLAY");
  if (!disp || !*disp) return false;

  if (connectX11()) return true;
  scheduleReconnect();
  return false;
}

void XimServer::stop() {
  cancelReconnect();
  protocol_.clearAll();
  disconnectX11(/*unregisterServers=*/true);
  started_ = false;
}

bool XimServer::connectX11() {
  if (conn_) return true;

  int screenNum = 0;
  conn_ = xcb_connect(nullptr, &screenNum);
  if (!conn_ || xcb_connection_has_error(conn_)) {
    disconnectX11(/*unregisterServers=*/false);
    return false;
  }

  const xcb_setup_t *setup = xcb_get_setup(conn_);
  xcb_screen_iterator_t iter = xcb_setup_roots_iterator(setup);
  for (int i = 0; i < screenNum && iter.rem > 0; ++i) {
    xcb_screen_next(&iter);
  }
  screen_ = iter.data;
  if (!screen_) {
    disconnectX11(/*unregisterServers=*/false);
    return false;
  }

  atomXimServers_ = internAtom("XIM_SERVERS");
  atomServer_ = internAtom(kServerAtomName);
  atomLocales_ = internAtom("LOCALES");
  atomTransport_ = internAtom("TRANSPORT");
  atomTargets_ = internAtom("TARGETS");
  atomXConnect_ = internAtom("_XIM_XCONNECT");
  atomProtocol_ = internAtom("_XIM_PROTOCOL");
  atomMoreData_ = internAtom("_XIM_MOREDATA");
  atomNetWmPid_ = internAtom("_NET_WM_PID");
  atomXkbRulesNames_ = internAtom("_XKB_RULES_NAMES");
  outgoingPropAtoms_.fill(XCB_ATOM_NONE);
  outgoingPropSeq_ = 0;

  serverWin_ = xcb_generate_id(conn_);
  const uint32_t mask = XCB_CW_OVERRIDE_REDIRECT;
  const uint32_t values[] = {1u};
  xcb_create_window(conn_, XCB_COPY_FROM_PARENT, serverWin_, screen_->root, 0, 0, 1, 1, 0,
                    XCB_WINDOW_CLASS_INPUT_OUTPUT, XCB_COPY_FROM_PARENT, mask, values);

  // Watch root window PropertyNotify so _XKB_RULES_NAMES layout changes trigger keymap reload.
  const uint32_t rootMask = XCB_EVENT_MASK_PROPERTY_CHANGE;
  xcb_change_window_attributes(conn_, screen_->root, XCB_CW_EVENT_MASK, &rootMask);

  registerXimServers();
  reloadKeymap();
  xcb_flush(conn_);

  const int fd = xcb_get_file_descriptor(conn_);
  if (fd < 0 ||
      sd_event_add_io(event_, &ioSource_, fd, EPOLLIN | EPOLLHUP | EPOLLERR, &XimServer::onXcbIo, this) < 0) {
    disconnectX11(/*unregisterServers=*/true);
    return false;
  }

  reconnectAttempt_ = 0;
  cancelReconnect();
  if (popupController_) {
    popupController_->reconnectX11();
  }
  return true;
}

void XimServer::disconnectX11(bool unregisterServers) {
  if (drainDefer_) {
    sd_event_source_unref(drainDefer_);
    drainDefer_ = nullptr;
  }
  if (ioSource_) {
    sd_event_source_unref(ioSource_);
    ioSource_ = nullptr;
  }

  if (conn_) {
    const bool connAlive = (xcb_connection_has_error(conn_) == 0);
    if (connAlive) {
      if (unregisterServers) {
        unregisterXimServers();
      }
      for (const auto &[_, c] : clientsById_) {
        if (c.serverCommWin != XCB_NONE) {
          xcb_destroy_window(conn_, c.serverCommWin);
        }
      }
      if (serverWin_ != XCB_NONE) {
        if (atomServer_ != XCB_ATOM_NONE) {
          auto ownerCookie = xcb_get_selection_owner(conn_, atomServer_);
          if (auto *ownerReply = xcb_get_selection_owner_reply(conn_, ownerCookie, nullptr)) {
            if (ownerReply->owner == serverWin_) {
              xcb_set_selection_owner(conn_, XCB_NONE, atomServer_, XCB_CURRENT_TIME);
            }
            std::free(ownerReply);
          }
        }
        xcb_destroy_window(conn_, serverWin_);
      }
      xcb_flush(conn_);
    }
    xcb_disconnect(conn_);
    conn_ = nullptr;
  }

  screen_ = nullptr;
  serverWin_ = XCB_NONE;
  clientsById_.clear();
  clientByServerWin_.clear();
  clientByClientWin_.clear();
  outgoingPropAtoms_.fill(XCB_ATOM_NONE);
  outgoingPropSeq_ = 0;
  cleanupXkb();
  coreKeysyms_.clear();
  coreSymsPerKeycode_ = 0;
}

void XimServer::handleDisconnect() {
  protocol_.clearAll();
  disconnectX11(/*unregisterServers=*/false);
  if (started_ && app_ && !app_->options().headless) {
    scheduleReconnect();
  }
}

void XimServer::scheduleReconnect() {
  if (!event_ || !app_ || app_->options().headless) return;
  const char *disp = std::getenv("DISPLAY");
  if (!disp || !*disp) return;

  const size_t idx = std::min(reconnectAttempt_, std::size(kReconnectBackoffUs) - 1u);
  const uint64_t delayUs = kReconnectBackoffUs[idx];
  if (reconnectAttempt_ + 1u < std::size(kReconnectBackoffUs)) {
    ++reconnectAttempt_;
  }

  uint64_t nowUs = 0;
  sd_event_now(event_, CLOCK_MONOTONIC, &nowUs);
  if (!reconnectTimer_) {
    sd_event_add_time(event_, &reconnectTimer_, CLOCK_MONOTONIC, nowUs + delayUs, 100000,
                      &XimServer::onReconnectTimeout, this);
  } else {
    sd_event_source_set_time(reconnectTimer_, nowUs + delayUs);
    sd_event_source_set_enabled(reconnectTimer_, SD_EVENT_ONESHOT);
  }
}

void XimServer::cancelReconnect() {
  if (reconnectTimer_) {
    sd_event_source_unref(reconnectTimer_);
    reconnectTimer_ = nullptr;
  }
}

int XimServer::onReconnectTimeout(sd_event_source *, uint64_t, void *userdata) {
  auto *self = static_cast<XimServer *>(userdata);
  if (!self->started_ || self->connected()) return 0;
  if (!self->connectX11()) {
    self->scheduleReconnect();
  }
  return 0;
}

xcb_atom_t XimServer::internAtom(const char *name) {
  if (!conn_ || !name) return XCB_ATOM_NONE;
  auto cookie = xcb_intern_atom(conn_, 0, static_cast<uint16_t>(std::strlen(name)), name);
  auto *reply = xcb_intern_atom_reply(conn_, cookie, nullptr);
  if (!reply) return XCB_ATOM_NONE;
  const xcb_atom_t atom = reply->atom;
  std::free(reply);
  scheduleDrainQueuedEvents();
  return atom;
}

void XimServer::registerXimServers() {
  if (!conn_ || !screen_ || serverWin_ == XCB_NONE || atomServer_ == XCB_ATOM_NONE || atomXimServers_ == XCB_ATOM_NONE) {
    return;
  }
  xcb_set_selection_owner(conn_, serverWin_, atomServer_, XCB_CURRENT_TIME);

  std::vector<xcb_atom_t> servers;
  auto cookie = xcb_get_property(conn_, 0, screen_->root, atomXimServers_, XCB_ATOM_ATOM, 0, 1024);
  if (auto *reply = xcb_get_property_reply(conn_, cookie, nullptr)) {
    if (reply->type == XCB_ATOM_ATOM && reply->format == 32) {
      const int count = xcb_get_property_value_length(reply) / 4;
      const auto *atoms = static_cast<const xcb_atom_t *>(xcb_get_property_value(reply));
      for (int i = 0; i < count; ++i) {
        if (atoms[i] != XCB_ATOM_NONE && atoms[i] != atomServer_) {
          servers.push_back(atoms[i]);
        }
      }
    }
    std::free(reply);
    scheduleDrainQueuedEvents();
  }
  servers.push_back(atomServer_);
  xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, screen_->root, atomXimServers_, XCB_ATOM_ATOM, 32,
                      static_cast<uint32_t>(servers.size()), servers.data());
}

void XimServer::unregisterXimServers() {
  if (!conn_ || !screen_ || atomServer_ == XCB_ATOM_NONE || atomXimServers_ == XCB_ATOM_NONE) return;

  std::vector<xcb_atom_t> remaining;
  bool found = false;
  auto cookie = xcb_get_property(conn_, 0, screen_->root, atomXimServers_, XCB_ATOM_ATOM, 0, 1024);
  if (auto *reply = xcb_get_property_reply(conn_, cookie, nullptr)) {
    if (reply->type == XCB_ATOM_ATOM && reply->format == 32) {
      const int count = xcb_get_property_value_length(reply) / 4;
      const auto *atoms = static_cast<const xcb_atom_t *>(xcb_get_property_value(reply));
      for (int i = 0; i < count; ++i) {
        if (atoms[i] == atomServer_) {
          found = true;
        } else if (atoms[i] != XCB_ATOM_NONE) {
          remaining.push_back(atoms[i]);
        }
      }
    }
    std::free(reply);
  }
  if (!found) return;
  if (remaining.empty()) {
    xcb_delete_property(conn_, screen_->root, atomXimServers_);
  } else {
    xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, screen_->root, atomXimServers_, XCB_ATOM_ATOM, 32,
                        static_cast<uint32_t>(remaining.size()), remaining.data());
  }
}

void XimServer::cleanupXkb() {
  if (xkbState_) {
    xkb_state_unref(xkbState_);
    xkbState_ = nullptr;
  }
  if (xkbKeymap_) {
    xkb_keymap_unref(xkbKeymap_);
    xkbKeymap_ = nullptr;
  }
  if (xkbCtx_) {
    xkb_context_unref(xkbCtx_);
    xkbCtx_ = nullptr;
  }
  shiftIdx_ = lockIdx_ = ctrlIdx_ = mod1Idx_ = mod2Idx_ = mod3Idx_ = mod4Idx_ = mod5Idx_ = XKB_MOD_INVALID;
}

void XimServer::reloadKeymap() {
  if (!conn_ || !screen_) return;

  // 1. Refresh core X11 keyboard mapping as fallback.
  const xcb_setup_t *setup = xcb_get_setup(conn_);
  coreMinKeycode_ = setup->min_keycode;
  coreMaxKeycode_ = setup->max_keycode;
  const uint8_t count = static_cast<uint8_t>(coreMaxKeycode_ - coreMinKeycode_ + 1u);
  auto kmCookie = xcb_get_keyboard_mapping(conn_, coreMinKeycode_, count);
  if (auto *reply = xcb_get_keyboard_mapping_reply(conn_, kmCookie, nullptr)) {
    coreSymsPerKeycode_ = reply->keysyms_per_keycode;
    const int nSyms = xcb_get_keyboard_mapping_keysyms_length(reply);
    const xcb_keysym_t *syms = xcb_get_keyboard_mapping_keysyms(reply);
    coreKeysyms_.assign(syms, syms + nSyms);
    std::free(reply);
    scheduleDrainQueuedEvents();
  }

  // 2. Compile xkbcommon keymap from root window's _XKB_RULES_NAMES (defaulting to evdev/pc105/us).
  if (!xkbCtx_) {
    xkbCtx_ = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
  }
  if (!xkbCtx_) return;

  xim::XkbRuleNamesData parsed;
  if (atomXkbRulesNames_ != XCB_ATOM_NONE) {
    const std::string raw = readWindowStringProperty(screen_->root, atomXkbRulesNames_, XCB_ATOM_STRING);
    if (!raw.empty()) {
      parsed = xim::parseXkbRulesNames(raw);
    }
  }
  xkb_rule_names names{};
  names.rules = parsed.rules.empty() ? nullptr : parsed.rules.c_str();
  names.model = parsed.model.empty() ? nullptr : parsed.model.c_str();
  names.layout = parsed.layout.empty() ? nullptr : parsed.layout.c_str();
  names.variant = parsed.variant.empty() ? nullptr : parsed.variant.c_str();
  names.options = parsed.options.empty() ? nullptr : parsed.options.c_str();

  xkb_keymap *km = xkb_keymap_new_from_names(xkbCtx_, &names, XKB_KEYMAP_COMPILE_NO_FLAGS);
  if (!km) {
    xkb_rule_names defaults{};
    km = xkb_keymap_new_from_names(xkbCtx_, &defaults, XKB_KEYMAP_COMPILE_NO_FLAGS);
  }
  if (!km) return;

  xkb_state *st = xkb_state_new(km);
  if (!st) {
    xkb_keymap_unref(km);
    return;
  }

  if (xkbState_) xkb_state_unref(xkbState_);
  if (xkbKeymap_) xkb_keymap_unref(xkbKeymap_);
  xkbKeymap_ = km;
  xkbState_ = st;

  shiftIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_SHIFT);
  lockIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_CAPS);
  ctrlIdx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_CTRL);
  mod1Idx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_ALT);
  mod2Idx_ = xkb_keymap_mod_get_index(km, "Mod2");
  mod3Idx_ = xkb_keymap_mod_get_index(km, "Mod3");
  mod4Idx_ = xkb_keymap_mod_get_index(km, XKB_MOD_NAME_LOGO);
  mod5Idx_ = xkb_keymap_mod_get_index(km, "Mod5");
}

uint32_t XimServer::translateKeycode(uint8_t keycode, uint16_t state) {
  // Prefer the X11 core keyboard mapping (refreshed on MappingNotify): on XWayland, _XKB_RULES_NAMES
  // can remain at "us" even when KWin switches to another layout, whereas the core mapping reflects
  // the real active layout.
  const uint32_t coreSym =
      xim::lookupCoreKeysym(coreKeysyms_, coreMinKeycode_, coreMaxKeycode_, coreSymsPerKeycode_, keycode, state);
  if (coreSym != XKB_KEY_NoSymbol) return coreSym;

  // Fallback to xkbcommon when core mapping is unavailable or empty for this keycode.
  if (xkbState_ && xkbKeymap_) {
    auto modBit = [](xkb_mod_index_t idx) -> xkb_mod_mask_t {
      return (idx != XKB_MOD_INVALID && idx < 32) ? (1u << idx) : 0u;
    };
    xkb_mod_mask_t depressed = 0;
    xkb_mod_mask_t locked = 0;
    if (state & 0x0001u) depressed |= modBit(shiftIdx_);
    if (state & 0x0002u) locked |= modBit(lockIdx_);
    if (state & 0x0004u) depressed |= modBit(ctrlIdx_);
    if (state & 0x0008u) depressed |= modBit(mod1Idx_);
    if (state & 0x0010u) locked |= modBit(mod2Idx_);
    if (state & 0x0020u) depressed |= modBit(mod3Idx_);
    if (state & 0x0040u) depressed |= modBit(mod4Idx_);
    if (state & 0x0080u) depressed |= modBit(mod5Idx_);
    const xkb_layout_index_t group = static_cast<xkb_layout_index_t>((state >> 13) & 0x03u);

    xkb_state_update_mask(xkbState_, depressed, 0, locked, 0, 0, group);
    const xkb_keysym_t sym = xkb_state_key_get_one_sym(xkbState_, static_cast<xkb_keycode_t>(keycode));
    if (sym != XKB_KEY_NoSymbol) return static_cast<uint32_t>(sym);
  }

  return 0u;
}

xcb_atom_t XimServer::nextOutgoingPropAtom() {
  const size_t slot = outgoingPropSeq_++ % kRotatingPropAtoms;
  if (outgoingPropAtoms_[slot] == XCB_ATOM_NONE) {
    char name[32];
    std::snprintf(name, sizeof(name), "_SEBTYPE_XIM_%zu", slot);
    outgoingPropAtoms_[slot] = internAtom(name);
  }
  return outgoingPropAtoms_[slot];
}

void XimServer::sendPacket(uint32_t clientId, const std::vector<uint8_t> &packet) {
  if (!conn_ || packet.empty()) return;
  auto it = clientsById_.find(clientId);
  if (it == clientsById_.end()) return;
  const xcb_window_t dstWin = it->second.clientCommWin;
  if (dstWin == XCB_NONE) return;

  xcb_client_message_event_t cm{};
  cm.response_type = XCB_CLIENT_MESSAGE;
  cm.window = dstWin;
  cm.type = atomProtocol_;

  if (packet.size() <= 20u) {
    cm.format = 8;
    std::memcpy(cm.data.data8, packet.data(), packet.size());
    xcb_send_event(conn_, 0, dstWin, XCB_EVENT_MASK_NO_EVENT, reinterpret_cast<const char *>(&cm));
  } else {
    const xcb_atom_t propAtom = nextOutgoingPropAtom();
    if (propAtom == XCB_ATOM_NONE) return;
    xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, dstWin, propAtom, XCB_ATOM_STRING, 8,
                        static_cast<uint32_t>(packet.size()), packet.data());
    cm.format = 32;
    cm.data.data32[0] = static_cast<uint32_t>(packet.size());
    cm.data.data32[1] = propAtom;
    xcb_send_event(conn_, 0, dstWin, XCB_EVENT_MASK_NO_EVENT, reinterpret_cast<const char *>(&cm));
  }
  xcb_flush(conn_);
}

void XimServer::closeClient(uint32_t clientId) { destroyClientConn(clientId); }

void XimServer::destroyClientConn(uint32_t clientId) {
  auto it = clientsById_.find(clientId);
  if (it == clientsById_.end()) return;
  const xcb_window_t serverComm = it->second.serverCommWin;
  const xcb_window_t clientComm = it->second.clientCommWin;
  clientByServerWin_.erase(serverComm);
  clientByClientWin_.erase(clientComm);
  clientsById_.erase(it);

  if (conn_ && serverComm != XCB_NONE && xcb_connection_has_error(conn_) == 0) {
    xcb_destroy_window(conn_, serverComm);
    xcb_flush(conn_);
  }
}

std::string XimServer::readWindowStringProperty(xcb_window_t win, xcb_atom_t prop, xcb_atom_t type) {
  if (!conn_ || win == XCB_NONE || prop == XCB_ATOM_NONE) return {};
  auto cookie = xcb_get_property(conn_, 0, win, prop, type, 0, 1024);
  auto *reply = xcb_get_property_reply(conn_, cookie, nullptr);
  if (!reply) return {};
  std::string out;
  if (reply->format == 8) {
    const int len = xcb_get_property_value_length(reply);
    if (len > 0) {
      out.assign(static_cast<const char *>(xcb_get_property_value(reply)), static_cast<size_t>(len));
    }
  }
  std::free(reply);
  scheduleDrainQueuedEvents();
  return out;
}

uint32_t XimServer::readWindowCard32Property(xcb_window_t win, xcb_atom_t prop) {
  if (!conn_ || win == XCB_NONE || prop == XCB_ATOM_NONE) return 0u;
  auto cookie = xcb_get_property(conn_, 0, win, prop, XCB_ATOM_CARDINAL, 0, 1);
  auto *reply = xcb_get_property_reply(conn_, cookie, nullptr);
  if (!reply) return 0u;
  uint32_t val = 0u;
  if (reply->format == 32 && xcb_get_property_value_length(reply) >= 4) {
    std::memcpy(&val, xcb_get_property_value(reply), sizeof(val));
  }
  std::free(reply);
  scheduleDrainQueuedEvents();
  return val;
}

std::string XimServer::resolveClientApp(uint32_t clientWindow, uint32_t focusWindow) {
  if (!conn_ || !screen_) return {};
  const xcb_window_t startWin = clientWindow ? static_cast<xcb_window_t>(clientWindow)
                                             : static_cast<xcb_window_t>(focusWindow);
  if (startWin == XCB_NONE) return {};

  // Walk up the window tree (bounded to 16 hops) so child canvas windows still find their
  // top-level WM_CLASS or _NET_WM_PID.
  xcb_window_t cur = startWin;
  uint32_t foundPid = 0;
  for (int hop = 0; hop < 16 && cur != XCB_NONE && cur != screen_->root; ++hop) {
    const std::string rawClass = readWindowStringProperty(cur, XCB_ATOM_WM_CLASS, XCB_ATOM_STRING);
    if (!rawClass.empty()) {
      const std::string parsed = xim::parseWmClass(rawClass);
      if (!parsed.empty()) return parsed;
    }
    if (foundPid == 0 && atomNetWmPid_ != XCB_ATOM_NONE) {
      foundPid = readWindowCard32Property(cur, atomNetWmPid_);
    }

    auto treeCookie = xcb_query_tree(conn_, cur);
    auto *treeReply = xcb_query_tree_reply(conn_, treeCookie, nullptr);
    if (!treeReply) break;
    const xcb_window_t parent = treeReply->parent;
    std::free(treeReply);
    scheduleDrainQueuedEvents();
    if (parent == cur) break;
    cur = parent;
  }

  if (foundPid != 0) {
    return readProcComm(foundPid);
  }
  return {};
}

ui::CaretRect XimServer::resolveCaretRect(uint32_t targetWindow, bool hasSpot, int16_t spotX, int16_t spotY,
                                          bool forNotice) {
  if (!conn_ || !screen_ || targetWindow == 0) {
    return ui::CaretRect{0, 0, 0, 0, false};
  }
  if (!hasSpot && forNotice) {
    // Suppress floating language switch pills when client never provided XNSpotLocation (#446/#717).
    return ui::CaretRect{0, 0, 0, 0, false};
  }

  const int16_t srcX = hasSpot ? spotX : 0;
  const int16_t srcY = hasSpot ? spotY : 0;
  auto cookie = xcb_translate_coordinates(conn_, static_cast<xcb_window_t>(targetWindow), screen_->root, srcX, srcY);
  auto *reply = xcb_translate_coordinates_reply(conn_, cookie, nullptr);
  if (!reply) {
    scheduleDrainQueuedEvents();
    return ui::CaretRect{0, 0, 0, 0, false};
  }
  const int32_t rootX = reply->dst_x;
  const int32_t rootY = reply->dst_y;
  std::free(reply);
  scheduleDrainQueuedEvents();
  return ui::CaretRect{rootX, rootY, 0, 0, true};
}

void XimServer::onPopupUpdate(const PanelUpdate &update, const ui::CaretRect &caret) {
  if (!popupController_ || !app_) return;
  const bool trad = app_->core().language() == Lang::Chinese && app_->core().alternate();
  popupController_->showUpdate(ui::PopupBackend::X11, update, app_->core().language(), app_->uiLanguage(), trad,
                               app_->core().icon(), caret);
}

void XimServer::onPopupReposition(const ui::CaretRect &caret) {
  if (!popupController_) return;
  popupController_->repositionX11(caret);
}

void XimServer::onPopupHide() {
  if (!popupController_) return;
  popupController_->hide(/*immediate=*/true);
}

void XimServer::onPopupHideNotice() {
  if (!popupController_) return;
  popupController_->hideNotice();
}

void XimServer::dispatchEvent(xcb_generic_event_t *ev) {
  const uint8_t type = ev->response_type & ~0x80u;
  switch (type) {
    case XCB_SELECTION_REQUEST:
      handleSelectionRequest(reinterpret_cast<const xcb_selection_request_event_t *>(ev));
      break;
    case XCB_CLIENT_MESSAGE:
      handleClientMessage(reinterpret_cast<const xcb_client_message_event_t *>(ev));
      break;
    case XCB_DESTROY_NOTIFY:
      handleDestroyNotify(reinterpret_cast<const xcb_destroy_notify_event_t *>(ev));
      break;
    case XCB_MAPPING_NOTIFY: {
      const auto *mn = reinterpret_cast<const xcb_mapping_notify_event_t *>(ev);
      if (mn->request == XCB_MAPPING_KEYBOARD || mn->request == XCB_MAPPING_MODIFIER) {
        reloadKeymap();
      }
      break;
    }
    case XCB_PROPERTY_NOTIFY: {
      const auto *pn = reinterpret_cast<const xcb_property_notify_event_t *>(ev);
      if (screen_ && pn->window == screen_->root && atomXkbRulesNames_ != XCB_ATOM_NONE &&
          pn->atom == atomXkbRulesNames_) {
        reloadKeymap();
      }
      break;
    }
    default: break;
  }
}

void XimServer::handleSelectionRequest(const xcb_selection_request_event_t *req) {
  if (!conn_ || !req || req->selection != atomServer_) return;

  xcb_atom_t prop = (req->property != XCB_ATOM_NONE) ? req->property : req->target;
  if (req->target == atomLocales_) {
    const std::string reply = xim::buildLocalesReply();
    xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, req->requestor, prop, req->target, 8,
                        static_cast<uint32_t>(reply.size()), reply.data());
  } else if (req->target == atomTransport_) {
    static constexpr char kTransport[] = "@transport=X/";
    xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, req->requestor, prop, req->target, 8,
                        static_cast<uint32_t>(sizeof(kTransport) - 1u), kTransport);
  } else if (req->target == atomTargets_) {
    const xcb_atom_t targets[] = {atomTargets_, atomLocales_, atomTransport_};
    xcb_change_property(conn_, XCB_PROP_MODE_REPLACE, req->requestor, prop, XCB_ATOM_ATOM, 32, 3, targets);
  } else {
    prop = XCB_ATOM_NONE;
  }

  xcb_selection_notify_event_t notify{};
  notify.response_type = XCB_SELECTION_NOTIFY;
  notify.time = req->time;
  notify.requestor = req->requestor;
  notify.selection = req->selection;
  notify.target = req->target;
  notify.property = prop;
  xcb_send_event(conn_, 0, req->requestor, XCB_EVENT_MASK_NO_EVENT, reinterpret_cast<const char *>(&notify));
  xcb_flush(conn_);
}

void XimServer::handleClientMessage(const xcb_client_message_event_t *cm) {
  if (!conn_ || !cm) return;
  if (cm->type == atomXConnect_) {
    handleXConnect(cm);
  } else if (cm->type == atomProtocol_) {
    handleProtocolMessage(cm, /*moreData=*/false);
  } else if (cm->type == atomMoreData_) {
    handleProtocolMessage(cm, /*moreData=*/true);
  }
}

void XimServer::handleXConnect(const xcb_client_message_event_t *cm) {
  if (cm->format != 32 || !screen_) return;
  const xcb_window_t clientCommWin = static_cast<xcb_window_t>(cm->data.data32[0]);
  if (clientCommWin == XCB_NONE) return;

  // Clean up any stale connection for the same client window.
  if (auto oldIt = clientByClientWin_.find(clientCommWin); oldIt != clientByClientWin_.end()) {
    const uint32_t oldId = oldIt->second;
    protocol_.removeClient(oldId);
    destroyClientConn(oldId);
  }

  const xcb_window_t serverCommWin = xcb_generate_id(conn_);
  const uint32_t cwMask = XCB_CW_OVERRIDE_REDIRECT;
  const uint32_t cwVals[] = {1u};
  xcb_create_window(conn_, XCB_COPY_FROM_PARENT, serverCommWin, screen_->root, 0, 0, 1, 1, 0,
                    XCB_WINDOW_CLASS_INPUT_OUTPUT, XCB_COPY_FROM_PARENT, cwMask, cwVals);

  // Watch StructureNotify on clientCommWin so abrupt client exits trigger immediate IC cleanup.
  const uint32_t clientMask = XCB_EVENT_MASK_STRUCTURE_NOTIFY;
  xcb_change_window_attributes(conn_, clientCommWin, XCB_CW_EVENT_MASK, &clientMask);

  uint32_t cid = nextClientId_++;
  if (cid == 0) cid = nextClientId_++;

  ClientConn cc;
  cc.clientId = cid;
  cc.clientCommWin = clientCommWin;
  cc.serverCommWin = serverCommWin;
  clientsById_.emplace(cid, std::move(cc));
  clientByServerWin_[serverCommWin] = cid;
  clientByClientWin_[clientCommWin] = cid;
  protocol_.addClient(cid);

  // Reply with _XIM_XCONNECT: serverCommWin, transport major=0, minor=2 (Only-CM + Multi-CM + Property-with-CM),
  // dividing size = 0 (default 20 bytes).
  const uint32_t clientMajor = cm->data.data32[1];
  const uint32_t clientMinor = cm->data.data32[2];
  const uint32_t replyMinor = (clientMajor == 0 && clientMinor >= 2) ? 2u : 0u;

  xcb_client_message_event_t reply{};
  reply.response_type = XCB_CLIENT_MESSAGE;
  reply.format = 32;
  reply.window = clientCommWin;
  reply.type = atomXConnect_;
  reply.data.data32[0] = serverCommWin;
  reply.data.data32[1] = 0u;
  reply.data.data32[2] = replyMinor;
  reply.data.data32[3] = 0u;
  reply.data.data32[4] = 0u;
  xcb_send_event(conn_, 0, clientCommWin, XCB_EVENT_MASK_NO_EVENT, reinterpret_cast<const char *>(&reply));
  xcb_flush(conn_);
}

void XimServer::handleProtocolMessage(const xcb_client_message_event_t *cm, bool moreData) {
  auto winIt = clientByServerWin_.find(cm->window);
  if (winIt == clientByServerWin_.end()) return;
  const uint32_t cid = winIt->second;
  auto cIt = clientsById_.find(cid);
  if (cIt == clientsById_.end()) return;

  auto &conn = cIt->second;
  auto &rx = conn.rxBuffer;

  if (cm->format == 8) {
    if (!conn.discardUntilFinalChunk) {
      if (rx.size() + 20u > xim::kMaxPacketBytes) {
        rx.clear();
        conn.discardUntilFinalChunk = true;
      } else {
        rx.insert(rx.end(), cm->data.data8, cm->data.data8 + 20u);
      }
    }
  } else if (cm->format == 32) {
    const uint32_t byteLen = cm->data.data32[0];
    const xcb_atom_t propAtom = static_cast<xcb_atom_t>(cm->data.data32[1]);
    if (propAtom == XCB_ATOM_NONE) {
      rx.clear();
      conn.discardUntilFinalChunk = true;
    } else if (conn.discardUntilFinalChunk || byteLen == 0 || byteLen > xim::kMaxPacketBytes ||
               rx.size() + byteLen > xim::kMaxPacketBytes) {
      xcb_delete_property(conn_, cm->window, propAtom);
      rx.clear();
      conn.discardUntilFinalChunk = true;
    } else {
      // Drain the full property by advancing the 32-bit word offset until bytes_after == 0,
      // then delete the property once completely read.
      constexpr uint32_t kChunkLongs = 16384u;  // 64 KiB per request
      uint32_t longOffset = 0u;
      while (!conn.discardUntilFinalChunk) {
        auto cookie = xcb_get_property(conn_, /*_delete=*/0, cm->window, propAtom, XCB_ATOM_ANY, longOffset,
                                       kChunkLongs);
        auto *reply = xcb_get_property_reply(conn_, cookie, nullptr);
        if (!reply) {
          rx.clear();
          conn.discardUntilFinalChunk = true;
          break;
        }
        const int propBytes = xcb_get_property_value_length(reply);
        const uint32_t bytesAfter = reply->bytes_after;
        const auto *data = static_cast<const uint8_t *>(xcb_get_property_value(reply));
        if (propBytes > 0) {
          const size_t n = static_cast<size_t>(propBytes);
          if (rx.size() + n > xim::kMaxPacketBytes) {
            rx.clear();
            conn.discardUntilFinalChunk = true;
          } else {
            rx.insert(rx.end(), data, data + n);
            longOffset += static_cast<uint32_t>((n + 3u) / 4u);
          }
        }
        std::free(reply);
        if (bytesAfter == 0u || propBytes <= 0) {
          break;
        }
      }
      xcb_delete_property(conn_, cm->window, propAtom);
      scheduleDrainQueuedEvents();
    }
  } else {
    return;
  }

  if (!moreData) {
    if (conn.discardUntilFinalChunk) {
      conn.discardUntilFinalChunk = false;
      rx.clear();
      return;
    }
    // Move buffer out before dispatch because handlePacket may remove the client on XIM_DISCONNECT.
    std::vector<uint8_t> packet = std::move(rx);
    rx.clear();
    protocol_.handlePacket(cid, packet);
  }
}

void XimServer::handleDestroyNotify(const xcb_destroy_notify_event_t *dn) {
  if (!dn) return;
  auto it = clientByClientWin_.find(dn->window);
  if (it == clientByClientWin_.end()) return;
  const uint32_t cid = it->second;
  protocol_.removeClient(cid);
  destroyClientConn(cid);
}

void XimServer::scheduleDrainQueuedEvents() {
  if (!event_ || !conn_) return;
  if (!drainDefer_) {
    sd_event_add_defer(event_, &drainDefer_, &XimServer::onDrainDefer, this);
  } else {
    sd_event_source_set_enabled(drainDefer_, SD_EVENT_ONESHOT);
  }
}

int XimServer::onDrainDefer(sd_event_source *, void *userdata) {
  auto *self = static_cast<XimServer *>(userdata);
  self->drainQueuedEvents();
  if (self->conn_ && xcb_connection_has_error(self->conn_)) {
    self->handleDisconnect();
  }
  return 0;
}

void XimServer::drainQueuedEvents() {
  if (!conn_) return;
  while (conn_) {
    xcb_generic_event_t *ev = xcb_poll_for_queued_event(conn_);
    if (!ev) break;
    dispatchEvent(ev);
    std::free(ev);
  }
}

void XimServer::handleXcbEvents() {
  if (!conn_) return;
  while (conn_) {
    xcb_generic_event_t *ev = xcb_poll_for_event(conn_);
    if (!ev) break;
    dispatchEvent(ev);
    std::free(ev);
  }
  if (conn_ && xcb_connection_has_error(conn_)) {
    handleDisconnect();
  }
}

int XimServer::onXcbIo(sd_event_source *, int, uint32_t revents, void *userdata) {
  auto *self = static_cast<XimServer *>(userdata);
  if (revents & (EPOLLHUP | EPOLLERR)) {
    self->handleDisconnect();
    return 0;
  }
  self->handleXcbEvents();
  return 0;
}

}  // namespace sebtype::daemon
