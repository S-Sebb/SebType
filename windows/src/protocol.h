// SebType on Windows: what the text service in each app and the one SebType server per session say to each
// other over the server's named pipe: one reply to each request, on a connection the app keeps while the reply
// says so (#674). Apache-2.0, SebType.
#pragma once

#include <sebtype/types.h>

#include <cctype>
#include <cstdint>
#include <algorithm>
#include <cstring>
#include <string>
#include <utility>
#include <vector>

namespace sebtype::win {

enum class Op : uint8_t {
  Key,       // key, lang (the app's), learning (the field's): true in reply.taken when the core took it
  Select,    // index: a click on a candidate of the page
  Page,      // next: the window's page arrows
  FocusIn,   // lang, learning: focus came to a text field of an app in this language
  FocusOut,  // focus left it: what is being typed is dropped
  Language,  // lang: Windows switched to this language's profile
  Menu,      // index: a pick in the tray menu (an item of reply.menu)
  Latin,     // a left click on the tray button: English letters and back
  State,     // nothing, just the state
  Deploy,    // setup or the Configurator changed Rime's settings or data; reply.busy until it is applied
  Sync,      // save learned words and merge the other devices' (Rime's sync); reply.busy until done
  Quit,      // the server exits (setup)
  Mozc,      // Mozc saves and closes, and starts again with its files at the next 日本語 key (setup, the
             // Configurator)
  Ready,     // lang: its icon in reply.icon while it isn't ready, and nothing else; changes nothing (#275)
  Reset,     // what is being typed is dropped: the server answers again after keys the app stopped waiting for
  DeployWhenIdle,  // Deploy and Mozc, for a sync's pull: once typing is idle, as they drop what is being typed
  MozcWhenIdle,    // (#373); reply.busy until done
  Forget,    // lang: its engine forgets what it learned (the Configurator, #375); reply.busy until it is done
  Settings,  // the core reads sebtype.conf again: the Configurator changed learning (#374)
  Refresh,   // the candidates again, while reply.updating: reply.refreshed when this app is still the one typing
             // (#495); sent only to a server that said updating, so one before it never sees the op
  Candidates,   // index (offset), count (maxCount): candidate window for the PC expanded box (#849)
  SelectAt,     // index (global candidate index): pick a candidate from the expanded box (#849)
  HighlightAt,  // index (global candidate index): sync highlight when collapsing the expanded box (#849)
};

struct Request {
  Op op = Op::State;
  Key key{};
  int32_t index = 0;
  bool next = false;
  Lang lang = Lang::English;
  bool learning = true;  // false in a private field (a browser's private window): nothing typed is learned
  uint32_t client = 0;   // the app (its process id), from pipe.h's Guarded; 0 from a text service before #275
  std::string before{};  // Surrounding text before caret (TSF ITfRange::GetText) or Ctrl+Backspace undo (#376, #815)
  // From #674: the app's thread that asks (Guarded), so a Refresh reads the typing only for the text service that
  // typed it: an app's windows on other threads have text services of their own. 0 from an older one.
  uint32_t thread = 0;
  // From #815: true when `before` was freshly read from the app's TSF text store (distinguishing an empty
  // field `before == ""` from a locked/unavailable app or an older text service).
  bool hasBefore = false;
  // From #849: max candidates requested by Op::Candidates (0 = default).
  int32_t count = 0;
};

// Which app's typing the server's one core holds: the last to send a key or a pick, and its thread. A Reset
// (pipe.h's Guarded) drops what is being typed only when it is that app's, never what another app typed since
// (#275); a Refresh reads it, and a FocusOut commits it, only for that thread's text service, not another window's
// of the same app (#674), nor an app whose FocusOut came after another app began typing (#688).
struct Composer {
  uint32_t client = 0, thread = 0;
  bool active() const { return client != 0 || thread != 0; }
  bool mine(const Request &q) const { return q.client == client && q.thread == thread; }
  // A key-up from another app or thread than the one typing, late from the app typed in before: it neither takes
  // the typing over nor reaches the core, where it would drop what the one typing has typed.
  bool ignores(const Request &q) const { return q.op == Op::Key && q.key.release && !mine(q); }
  // Whether q is a key or a pick from another app or thread than the one typing: what that one typed is dropped
  // first, not carried on in q's field (#688); its own text service keeps what it showed (leftInField).
  bool takesOver(const Request &q) const {
    return (q.op == Op::Key || q.op == Op::Select || q.op == Op::Page || q.op == Op::Latin || q.op == Op::Menu ||
            q.op == Op::SelectAt || q.op == Op::HighlightAt) &&
           !mine(q);
  }
  // What was typed was dropped for another app (its focus turned the core to its language): no one's is typing,
  // and the FocusOut of the app that typed it leaves in its field what it showed (leftInField).
  void drop() { client = thread = 0; }
  // Whether q is a Reset that may drop what is being typed, or a Refresh or FocusOut that may read or commit it;
  // a key or a pick makes q's app and thread the ones typing.
  bool resets(const Request &q) {
    if (q.op == Op::Key || q.op == Op::Select || q.op == Op::Page || q.op == Op::Latin || q.op == Op::Menu ||
        q.op == Op::SelectAt || q.op == Op::HighlightAt)
      client = q.client, thread = q.thread;
    if (q.op == Op::Reset) return q.client == client;
    return (q.op == Op::Refresh || q.op == Op::Candidates || q.op == Op::FocusOut) && mine(q);
  }
};

struct Reply {
  bool taken = false;
  std::string commit;
  Preedit preedit;
  Page page;
  std::string aux;
  Lang lang = Lang::English;
  std::string icon;  // pc/icons' name: zh, zh-a, zh-caps, hira, kata, ja-a, ja-caps
  std::vector<MenuItem> menu;
  std::string notice;  // the popup after a switch, once
  bool busy = false;   // Rime is deploying or saving
  // From #375, a suffix a server before it doesn't send: forgets says the server did the Forget asked for;
  // request.lang's engine is still busy (its Forget not done; chores waiting for idle typing don't count), and
  // what its last Forget left behind (Engine::forgetError).
  bool forgets = false;
  bool langBusy = false;
  std::string forgetError;
  int32_t deleteBefore = 0;  // characters before the caret to delete first: 日本語's undo of a commit (#376)
  // From #374: the server read sebtype.conf again, for the Settings asked for. One before it doesn't know the op.
  bool settings = false;
  // From #495: 中文's model has yet to send its list for what is typed, so the text service asks again (Refresh);
  // and the reply to a Refresh is this app's state (another app may have typed since).
  bool updating = false;
  bool refreshed = false;
  // From #674: the server keeps the connection for the app's next request (pipe.h's Guarded); one before it
  // closes it after each reply.
  bool keeps = false;
  // From #674: a Refresh that came while the server's core was busy (日本語's suggestions, another app's request)
  // read nothing, so the app's thread doesn't wait: it asks again at its next tick. refreshed is false with it,
  // so a text service before it stops asking.
  // Also a FocusOut's from an app that isn't the one typing (#688): what it is typing is another app's now.
  bool pending = false;
  // From #694: the key's list is still to come (Engine::listComing): the window keeps what it shows until it
  // does, so a key changes it once. A server before it never says so, and the window shows each reply.
  bool listComing = false;
  // From #849: PC expanded candidate box metadata (backward-compatible trailing fields).
  bool hasMore = false;       // Op::Candidates: more candidates exist past offset + page.items.size()
  int32_t highlighted = -1;   // Global highlighted candidate index
  int32_t pageSize = 0;       // Single-row page size
};

// What a text service types into the field its focus or composition leaves (#277): what it has yet to commit (an
// edit that hasn't run), then the server's commit from its FocusOut; or, from no server or one that says another
// app typed since (Reply::pending, #688), what it showed.
inline std::string leftInField(bool answered, const Reply &reply, const std::string &unsent, const Preedit &shown) {
  std::string text = unsent;
  if (answered && !reply.pending) return text + reply.commit;
  for (const Segment &seg : shown.segments) text += seg.text;
  return text;
}

// Keys that wait for the window to draw what a key's reply brought (#662): the app runs that reply's edit, which
// draws it, when it lets the text service write (TF_ES_ASYNCDONTCARE). Meanwhile, while something is typed, a key
// that acts on the list (picks from it, pages it, moves its highlight) waits, and so does every key after it, in
// order: they go to the server once the window has drawn, so a key picks from the list it showed. Not for more
// than kWait: an app that never runs the edit doesn't keep the keys. Each key carries Extra: the text service's
// key message, to hand the app a key the server didn't take.
template <class Extra>
struct DrawQueue {
  static constexpr uint32_t kWait = 1000;  // ms
  bool pending = false;  // a drawing edit is asked for and hasn't run
  uint32_t since = 0;    // when it was asked for (GetTickCount)
  std::vector<std::pair<Request, Extra>> keys;
  static bool actsOnList(const Key &k) {
    const uint32_t s = k.sym;
    return !k.release && !(k.mods & (mod::Ctrl | mod::Alt)) &&
           (s == ' ' || (s > 0x20 && s < 0x7f && !std::isalpha(static_cast<int>(s)) && s != '\'') ||
            (s >= 0xffb0 && s <= 0xffb9) ||                       // the keypad's digits
            s == 0xff52 || s == 0xff54 || s == 0xff55 || s == 0xff56);  // Up, Down, Page Up, Page Down
  }
  static bool modifier(const Key &k) { return k.sym >= 0xffe1 && k.sym <= 0xffee; }
  void ask(uint32_t now) { pending = true, since = now; }
  bool expired(uint32_t now) const { return now - since >= kWait; }
  // Whether q waits (it is then in keys); a modifier never does, it stays the app's.
  bool holds(const Request &q, const Extra &extra, uint32_t now) {
    if (!pending || expired(now) || modifier(q.key) || (keys.empty() && !actsOnList(q.key))) return false;
    keys.emplace_back(q, extra);
    return true;
  }
  // The window drew (or won't): the keys that waited, in order.
  std::vector<std::pair<Request, Extra>> drawn() {
    pending = false;
    return std::exchange(keys, {});
  }
};

// Little-endian lengths and values, strings as UTF-8.
class Writer {
 public:
  std::string out;
  void u32(uint32_t v) { out.append(reinterpret_cast<const char *>(&v), 4); }
  void i32(int32_t v) { u32(static_cast<uint32_t>(v)); }
  void b(bool v) { out.push_back(v ? 1 : 0); }
  void s(const std::string &v) {
    u32(static_cast<uint32_t>(v.size()));
    out += v;
  }
};

class Reader {
 public:
  explicit Reader(const std::string &in) : in_(in) {}
  bool ok() const { return ok_; }
  bool atEnd() const { return pos_ == in_.size(); }
  uint32_t u32() {
    uint32_t v = 0;
    if (!take(4)) return 0;
    std::memcpy(&v, in_.data() + pos_ - 4, 4);
    return v;
  }
  int32_t i32() { return static_cast<int32_t>(u32()); }
  bool b() { return take(1) && in_[pos_ - 1] != 0; }
  std::string s() {
    const uint32_t n = u32();
    if (!take(n)) return {};
    return in_.substr(pos_ - n, n);
  }

 private:
  bool take(size_t n) {
    ok_ = ok_ && in_.size() - pos_ >= n;
    if (ok_) pos_ += n;
    return ok_;
  }
  const std::string &in_;
  size_t pos_ = 0;
  bool ok_ = true;
};

inline std::string encode(const Request &r) {
  Writer w;
  w.u32(static_cast<uint32_t>(r.op));
  w.u32(r.key.sym), w.u32(r.key.mods), w.b(r.key.release);
  w.i32(r.index), w.b(r.next), w.u32(static_cast<uint32_t>(r.lang)), w.b(r.learning), w.u32(r.client);
  w.s(r.before), w.u32(r.thread), w.b(r.hasBefore);
  if (r.count != 0) w.i32(r.count);
  return w.out;
}

inline bool decode(const std::string &in, Request &r) {
  Reader rd(in);
  r.op = static_cast<Op>(rd.u32());
  r.key.sym = rd.u32(), r.key.mods = rd.u32(), r.key.release = rd.b();
  r.index = rd.i32(), r.next = rd.b(), r.lang = static_cast<Lang>(rd.u32());
  // The protocol has no version. An app that loaded the text service before an upgrade (#270) still sends
  // the shorter request, without learning: it learns, as it did. An older server ignores the extra bytes.
  r.learning = rd.atEnd() || rd.b();
  r.client = rd.atEnd() ? 0 : rd.u32();
  r.before = rd.atEnd() ? std::string{} : rd.s();
  r.thread = rd.atEnd() ? 0 : rd.u32();
  r.hasBefore = !rd.atEnd() && rd.b();
  r.count = rd.atEnd() ? 0 : rd.i32();
  return rd.ok();
}

inline std::string encode(const Reply &r) {
  Writer w;
  w.b(r.taken), w.s(r.commit);
  w.u32(static_cast<uint32_t>(r.preedit.segments.size()));
  for (const auto &s : r.preedit.segments) w.s(s.text), w.b(s.underline), w.b(s.highlight);
  w.i32(r.preedit.cursor);
  w.u32(static_cast<uint32_t>(r.page.items.size()));
  for (const auto &c : r.page.items) w.s(c.text), w.s(c.comment);
  w.u32(static_cast<uint32_t>(r.page.labels.size()));
  for (const auto &l : r.page.labels) w.s(l);
  w.i32(r.page.cursor), w.b(r.page.hasPrev), w.b(r.page.hasNext);
  w.s(r.aux), w.u32(static_cast<uint32_t>(r.lang)), w.s(r.icon);
  w.u32(static_cast<uint32_t>(r.menu.size()));
  for (const auto &m : r.menu) {
    w.u32(m.kind), w.s(m.label), w.s(m.icon), w.b(m.checked), w.u32(static_cast<uint32_t>(m.lang));
  }
  w.s(r.notice), w.b(r.busy), w.b(r.forgets), w.b(r.langBusy), w.s(r.forgetError), w.i32(r.deleteBefore), w.b(r.settings);
  w.b(r.updating), w.b(r.refreshed), w.b(r.keeps), w.b(r.pending), w.b(r.listComing);
  w.b(r.hasMore), w.i32(r.highlighted), w.i32(r.pageSize);
  return w.out;
}

inline bool decode(const std::string &in, Reply &r) {
  Reader rd(in);
  r.taken = rd.b(), r.commit = rd.s();
  r.preedit.segments.resize(std::min<uint32_t>(rd.u32(), 1024));
  for (auto &s : r.preedit.segments) s.text = rd.s(), s.underline = rd.b(), s.highlight = rd.b();
  r.preedit.cursor = rd.i32();
  r.page.items.resize(std::min<uint32_t>(rd.u32(), 1024));
  for (auto &c : r.page.items) c.text = rd.s(), c.comment = rd.s();
  r.page.labels.resize(std::min<uint32_t>(rd.u32(), 1024));
  for (auto &l : r.page.labels) l = rd.s();
  r.page.cursor = rd.i32(), r.page.hasPrev = rd.b(), r.page.hasNext = rd.b();
  r.aux = rd.s(), r.lang = static_cast<Lang>(rd.u32()), r.icon = rd.s();
  r.menu.resize(std::min<uint32_t>(rd.u32(), 64));
  for (auto &m : r.menu) {
    m.kind = static_cast<MenuItem::Kind>(rd.u32()), m.label = rd.s(), m.icon = rd.s(), m.checked = rd.b();
    m.lang = static_cast<Lang>(rd.u32());
  }
  r.notice = rd.s(), r.busy = rd.b();
  if (!rd.atEnd()) r.forgets = rd.b(), r.langBusy = rd.b(), r.forgetError = rd.s();
  // A server from before #376 sends no deletion; an older text service ignores it.
  r.deleteBefore = rd.atEnd() ? 0 : rd.i32();
  if (!rd.atEnd()) r.settings = rd.b();
  if (!rd.atEnd()) r.updating = rd.b(), r.refreshed = rd.b();
  r.keeps = !rd.atEnd() && rd.b();
  r.pending = !rd.atEnd() && rd.b();
  r.listComing = !rd.atEnd() && rd.b();
  r.hasMore = !rd.atEnd() && rd.b();
  r.highlighted = rd.atEnd() ? -1 : rd.i32();
  r.pageSize = rd.atEnd() ? 0 : rd.i32();
  return rd.ok();
}

}  // namespace sebtype::win
