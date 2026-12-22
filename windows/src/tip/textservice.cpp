// SebType on Windows: the text service's life in an app: activation, focus, the language profiles, keys,
// and the display attributes of Japanese's inline composition. Apache-2.0, SebType.
#include "candidate_window.h"
#include "edit_session.h"
#include "langbar.h"

#include <sebtype/engine.h>

#include <inputscope.h>

#include <filesystem>

namespace sebtype::win {
namespace {

// inputscope.h's GUIDs, here so no import library needs to have them.
constexpr GUID kPropInputScope = {0x1713dd5a, 0x68e7, 0x4a5b, {0x9a, 0xf6, 0x59, 0x2a, 0x59, 0x5c, 0x77, 0x8d}};
constexpr GUID kIidInputScope = {0xfde1eaee, 0x6924, 0x4cdf, {0x91, 0xe7, 0xda, 0x38, 0xcf, 0xf5, 0x55, 0x9d}};

// --- Keys: Windows' virtual keys as the X11 keysyms the core takes ---

uint32_t special(UINT vk, bool extended, UINT scan) {
  switch (vk) {
    case VK_BACK: return 0xff08;
    case VK_TAB: return 0xff09;
    case VK_RETURN: return extended ? 0xff8d : 0xff0d;  // KP_Enter
    case VK_ESCAPE: return 0xff1b;
    case VK_SPACE: return 0x20;
    case VK_DELETE: return 0xffff;
    case VK_HOME: return 0xff50;
    case VK_LEFT: return 0xff51;
    case VK_UP: return 0xff52;
    case VK_RIGHT: return 0xff53;
    case VK_DOWN: return 0xff54;
    case VK_PRIOR: return 0xff55;
    case VK_NEXT: return 0xff56;
    case VK_END: return 0xff57;
    case VK_INSERT: return 0xff63;
    case VK_SHIFT: return MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) == VK_RSHIFT ? 0xffe2 : 0xffe1;
    case VK_LSHIFT: return 0xffe1;
    case VK_RSHIFT: return 0xffe2;
    case VK_CONTROL: return extended ? 0xffe4 : 0xffe3;
    case VK_LCONTROL: return 0xffe3;
    case VK_RCONTROL: return 0xffe4;
    case VK_MENU: return extended ? 0xffea : 0xffe9;
    case VK_LMENU: return 0xffe9;
    case VK_RMENU: return 0xffea;
    case VK_CAPITAL: return 0xffe5;
    case VK_LWIN: return 0xffeb;
    case VK_RWIN: return 0xffec;
    case VK_MULTIPLY: return 0xffaa;
    case VK_ADD: return 0xffab;
    case VK_SUBTRACT: return 0xffad;
    case VK_DECIMAL: return 0xffae;
    case VK_DIVIDE: return 0xffaf;
  }
  if (vk >= VK_NUMPAD0 && vk <= VK_NUMPAD9) return 0xffb0 + (vk - VK_NUMPAD0);
  if (vk >= VK_F1 && vk <= VK_F24) return 0xffbe + (vk - VK_F1);
  return 0;
}

// The modifier bit a modifier key sets, so the key's own press can leave it out as X11 does.
uint32_t ownMod(uint32_t sym) {
  if (sym == 0xffe1 || sym == 0xffe2) return mod::Shift;
  if (sym == 0xffe3 || sym == 0xffe4) return mod::Ctrl;
  if (sym == 0xffe9 || sym == 0xffea) return mod::Alt;
  if (sym == 0xffeb || sym == 0xffec) return mod::Super;
  return 0;
}

// Checks currently held mouse buttons and Win keys (high bit 0x8000 only — never the racy cross-process
// low bit of GetAsyncKeyState). Ctrl/Alt are already reported in mods and checked by Core::key() (#778).
bool anyMouseOrWinHeld(const BYTE state[256]) {
  static constexpr int kVks[] = {VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2, VK_LWIN, VK_RWIN};
  for (int vk : kVks) {
    if ((state[vk] & 0x80) || GetAsyncKeyState(vk) < 0) return true;
  }
  return false;
}

// --- Display attributes: what is typed (dotted) and the segment being converted (bold), as Mozc drew them ---

class AttributeInfo final : public ITfDisplayAttributeInfo {
 public:
  AttributeInfo(const GUID &guid, const wchar_t *name, TF_DA_LINESTYLE line, bool bold) : guid_(guid), name_(name) {
    attr_.lsStyle = line;
    attr_.fBoldLine = bold;
    attr_.bAttr = bold ? TF_ATTR_TARGET_CONVERTED : TF_ATTR_INPUT;
  }
  STDMETHODIMP QueryInterface(REFIID riid, void **out) override {
    if (riid == IID_IUnknown || riid == IID_ITfDisplayAttributeInfo) {
      *out = this;
      AddRef();
      return S_OK;
    }
    *out = nullptr;
    return E_NOINTERFACE;
  }
  STDMETHODIMP_(ULONG) AddRef() override { return ++refs_; }
  STDMETHODIMP_(ULONG) Release() override {
    const long n = --refs_;
    if (!n) delete this;
    return n;
  }
  STDMETHODIMP GetGUID(GUID *out) override {
    *out = guid_;
    return S_OK;
  }
  STDMETHODIMP GetDescription(BSTR *out) override {
    *out = SysAllocString(name_);
    return *out ? S_OK : E_OUTOFMEMORY;
  }
  STDMETHODIMP GetAttributeInfo(TF_DISPLAYATTRIBUTE *out) override {
    *out = attr_;
    return S_OK;
  }
  STDMETHODIMP SetAttributeInfo(const TF_DISPLAYATTRIBUTE *) override { return E_NOTIMPL; }
  STDMETHODIMP Reset() override { return S_OK; }

 private:
  GUID guid_;
  const wchar_t *name_;
  TF_DISPLAYATTRIBUTE attr_{};
  std::atomic<long> refs_{1};
};

ITfDisplayAttributeInfo *attributeInfo(int i) {
  if (i == 0) return new AttributeInfo(kAttrInput, L"SebType input", TF_LS_DOT, false);
  if (i == 1) return new AttributeInfo(kAttrTarget, L"SebType converted", TF_LS_SOLID, true);
  return nullptr;
}

class AttributeEnum final : public IEnumTfDisplayAttributeInfo {
 public:
  explicit AttributeEnum(int next = 0) : next_(next) {}
  STDMETHODIMP QueryInterface(REFIID riid, void **out) override {
    if (riid == IID_IUnknown || riid == IID_IEnumTfDisplayAttributeInfo) {
      *out = this;
      AddRef();
      return S_OK;
    }
    *out = nullptr;
    return E_NOINTERFACE;
  }
  STDMETHODIMP_(ULONG) AddRef() override { return ++refs_; }
  STDMETHODIMP_(ULONG) Release() override {
    const long n = --refs_;
    if (!n) delete this;
    return n;
  }
  STDMETHODIMP Clone(IEnumTfDisplayAttributeInfo **out) override {
    *out = new AttributeEnum(next_);
    return S_OK;
  }
  STDMETHODIMP Next(ULONG count, ITfDisplayAttributeInfo **out, ULONG *fetched) override {
    ULONG n = 0;
    for (; n < count; ++n) {
      out[n] = attributeInfo(next_);
      if (!out[n]) break;
      ++next_;
    }
    if (fetched) *fetched = n;
    return n == count ? S_OK : S_FALSE;
  }
  STDMETHODIMP Reset() override {
    next_ = 0;
    return S_OK;
  }
  STDMETHODIMP Skip(ULONG count) override {
    next_ += static_cast<int>(count);
    return next_ <= 2 ? S_OK : S_FALSE;
  }

 private:
  int next_;
  std::atomic<long> refs_{1};
};

// The app's calls to the server (pipe.h): its threads share it.
Guarded server;

// The text service whose readiness timer runs on this thread: one per thread, the focused one; and the one whose
// candidates are asked for again.
thread_local TextService *watching = nullptr;
thread_local TextService *refreshing = nullptr;
thread_local TextService *drawWaiting = nullptr;  // its keys wait for a drawing (drawTimer_)
// Thread-scoped WH_MOUSE hook installed only while Shift is armed (Shift-down -> Shift-up / next key / blur)
// to latch completed Shift+Click and Shift+Scroll without relying on GetAsyncKeyState's racy low bit (#778).
thread_local HHOOK shiftMouseHook = nullptr;
thread_local TextService *shiftMouseOwner = nullptr;

LRESULT CALLBACK shiftMouseProc(int code, WPARAM wParam, LPARAM lParam) {
  if (code >= 0 && shiftMouseOwner) {
    switch (wParam) {
      case WM_LBUTTONDOWN:
      case WM_RBUTTONDOWN:
      case WM_MBUTTONDOWN:
      case WM_XBUTTONDOWN:
      case WM_NCLBUTTONDOWN:
      case WM_NCRBUTTONDOWN:
      case WM_NCMBUTTONDOWN:
      case WM_NCXBUTTONDOWN:
      case WM_MOUSEWHEEL:
      case WM_MOUSEHWHEEL:
        shiftMouseOwner->cancelPendingShift();
        break;
    }
  }
  return CallNextHookEx(shiftMouseHook, code, wParam, lParam);
}

bool notReady(const std::string &icon) { return icon.ends_with("-wait") || icon.ends_with("-off"); }

bool isLatinIcon(const std::string &icon) {
  return icon == "en" || icon.ends_with("-a") || icon.ends_with("-caps");
}

bool samePreedit(const Preedit &a, const Preedit &b) {
  return a.cursor == b.cursor &&
         std::equal(a.segments.begin(), a.segments.end(), b.segments.begin(), b.segments.end(),
                    [](const Segment &x, const Segment &y) {
                      return x.text == y.text && x.underline == y.underline && x.highlight == y.highlight;
                    });
}

// A compartment of the thread manager or of a context, for the caller to release; nullptr when there is none.
ITfCompartment *compartment(IUnknown *owner, REFGUID guid) {
  ITfCompartmentMgr *mgr = nullptr;
  ITfCompartment *c = nullptr;
  if (owner && SUCCEEDED(owner->QueryInterface(IID_ITfCompartmentMgr, reinterpret_cast<void **>(&mgr)))) {
    mgr->GetCompartment(guid, &c);
    mgr->Release();
  }
  return c;
}

// Its value; fallback while nothing set it.
long compartmentValue(IUnknown *owner, REFGUID guid, long fallback) {
  ITfCompartment *c = compartment(owner, guid);
  if (!c) return fallback;
  VARIANT v;
  VariantInit(&v);
  const long value = c->GetValue(&v) == S_OK && v.vt == VT_I4 ? v.lVal : fallback;
  VariantClear(&v);
  c->Release();
  return value;
}

// The server next to this DLL, or one folder up from the 32-bit one in x86\.
std::filesystem::path serverPath() {
  wchar_t p[MAX_PATH];
  GetModuleFileNameW(dllInstance, p, MAX_PATH);
  const auto dir = std::filesystem::path(p).parent_path();
  const auto here = dir / L"sebtype-server.exe";
  return std::filesystem::exists(here) ? here : dir.parent_path() / L"sebtype-server.exe";
}

}  // namespace

TextService::TextService() { ++dllRefs; }

TextService::~TextService() {
  disarmShiftHook();
  --dllRefs;
}

void TextService::armShiftHook() {
  if (shiftMouseOwner == this && shiftMouseHook) return;
  if (shiftMouseHook) {
    UnhookWindowsHookEx(shiftMouseHook);
    shiftMouseHook = nullptr;
    shiftMouseOwner = nullptr;
  }
  shiftMouseOwner = this;
  shiftMouseHook = SetWindowsHookExW(WH_MOUSE, shiftMouseProc, nullptr, GetCurrentThreadId());
  if (!shiftMouseHook) shiftMouseOwner = nullptr;
}

void TextService::disarmShiftHook() {
  if (shiftMouseOwner != this) return;
  if (shiftMouseHook) {
    UnhookWindowsHookEx(shiftMouseHook);
    shiftMouseHook = nullptr;
  }
  shiftMouseOwner = nullptr;
}

STDMETHODIMP TextService::QueryInterface(REFIID riid, void **out) {
  if (riid == IID_IUnknown || riid == IID_ITfTextInputProcessor || riid == IID_ITfTextInputProcessorEx)
    *out = static_cast<ITfTextInputProcessorEx *>(this);
  else if (riid == IID_ITfThreadMgrEventSink)
    *out = static_cast<ITfThreadMgrEventSink *>(this);
  else if (riid == IID_ITfKeyEventSink)
    *out = static_cast<ITfKeyEventSink *>(this);
  else if (riid == IID_ITfCompositionSink)
    *out = static_cast<ITfCompositionSink *>(this);
  else if (riid == IID_ITfDisplayAttributeProvider)
    *out = static_cast<ITfDisplayAttributeProvider *>(this);
  else if (riid == IID_ITfInputProcessorProfileActivationSink)
    *out = static_cast<ITfInputProcessorProfileActivationSink *>(this);
  else if (riid == IID_ITfCompartmentEventSink)
    *out = static_cast<ITfCompartmentEventSink *>(this);
  else {
    *out = nullptr;
    return E_NOINTERFACE;
  }
  AddRef();
  return S_OK;
}

STDMETHODIMP_(ULONG) TextService::AddRef() { return ++refs_; }

STDMETHODIMP_(ULONG) TextService::Release() {
  const long n = --refs_;
  if (!n) delete this;
  return n;
}

// --- Activation ---

STDMETHODIMP TextService::Activate(ITfThreadMgr *threadMgr, TfClientId clientId) {
  return ActivateEx(threadMgr, clientId, 0);
}

STDMETHODIMP TextService::ActivateEx(ITfThreadMgr *threadMgr, TfClientId clientId, DWORD) {
  threadMgr_ = threadMgr;
  threadMgr_->AddRef();
  clientId_ = clientId;
  leaving_ = false;
  foreground_ = true;
  shiftFocus_ = nullptr;
  shiftInterrupted_ = false;

  ITfSource *source = nullptr;
  if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfSource, reinterpret_cast<void **>(&source)))) {
    source->AdviseSink(IID_ITfThreadMgrEventSink, static_cast<ITfThreadMgrEventSink *>(this), &threadMgrCookie_);
    source->AdviseSink(IID_ITfInputProcessorProfileActivationSink,
                       static_cast<ITfInputProcessorProfileActivationSink *>(this), &activationCookie_);
    source->Release();
  }
  ITfKeystrokeMgr *keys = nullptr;
  if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfKeystrokeMgr, reinterpret_cast<void **>(&keys)))) {
    keys->AdviseKeyEventSink(clientId_, static_cast<ITfKeyEventSink *>(this), TRUE);
    keys->Release();
  }
  ITfCategoryMgr *categories = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_CategoryMgr, nullptr, CLSCTX_INPROC_SERVER, IID_ITfCategoryMgr,
                                 reinterpret_cast<void **>(&categories)))) {
    categories->RegisterGUID(kAttrInput, &attrInput_);
    categories->RegisterGUID(kAttrTarget, &attrTarget_);
    categories->Release();
  }
  window_ = std::make_unique<CandidateWindow>(*this);
  button_ = new LangBarButton(*this);
  ITfLangBarItemMgr *items = nullptr;
  if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfLangBarItemMgr, reinterpret_cast<void **>(&items)))) {
    items->AddItem(button_);
    items->Release();
  }
  setOpen();
  if (ITfCompartment *open = compartment(threadMgr_, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)) {
    ITfSource *openSource = nullptr;
    if (SUCCEEDED(open->QueryInterface(IID_ITfSource, reinterpret_cast<void **>(&openSource)))) {
      openSource->AdviseSink(IID_ITfCompartmentEventSink, static_cast<ITfCompartmentEventSink *>(this), &openCookie_);
      openSource->Release();
    }
    open->Release();
  }

  // The profile Windows activated us with: 中文 or 日本語.
  bool initialized = false;
  ITfInputProcessorProfileMgr *profiles = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&profiles)))) {
    TF_INPUTPROCESSORPROFILE p{};
    if (SUCCEEDED(profiles->GetActiveProfile(GUID_TFCAT_TIP_KEYBOARD, &p)) && p.clsid == kClsid) {
      setLanguage(p.guidProfile);
      initialized = true;
    }
    profiles->Release();
  }
  if (!initialized) {
    const WORD layoutLang = PRIMARYLANGID(LOWORD(reinterpret_cast<UINT_PTR>(GetKeyboardLayout(0))));
    setLanguage(layoutLang == LANG_JAPANESE ? kProfileJa : kProfileZh);
  }
  ITfDocumentMgr *focused = nullptr;
  if (SUCCEEDED(threadMgr_->GetFocus(&focused)) && focused) {
    focus(focused);
    focused->Release();
  }
  return S_OK;
}

STDMETHODIMP TextService::Deactivate() {
  leaving_ = true;
  foreground_ = true;
  disarmShiftHook();
  shiftFocus_ = nullptr;
  shiftInterrupted_ = false;
  forgetHeld();
  if (composition_ && context_) {
    editSession(context_, clientId_, [this](TfEditCookie ec) { return endComposition(ec, context_); });
  }
  if (context_) {
    if (send({.op = Op::FocusOut, .lang = lang_})) reply_.commit.clear();  // dropped (#301), never typed in later
    context_->Release();
    context_ = nullptr;
  }
  stopWatching();
  stopRefreshing();
  window_.reset();
  endReplay();
  held_.clear();
  settling_ = rejected_ = false;
  if (replayWindow_) DestroyWindow(std::exchange(replayWindow_, nullptr));
  if (button_) {
    ITfLangBarItemMgr *items = nullptr;
    if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfLangBarItemMgr, reinterpret_cast<void **>(&items)))) {
      items->RemoveItem(button_);
      items->Release();
    }
    button_->Release();
    button_ = nullptr;
  }
  ITfKeystrokeMgr *keys = nullptr;
  if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfKeystrokeMgr, reinterpret_cast<void **>(&keys)))) {
    keys->UnadviseKeyEventSink(clientId_);
    keys->Release();
  }
  if (ITfCompartment *open = compartment(threadMgr_, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)) {
    ITfSource *openSource = nullptr;
    if (SUCCEEDED(open->QueryInterface(IID_ITfSource, reinterpret_cast<void **>(&openSource)))) {
      openSource->UnadviseSink(openCookie_);
      openSource->Release();
    }
    open->Release();
  }
  openCookie_ = TF_INVALID_COOKIE;
  ITfSource *source = nullptr;
  if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfSource, reinterpret_cast<void **>(&source)))) {
    source->UnadviseSink(threadMgrCookie_);
    source->UnadviseSink(activationCookie_);
    source->Release();
  }
  threadMgrCookie_ = activationCookie_ = TF_INVALID_COOKIE;
  threadMgr_->Release();
  threadMgr_ = nullptr;
  clientId_ = TF_CLIENTID_NULL;
  return S_OK;
}

// Windows' "IME on": the input indicator shows the button's icon, not a crossed-out one. Also over a game's closed
// keyboard: with a language per window (#665) SebType comes active in a game only when the person picks it there.
void TextService::setOpen() {
  if (ITfCompartment *open = compartment(threadMgr_, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)) {
    VARIANT v;
    v.vt = VT_I4;
    v.lVal = 1;
    open->SetValue(clientId_, &v);
    open->Release();
  }
}

bool TextService::bypassed(ITfContext *context) {
  return !compartmentValue(threadMgr_, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, 1) ||
         (context && compartmentValue(context, GUID_COMPARTMENT_KEYBOARD_DISABLED, 0));
}

// What was being typed when keys start going to the app as typed goes, as the research on #665 and Mozc have it:
// the app closed the keyboard or disabled the field, so nothing is typed in for it. Not FocusOut, whose commit
// could be another app's word typed since; the server's Reset drops it only when it is this app's.
void TextService::dropComposition() {
  forgetHeld();
  rejected_ = false;
  if (std::exchange(settling_, false)) replay();  // its edit, asked for before, now draws nothing
  if (composition_ && context_) typeIn(L"");
  if (!reply_.preedit.empty() || !reply_.page.empty() || !reply_.aux.empty()) dropUndo();
  if (window_) window_->hide();
}

STDMETHODIMP TextService::OnChange(REFGUID guid) {
  if (!leaving_ && guid == GUID_COMPARTMENT_KEYBOARD_OPENCLOSE && threadMgr_ && bypassed(nullptr)) dropComposition();
  return S_OK;
}

// Switching to another keyboard drops what was being typed (the user's choice in #301). TSF can end the
// composition before Deactivate and before the next profile's notice (seen on TCSBackEnd), so the signs are
// our profile going inactive, Deactivate, or another keyboard already active (OnCompositionTerminated). Our
// other language comes active right after its notice, and the next reply clears the flag anyway.
STDMETHODIMP TextService::OnActivated(DWORD profileType, LANGID, REFCLSID clsid, REFGUID, REFGUID profile, HKL,
                                      DWORD flags) {
  if (profileType != TF_PROFILETYPE_INPUTPROCESSOR || clsid != kClsid) return S_OK;
  leaving_ = !(flags & TF_IPSINK_FLAG_ACTIVE);
  if (!leaving_) {
    // Windows keeps KEYBOARD_OPENCLOSE per language and starts 日本語 (0411) closed: switching 中文 → 日本語
    // reuses this text service (OnActivated, not ActivateEx), so open it on the confirmed profile switch (#723).
    setOpen();
    setLanguage(profile);
  }
  return S_OK;
}

void TextService::setLanguage(REFGUID profile) {
  const Lang lang = profile == kProfileJa ? Lang::Japanese : Lang::Chinese;
  const bool switched = lang != lang_;
  if (switched) {
    warned_ = false;  // the popup says it for each language
    forgetHeld();
    rejected_ = false;
    if (std::exchange(settling_, false)) replay();  // its edit, asked for before, now draws nothing
  }
  lang_ = lang;
  Request q{Op::Language};
  q.lang = lang;
  q.key.mods = (GetKeyState(VK_CAPITAL) & 1) ? mod::Lock : 0;
  const std::string unsent = std::exchange(reply_.commit, {});  // an edit's that hasn't run: it goes in first
  if (!send(q)) {  // no server: the button shows the language, unavailable
    reply_ = {};
    reply_.lang = lang;
    reply_.icon = notReadyIcon(lang, Readiness::Unavailable);
  }
  reply_.commit.insert(0, unsent);
  // Between 中 and 日 what was being typed goes in as on focus loss (#301): the core's switch commits it,
  // and it replaces the composition. Switching to another input method comes as Deactivate instead, which drops it.
  if (switched && context_) typeIn(utf16(std::exchange(reply_.commit, {})));
  if (window_) window_->hide();
  if (button_) button_->update();
  watchReadiness();  // a switch to 中文 while Rime deploys is grey until it is done, with no key typed
}

// Whether one of SebType's profiles is still the thread's keyboard (not while another is being activated).
bool TextService::active() {
  bool ours = true;
  ITfInputProcessorProfileMgr *profiles = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&profiles)))) {
    TF_INPUTPROCESSORPROFILE p{};
    if (SUCCEEDED(profiles->GetActiveProfile(GUID_TFCAT_TIP_KEYBOARD, &p))) ours = p.clsid == kClsid;
    profiles->Release();
  }
  return ours;
}

// The language of the thread's keyboard layout, which Windows switches with the profile. ActivateEx can read
// the thread's previous SebType profile as the active one, and the activation notice for the new one can
// come before our sink is there (#190): keys then went to the other language.
void TextService::followLayout() {
  const WORD lang = PRIMARYLANGID(LOWORD(reinterpret_cast<UINT_PTR>(GetKeyboardLayout(0))));
  if (lang == LANG_JAPANESE && lang_ != Lang::Japanese) setLanguage(kProfileJa);
  if (lang == LANG_CHINESE && lang_ != Lang::Chinese) setLanguage(kProfileZh);
}

// --- Focus ---

STDMETHODIMP TextService::OnSetFocus(ITfDocumentMgr *focused, ITfDocumentMgr *) {
  focus(focused);
  return S_OK;
}

// The thread's keyboard focus: only the app in front watches whether its language is ready again.
// Alt+Tabbing back to an app whose focused ITfDocumentMgr did not change fires OnSetFocus(TRUE) without
// ITfThreadMgrEventSink::OnSetFocus, so notify the server to reset temporary Shift-English and refresh the icon (#778).
STDMETHODIMP TextService::OnSetFocus(BOOL foreground) {
  if (foreground) {
    const bool returning = !std::exchange(foreground_, true);
    if (returning && context_ && !composition_ && reply_.commit.empty()) {
      Request q{Op::FocusIn};
      q.lang = lang_;
      const Field f = field(context_, &q.before, &q.hasBefore);
      q.learning = f == Field::Text;
      q.key.mods = (GetKeyState(VK_CAPITAL) & 1) ? mod::Lock : 0;
      send(q);
      if (button_) button_->update();
    }
    watchReadiness();
  } else {
    foreground_ = false;
    disarmShiftHook();
    shiftFocus_ = nullptr;
    shiftInterrupted_ = true;
    stopWatching(), stopRefreshing(), dropHeld();
  }
  return S_OK;
}

void TextService::focus(ITfDocumentMgr *focused) {
  // What was being typed goes into the field it was typed in (#277), as Microsoft's IMEs and Mozc do: the
  // core gives it on FocusOut (pinyin as its letters, Japanese as converted), and it replaces the composition.
  disarmShiftHook();
  shiftFocus_ = nullptr;
  shiftInterrupted_ = true;
  forgetHeld();
  if (context_) {
    // A server that doesn't answer, or another app typed since: what showed, with what a settling edit that hasn't
    // run yet would commit.
    const std::string unsent = std::exchange(reply_.commit, {});
    const Preedit shown = reply_.preedit;
    const bool answered = send({.op = Op::FocusOut, .lang = lang_});
    std::wstring typed = utf16(leftInField(answered, reply_, unsent, shown));
    reply_.commit.clear();  // typed in here, once
    if (leaving_) typed.clear();
    typeIn(typed);
    context_->Release();
    context_ = nullptr;
  }
  if (window_) window_->hide();
  field_ = Field::Unknown;
  // Keys held or being replayed were the field's that had them: not to be typed into another.
  held_.clear();
  replayed_.clear();
  settling_ = rejected_ = false;
  listWaiting_ = false;
  stopWatching();
  stopRefreshing();
  if (focused && SUCCEEDED(focused->GetTop(&context_)) && context_) {
    foreground_ = true;
    Request q{Op::FocusIn};
    q.lang = lang_;
    const Field f = field(context_, &q.before, &q.hasBefore);
    q.learning = f == Field::Text;
    q.key.mods = (GetKeyState(VK_CAPITAL) & 1) ? mod::Lock : 0;
    send(q);
    watchReadiness();
  }
  if (button_) button_->update();
}

// IS_PRIVATE is what browsers set in private windows: Chromium's (Chrome, Edge) for incognito and guest
// windows and for password fields, Firefox's for private windows, beside the field's own scopes. Asked at
// focus, so the core knows before the first key; when the app can't answer then, asked again at each key.
// The app's text store gives it as an attribute, which TSF has as an app property, not a TSF property.
TextService::Field TextService::field(ITfContext *context, std::string *beforeOut, bool *hasBeforeOut) {
  if (beforeOut) beforeOut->clear();
  if (hasBeforeOut) *hasBeforeOut = false;
  if (field_ != Field::Unknown) {
    if (field_ != Field::Password && beforeOut && hasBeforeOut) {
      *hasBeforeOut = textBefore(context, kMaxSurroundingUnits, *beforeOut);
    }
    return field_;
  }
  Field found = Field::Text;
  ITfReadOnlyProperty *prop = nullptr;
  const bool hasProp = SUCCEEDED(context->GetAppProperty(kPropInputScope, &prop)) && prop != nullptr;
  if (!hasProp && !(beforeOut && hasBeforeOut)) return field_ = found;
  std::wstring beforeW;
  bool readBeforeOk = false;
  const HRESULT read = editSession(
      context, clientId_,
      [&](TfEditCookie ec) {
        TF_SELECTION sel{};
        ULONG n = 0;
        if (FAILED(context->GetSelection(ec, TF_DEFAULT_SELECTION, 1, &sel, &n)) || !n || !sel.range) return S_OK;
        if (prop) {
          VARIANT v;
          VariantInit(&v);
          if (SUCCEEDED(prop->GetValue(ec, sel.range, &v)) && v.vt == VT_UNKNOWN && v.punkVal) {
            ITfInputScope *scope = nullptr;
            if (SUCCEEDED(v.punkVal->QueryInterface(kIidInputScope, reinterpret_cast<void **>(&scope)))) {
              InputScope *scopes = nullptr;
              UINT count = 0;
              if (SUCCEEDED(scope->GetInputScopes(&scopes, &count))) {
                for (UINT i = 0; i < count; ++i) {
                  if (scopes[i] == IS_PASSWORD) found = Field::Password;
                  else if (scopes[i] == IS_PRIVATE && found == Field::Text) found = Field::Private;
                }
                CoTaskMemFree(scopes);
              }
              scope->Release();
            }
          }
          VariantClear(&v);
        }
        // Never read surrounding text in password fields (#815).
        if (found != Field::Password && beforeOut && hasBeforeOut) {
          readBeforeOk = readSurroundingBefore(ec, sel.range, kMaxSurroundingUnits, beforeW);
        }
        sel.range->Release();
        return S_OK;
      },
      /*sync=*/true, TF_ES_READ);
  if (prop) prop->Release();
  if (SUCCEEDED(read) || !hasProp) field_ = found;
  if (SUCCEEDED(read) && readBeforeOk && found != Field::Password && beforeOut && hasBeforeOut) {
    *beforeOut = utf8(beforeW);
    *hasBeforeOut = true;
  }
  return found;
}

// --- Keys ---

bool TextService::key(WPARAM wParam, LPARAM lParam, bool release, Key &out) {
  const UINT vk = static_cast<UINT>(wParam), scan = (lParam >> 16) & 0xff;
  const bool extended = (lParam >> 24) & 1;
  const bool repeat = !release && ((lParam >> 30) & 1);
  if (vk == VK_PROCESSKEY || vk == VK_PACKET) return false;
  // Ignore OS auto-repeat on Caps Lock and Shift so holding them never toggles Caps Lock repeatedly
  // or refreshes Core's Shift-tap timestamp past kShiftTap (#778).
  if (repeat && (vk == VK_CAPITAL || vk == VK_SHIFT || vk == VK_LSHIFT || vk == VK_RSHIFT)) return false;
  BYTE state[256];
  if (!GetKeyboardState(state)) return false;
  uint32_t mods = 0;
  if (state[VK_SHIFT] & 0x80) mods |= mod::Shift;
  if (state[VK_CONTROL] & 0x80) mods |= mod::Ctrl;
  if (state[VK_MENU] & 0x80) mods |= mod::Alt;
  // Keys with Win held are Windows' own shortcuts: Win+Space switches the input method itself, and the
  // core's own Win+Space switch would switch a second time. Mark Shift interrupted so Shift+Win+... never
  // triggers a Shift tap when Win is released before Shift (#778).
  if ((state[VK_LWIN] | state[VK_RWIN]) & 0x80) {
    disarmShiftHook();
    shiftInterrupted_ = true;
    return false;
  }
  if (state[VK_CAPITAL] & 1) mods |= mod::Lock;
  // Invert non-chord VK_CAPITAL key-downs to report the state before this press, as X11 says it
  // (Core ignores Ctrl/Alt+CapsLock chords regardless).
  if (vk == VK_CAPITAL && !release && !(mods & (mod::Ctrl | mod::Alt))) mods ^= mod::Lock;

  uint32_t sym = special(vk, extended, scan);
  // Windows' Japanese keyboard layer hands Alt+` to the text service as the Kanji key (Hankaku/Zenkaku,
  // or its VK_DBE_ forms 0xf3/0xf4), as Mozc's keyevent_handler notes; SebType's Alt+` is the grave key.
  if (!sym && (mods & mod::Alt) && (vk == VK_KANJI || vk == 0xf3 || vk == 0xf4)) sym = '`';
  if (!sym) {
    // The character the layout gives with Shift and Caps Lock, without Ctrl and Alt: Ctrl+Shift+F is F.
    state[VK_CONTROL] = state[VK_LCONTROL] = state[VK_RCONTROL] = 0;
    state[VK_MENU] = state[VK_LMENU] = state[VK_RMENU] = 0;
    wchar_t ch[4];
    // 0x4: leaves the keyboard state (dead keys) alone.
    if (ToUnicodeEx(vk, scan, state, ch, 4, 0x4, GetKeyboardLayout(0)) != 1) {
      if (!release) {
        disarmShiftHook();
        shiftInterrupted_ = true;
      }
      return false;
    }
    sym = ch[0] < 0x100 ? ch[0] : 0x01000000 | ch[0];
  }
  if (const uint32_t own = ownMod(sym)) mods = release ? mods | own : mods & ~own;
  if (sym == 0xffe1 || sym == 0xffe2) {
    if (!release) {
      shiftInterrupted_ = false;
      shiftFocus_ = GetFocus();
      if (anyMouseOrWinHeld(state) || (mods & (mod::Ctrl | mod::Alt | mod::Super))) {
        disarmShiftHook();
        mods |= mod::NoTap;
      } else {
        armShiftHook();
      }
    } else {
      disarmShiftHook();
      const bool disqualified =
          anyMouseOrWinHeld(state) || shiftInterrupted_ || (shiftFocus_ && GetFocus() != shiftFocus_);
      shiftInterrupted_ = false;
      shiftFocus_ = nullptr;
      if (disqualified) mods |= mod::NoTap;
    }
  } else if (!release) {
    disarmShiftHook();
  }
  out = {sym, mods, release};
  return true;
}

// The character the key types in the app, as TranslateMessage gives it (keypad digits and operators too),
// or 0.
wchar_t TextService::typedChar(WPARAM wParam, LPARAM lParam) {
  BYTE state[256];
  wchar_t ch[4];
  if (!GetKeyboardState(state)) return 0;
  const int n = ToUnicodeEx(static_cast<UINT>(wParam), (lParam >> 16) & 0xff, state, ch, 4, 0x4, GetKeyboardLayout(0));
  return n == 1 && ch[0] >= 0x20 && ch[0] != 0x7f ? ch[0] : 0;
}

void TextService::dropUndo() {
  reply_.preedit = {};
  reply_.page = {};
  reply_.aux.clear();
  Reply dropped;
  server.call(Request{Op::Reset}, dropped);
}

bool TextService::send(const Request &request) { return send(request, reply_); }

bool TextService::send(const Request &request, Reply &out) {
  if (server.call(request, out)) {
    warned_ = false;
    return true;
  }
  const DWORD error = GetLastError();
  if (error == ERROR_TIMEOUT) return false;  // a server that hangs: the key goes to the app as typed
  // An app UAC elevated (Setup, an admin console) starts none: the server would be elevated too, and out of
  // reach of the person's other apps. It uses the one they start.
  static const bool elevated = [] {
    HANDLE token = nullptr;
    TOKEN_ELEVATION_TYPE type = TokenElevationTypeDefault;
    DWORD n = 0;
    if (OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token)) {
      GetTokenInformation(token, TokenElevationType, &type, sizeof(type), &n);
      CloseHandle(token);
    }
    return type == TokenElevationTypeFull;
  }();
  if (elevated) return false;
  // No server: start it (Windows' Run key starts it at logon; this is for after it stopped), then wait a
  // little for its pipe. Not again for a while, so a server that can't start doesn't slow every key.
  const DWORD now = GetTickCount();
  if (serverStarted_ && now - serverStarted_ < 10000) return false;
  // SebType is being uninstalled (the uninstaller's mark): its files are about to go.
  if (GetFileAttributesW((serverPath().parent_path() / L"uninstalling").c_str()) != INVALID_FILE_ATTRIBUTES)
    return false;
  serverStarted_ = now;
  STARTUPINFOW si{sizeof(si)};
  PROCESS_INFORMATION pi{};
  // Why, in its server.log line: the call's error (2: no pipe).
  std::wstring cmd = L"\"" + serverPath().wstring() + L"\" /error:" + std::to_wstring(error);
  if (!CreateProcessW(nullptr, cmd.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW | DETACHED_PROCESS, nullptr,
                      nullptr, &si, &pi))
    return false;
  CloseHandle(pi.hThread);
  // Until it answers, for at most 3 s; one that ends (it crashed, or another one runs) or hangs ends the wait.
  bool up = false;
  for (int i = 0; i < 60 && !up; ++i) {
    const bool ended = WaitForSingleObject(pi.hProcess, 50) == WAIT_OBJECT_0;
    up = server.call(request, out);
    if (ended || (!up && GetLastError() == ERROR_TIMEOUT)) break;
  }
  CloseHandle(pi.hProcess);
  if (up) warned_ = false;
  return up;
}

bool TextService::unavailable(ITfContext *context, const Key &k, WPARAM wParam, LPARAM lParam) {
  const wchar_t ch = k.release || (k.mods & (mod::Ctrl | mod::Alt)) ? 0 : typedChar(wParam, lParam);
  const bool typed = ch || (!k.release && k.sym < 0xff00 && !(k.mods & (mod::Ctrl | mod::Alt)));
  const std::string icon = notReadyIcon(lang_, Readiness::Unavailable);
  // What was being typed goes in once, as it showed: the keys that follow go to the app as typed, after it,
  // and no reply the server owed (its Reset drops that typing) can change it later.
  const bool settling = composition_ || !reply_.preedit.empty() || !reply_.page.empty() || !reply_.aux.empty();
  if (settling) {
    settling_ = true;
    for (const Segment &seg : reply_.preedit.segments) reply_.commit += seg.text;
    // The key's character goes in after it, in the same edit: given to the app, it could land before the
    // commit when the app grants the edit's lock later.
    if (ch) reply_.commit += utf8(std::wstring(1, ch));
    reply_.preedit = {};
    reply_.page = {};
    reply_.aux.clear();
  }
  if (!settling && reply_.icon == icon && (!typed || warned_)) return false;
  reply_.lang = lang_;
  reply_.icon = icon;
  if (typed && !std::exchange(warned_, true)) {
    const LANGID ui = PRIMARYLANGID(GetUserDefaultUILanguage());
    reply_.notice = notReadyNotice(lang_, Readiness::Unavailable,
                                   ui == LANG_CHINESE ? Lang::Chinese : ui == LANG_JAPANESE ? Lang::Japanese : Lang::English);
  }
  // Any other key (Enter, Backspace, a shortcut, AltGr's characters) goes to the app once that edit is done:
  // given to it now, it could act before the commit too. Modifiers stay the app's.
  const bool held = settling && !k.release && !ch && !(k.sym >= 0xffe1 && k.sym <= 0xffee);
  if (held) hold(wParam, lParam, false);
  if (settling) settleOwn_ = false;  // the server is gone: the keys behind it are the app's
  apply(context);
  return settling && !k.release && (ch || held);
}

void TextService::watchReadiness() {
  if (poll_ || !notReady(reply_.icon)) return;
  if (watching && watching != this) watching->stopWatching();
  watching = this;
  poll_ = SetTimer(nullptr, 0, 1000, [](HWND, UINT, UINT_PTR, DWORD) {
    if (watching) watching->pollReadiness();
  });
}

// Asks only for the icon: the apps share the server's core, and another app's composition or language is
// not this one's to change. Never starts a server (an idle app would wait for it), a key does.
void TextService::pollReadiness() {
  Request q{Op::Ready};
  q.lang = lang_;
  Reply r;
  if (!server.call(q, r)) return;
  warned_ = false;
  reply_.icon = r.icon;
  if (button_) button_->update();
  if (!notReady(r.icon)) stopWatching();
}

void TextService::stopWatching() {
  if (poll_) KillTimer(nullptr, poll_);
  poll_ = 0;
  if (watching == this) watching = nullptr;
}

// 16 ms: a frame. The model's list takes about 5 to 20 ms on a PC (#495); each ask is one call to the server.
void TextService::watchUpdates() {
  if (!reply_.updating) return stopRefreshing();
  refreshUntil_ = GetTickCount() + 2000;
  if (refresh_) return;
  if (refreshing && refreshing != this) refreshing->stopRefreshing();
  refreshing = this;
  refresh_ = SetTimer(nullptr, 0, 16, [](HWND, UINT, UINT_PTR, DWORD) {
    if (refreshing) refreshing->refresh();
  });
}

// Never starts a server, and changes nothing when another app has typed since (the server says so).
void TextService::refresh() {
  Request q{Op::Refresh};
  q.lang = lang_;
  Reply r;
  const DWORD until = refreshUntil_;
  if (settling_ || !context_) return stopRefreshing();
  if (static_cast<LONG>(GetTickCount() - until) >= 0) {
    showWaited();
    return stopRefreshing();
  }
  // A key's edit runs when the app lets it (TF_ES_ASYNCDONTCARE) and takes its commit from reply_ then: until it
  // has, this tick waits, as replacing reply_ would drop the commit.
  if (!reply_.commit.empty()) return;
  if (!server.call(q, r)) {
    showWaited();
    return stopRefreshing();
  }
  if (r.pending) {  // the server was busy: the next tick asks again
    if (listWaiting_ && GetTickCount() - listWaitSince_ >= static_cast<DWORD>(kListWait.count())) showWaited();
    return;
  }
  if (!r.refreshed) return stopRefreshing();
  // Only the list came (日本語's suggestions after each key, #674): the window shows it, and the app's text, as it
  // is, isn't written again.
  const bool listOnly = composition_ && window_ && r.commit.empty() && !r.deleteBefore && r.notice.empty() &&
                        samePreedit(r.preedit, reply_.preedit);
  reply_ = std::move(r);
  if (listOnly) {
    if (!windowWaits(false)) window_->show(reply_, !inlinePreedit(), caret_);
    if (button_) button_->update();
    watchReadiness();
    watchUpdates();
  } else {
    apply(context_);
  }
  refreshUntil_ = until;  // two seconds from the key, not from each ask
}

bool TextService::windowWaits(bool commits) {
  const DWORD now = GetTickCount();
  if (reply_.listComing && !commits && reply_.notice.empty()) {
    if (!listWaiting_) {
      listWaiting_ = true;
      listWaitSince_ = now;
    }
    if (now - listWaitSince_ < static_cast<DWORD>(kListWait.count())) return true;
  }
  listWaiting_ = false;
  return false;
}

void TextService::showWaited() {
  if (!listWaiting_) return;
  listWaiting_ = false;
  if (window_) window_->show(reply_, !inlinePreedit(), caret_);
}

void TextService::stopRefreshing() {
  if (refresh_) KillTimer(nullptr, refresh_);
  refresh_ = 0;
  if (refreshing == this) refreshing = nullptr;
}

void TextService::apply(ITfContext *context) {
  // 日本語's undo (#376) edits now or not at all: later, the app's text or this reply may have changed. Where the
  // app can't grant the edit at once, its commit stays and its conversion goes.
  const int deleting = std::exchange(reply_.deleteBefore, 0);
  const std::wstring commit = deleting > 0 ? undone(deleting) : std::wstring{};
  if (deleting > 0 && commit.empty()) dropUndo();
  // A settling edit the app refused (a field read-only for a moment) is asked for again at the next key:
  // dropping it would let the server's next reply replace what it commits.
  // Keys acting on the list wait for this drawing while something is typed (DrawQueue, #662).
  if (context && (composition_ || !reply_.page.empty())) drawQueue_.ask(GetTickCount());
  const uint32_t generation = drawGen_;
  if (context && FAILED(editSession(
                     context, clientId_,
                     [this, context, commit, generation](TfEditCookie ec) {
                       // Run late, after a focus change or a language switch: reply_ is another field's by now, and
                       // what it settled is theirs (forgetHeld's callers).
                       if (generation != drawGen_) return S_OK;
                       HRESULT hr = update(ec, context, commit);
                       // Drawing can call into the app, which can move the focus meanwhile.
                       if (generation != drawGen_) return hr;
                       // The keys that waited for this drawing go now, and what they bring is drawn here: from one
                       // the server declined, the rest wait for this commit (settling_).
                       if (sendHeld()) {
                         const int deleting = std::exchange(reply_.deleteBefore, 0);
                         const std::wstring undo = deleting > 0 ? undone(deleting) : std::wstring{};
                         if (deleting > 0 && undo.empty()) dropUndo();
                         hr = update(ec, context, undo);
                         if (generation != drawGen_) return hr;
                         if (button_) button_->update();
                         watchReadiness();
                         watchUpdates();
                       }
                       rejected_ = false;
                       if (std::exchange(settling_, false)) replay();
                       return hr;
                     },
                     !commit.empty()))) {
    drawQueue_.pending = false;  // no drawing to wait for: the timer or the next key sends what waited
    rejected_ = settling_;
    if (!commit.empty()) dropUndo();
  }
  if (!context) {
    reply_.commit.clear();
    reply_.notice.clear();
  }
  if (button_) button_->update();
  watchReadiness();
  watchUpdates();
}

bool TextService::sendHeld() {
  auto keys = drawQueue_.drawn();
  stopDrawTimer();
  if (keys.empty()) return false;
  std::string commit = std::exchange(reply_.commit, {});
  int deleting = std::exchange(reply_.deleteBefore, 0);
  size_t i = 0;
  bool answered = true;
  for (; i < keys.size(); ++i) {
    Request q = keys[i].first;
    // A list the window waited for in vain shows before a key picks from it, as for a key typed now.
    if (DrawQueue<Held>::actsOnList(q.key) && listWaiting_ && !boxWait()) showWaited();
    if (!(answered = send(q))) break;
    commit += std::exchange(reply_.commit, {});
    if (reply_.deleteBefore) deleting = std::exchange(reply_.deleteBefore, 0);
    if (!reply_.taken && !q.key.release) break;
  }
  if (i < keys.size()) {
    // The server stopped answering: what showed goes in first, as unavailable() has it.
    if (!answered) {
      for (const Segment &seg : reply_.preedit.segments) commit += seg.text;
      reply_.preedit = {};
      reply_.page = {};
      reply_.aux.clear();
      reply_.icon = notReadyIcon(lang_, Readiness::Unavailable);
    }
    // The rest wait behind this edit's commit, as behind a settling edit: the key the server declined goes to the
    // app, and the keys after it, or all of them when it didn't answer, come back to SebType, which takes each as
    // typed then (never a letter to the app while composing).
    for (size_t j = i; j < keys.size(); ++j) {
      if (keys[j].first.key.release) continue;  // replayed with its key-down
      Held h = keys[j].second;
      h.own = !answered || j > i;
      if (held_.empty()) heldFor_ = GetFocus();
      held_.push_back(h);
    }
    settling_ = settleOwn_ = true;
  }
  reply_.commit = std::move(commit);
  reply_.deleteBefore = deleting;
  return true;
}

// The keys' own field, not the one focused now: a focus change drops them anyway (forgetHeld).
void TextService::releaseHeld() {
  ITfContext *context = drawContext_;
  if (!context) return stopDrawTimer();
  context->AddRef();  // sendHeld's stopDrawTimer lets go of drawContext_
  if (sendHeld()) apply(context);
  context->Release();
}

void TextService::forgetHeld() {
  ++drawGen_;
  dropHeld();
}

void TextService::dropHeld() {
  drawQueue_ = {};
  stopDrawTimer();
}

void TextService::stopDrawTimer() {
  if (drawTimer_) KillTimer(nullptr, drawTimer_);
  drawTimer_ = 0;
  if (drawWaiting == this) drawWaiting = nullptr;
  if (drawContext_) std::exchange(drawContext_, nullptr)->Release();
}

TextService::Held TextService::heldKey(WPARAM wParam, LPARAM lParam) {
  Held h{wParam, lParam, {}, false};
  GetKeyboardState(h.state);
  return h;
}

uint32_t TextService::boxWait() const {
  const DWORD waited = GetTickCount() - listWaitSince_, wait = static_cast<DWORD>(kListWait.count());
  return listWaiting_ && waited < wait ? wait - waited : 0;
}

void TextService::hold(WPARAM wParam, LPARAM lParam, bool own) {
  if (held_.empty()) heldFor_ = GetFocus();
  Held h = heldKey(wParam, lParam);
  h.own = own;
  held_.push_back(h);
}

// One key at a time, with its keyboard state, through this text service's own window: the next goes only
// once the app handled this one and the character TranslateMessage made of it, and only while the focus is
// where the keys were typed. Posted messages come before the keyboard's: nothing typed meanwhile gets between.
constexpr UINT kReplayNext = WM_APP, kReplayAfter = WM_APP + 1;

void TextService::replay() {
  if (!replayWindow_) {
    WNDCLASSEXW wc{sizeof(wc)};
    wc.lpfnWndProc = replayProc;
    wc.hInstance = dllInstance;
    wc.lpszClassName = L"SebType.Replay";
    RegisterClassExW(&wc);  // fails harmlessly when this DLL registered it already
    replayWindow_ = CreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, dllInstance, nullptr);
    SetWindowLongPtrW(replayWindow_, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this));
  }
  // Keys held during a replay were held as a replayed key of SebType's came (Held::own): they go before the rest.
  replayed_.insert(replayed_.begin(), held_.begin(), held_.end());
  held_.clear();
  if (replayWindow_ && !replayed_.empty() && !std::exchange(replaying_, true)) {
    GetKeyboardState(realState_);
    PostMessageW(replayWindow_, kReplayNext, 0, 0);
  }
}

void TextService::endReplay() {
  replayOwn_ = false;
  if (std::exchange(replaying_, false)) {
    KillTimer(replayWindow_, 1);
    // The modifiers as they are now: the person may have let go of one meanwhile, and an app's modal loop
    // may have taken that key-up while a replayed key's state was set.
    for (const int vk : {VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_MENU, VK_LMENU,
                         VK_RMENU, VK_LWIN, VK_RWIN})
      realState_[vk] = (realState_[vk] & 1) | (GetAsyncKeyState(vk) < 0 ? 0x80 : 0);
    SetKeyboardState(realState_);
  }
  replayed_.clear();
}

LRESULT CALLBACK TextService::replayProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
  auto *self = reinterpret_cast<TextService *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
  if (!self || (msg != kReplayNext && msg != kReplayAfter && msg != WM_TIMER))
    return DefWindowProcW(hwnd, msg, wParam, lParam);
  // The key's WM_CHAR is posted as the app translates the key: this goes after it.
  if (msg == WM_TIMER)
    self->endReplay();  // a key the app hasn't finished with in a second: the person's keys are SebType's again
  else if (msg == kReplayAfter) PostMessageW(hwnd, kReplayNext, 0, 0);
  else if (self->replayed_.empty() || GetFocus() != self->heldFor_)
    self->endReplay();  // the rest is dropped: not typed into another field
  else {
    Held h = self->replayed_.front();
    self->replayed_.erase(self->replayed_.begin());
    SetTimer(hwnd, 1, 1000, nullptr);
    SetKeyboardState(h.state);
    // A key of SebType's (Held::own) goes through its key handling here, in the focused field: posted to the app,
    // a host that dispatches it without TSF's keystroke manager would type it as a letter. Only one SebType
    // declines goes to the app.
    if (h.own) {
      ITfContext *context = self->context_;
      if (!context) {  // no field to type in: the next key
        PostMessageW(hwnd, kReplayNext, 0, 0);
        return 0;
      }
      context->AddRef();
      const uint32_t generation = self->drawGen_;
      BOOL eaten = FALSE;
      self->replayOwn_ = true;
      self->keyEvent(context, h.wParam, h.lParam & ~0xc0000000, false, false, &eaten);
      self->replayOwn_ = false;
      // The key-down can call into the app, which can move the focus meanwhile: the rest are dropped then, as when
      // the focus moved between keys.
      const bool still = self->drawGen_ == generation && self->context_ == context && GetFocus() == self->heldFor_;
      if (still && eaten) {
        BOOL up = FALSE;
        self->replayOwn_ = true;
        self->keyEvent(context, h.wParam, h.lParam | 0xc0000000, true, false, &up);
        self->replayOwn_ = false;
      }
      context->Release();
      if (!still) {
        self->endReplay();
        return 0;
      }
      if (eaten) {  // taken: the next key
        PostMessageW(hwnd, kReplayNext, 0, 0);
        return 0;
      }
    }
    const bool sys = (h.state[VK_MENU] & 0x80) && !(h.state[VK_CONTROL] & 0x80);
    PostMessageW(self->heldFor_, sys ? WM_SYSKEYDOWN : WM_KEYDOWN, h.wParam, h.lParam & ~0xc0000000);
    PostMessageW(self->heldFor_, sys ? WM_SYSKEYUP : WM_KEYUP, h.wParam, h.lParam | 0xc0000000);
    PostMessageW(hwnd, kReplayAfter, 0, 0);
  }
  return 0;
}

// The core sees each key once: OnTestKeyDown asks it and keeps the answer for OnKeyDown, as Weasel did.
bool TextService::keyEvent(ITfContext *context, WPARAM wParam, LPARAM lParam, bool release, bool test,
                           BOOL *eaten) {
  *eaten = FALSE;
  if (!test && tested_.pending && tested_.wParam == wParam && tested_.release == release) {
    tested_.pending = false;
    *eaten = tested_.eaten;
    return true;
  }
  tested_.pending = false;
  if ((replaying_ && !replayOwn_) || !context) return true;
  if (bypassed(context)) {  // a field disabled while a word was typed in it: there's no event for it, only the key
    dropComposition();
    return true;
  }
  const Field f = field(context);
  if (f == Field::Password) return true;
  followLayout();
  Request q{Op::Key};
  q.lang = lang_;
  q.learning = f != Field::Private;
  if (!key(wParam, lParam, release, q.key)) return true;
  // Typing ends the popup after a switch at once (#449); a notice in this key's reply shows after it.
  if (typesText(q.key) && window_ && window_->noticing()) window_->hide();
  if (window_ && window_->hasExpandedKey()) {
    if (settling_ || listWaiting_ || !drawQueue_.keys.empty()) {
      if (!release && !isModifier(q.key.sym)) window_->collapse(/*clearSwallow=*/true);
    } else {
      const auto res = window_->handleExpandedKey(q.key);
      if (res.kind != ExpandedKeyResult::Kind::PassThrough) {
        if (res.kind == ExpandedKeyResult::Kind::FetchPage) {
          fetchExpanded(window_->expandedPageStart(), window_->expandedFetchCount());
        } else if (res.kind == ExpandedKeyResult::Kind::SelectGlobal) {
          window_->collapse();
          selectAt(res.globalIndex);
        } else if (res.kind == ExpandedKeyResult::Kind::Collapse) {
          window_->collapse();
          collapseExpanded(res.globalIndex);
        }
        *eaten = TRUE;
        if (test) tested_ = {wParam, release, true, true};
        return true;
      }
    }
  }
  if (q.key.sym == 0xff08 && (q.key.mods & mod::Ctrl) && !release && lang_ == Lang::Japanese) {
    if (!committed_.empty() &&
        textBefore(context, std::max<LONG>(kMaxSurroundingUnits, static_cast<LONG>(committed_.size())), q.before,
                   /*requireEmptySelection=*/true)) {
      q.hasBefore = true;
    }
  } else if (!composition_ && !release && !isModifier(q.key.sym) &&
             !(q.key.mods & (mod::Ctrl | mod::Alt | mod::Super)) &&
             (lang_ == Lang::Chinese || lang_ == Lang::Japanese) && !isLatinIcon(reply_.icon) &&
             !(lang_ == Lang::Chinese && (q.key.mods & mod::Lock))) {
    q.hasBefore = textBefore(context, kMaxSurroundingUnits, q.before);
  }
  // Behind a settling edit, every key waits its turn, whether or not the server answers again: its reply would
  // replace what the edit commits. Key-ups and modifiers are the app's.
  if (settling_) {
    if (release || (q.key.sym >= 0xffe1 && q.key.sym <= 0xffee)) return true;
    hold(wParam, lParam, settleOwn_);
    if (rejected_) apply(context);
    *eaten = TRUE;
    if (test) tested_ = {wParam, release, true, true};
    return true;
  }
  // While the window has yet to draw a key's reply, a key that acts on its list waits for it, and the keys after it
  // wait too (DrawQueue, #662); a modifier meanwhile is the app's.
  const DWORD now = GetTickCount();
  if (drawQueue_.holds(q, heldKey(wParam, lParam), now)) {
    if (!drawTimer_) {  // the keys go when the wait is over, even with no key after them
      drawWaiting = this;
      context->AddRef();
      drawContext_ = context;
      drawTimer_ = SetTimer(nullptr, 0, std::max<DWORD>(1, DrawQueue<Held>::kWait - (now - drawQueue_.since)),
                            [](HWND, UINT, UINT_PTR, DWORD) {
                              if (drawWaiting) drawWaiting->releaseHeld();
                            });
    }
    *eaten = TRUE;
    if (test) tested_ = {wParam, release, true, true};
    return true;
  }
  if (!drawQueue_.keys.empty() && DrawQueue<Held>::modifier(q.key)) return true;
  // The drawing never came: the keys that waited go first. From one the server didn't take on, they wait behind
  // what they commit, and this key-down after them; a key-up is the app's.
  std::string earlier;
  int earlierDelete = 0;
  if (sendHeld()) {
    if (settling_) {
      const bool held = !release && !DrawQueue<Held>::modifier(q.key);
      if (held) hold(wParam, lParam, true);
      apply(context);
      *eaten = held;
      if (test) tested_ = {wParam, release, held, true};
      return true;
    }
    earlier = std::exchange(reply_.commit, {}), earlierDelete = std::exchange(reply_.deleteBefore, 0);
  }
  // A list the window waited for in vain shows before a key picks from it (the refresh shows it at its next tick).
  if (DrawQueue<Held>::actsOnList(q.key) && listWaiting_ && !boxWait()) showWaited();
  const bool answered = send(q);
  reply_.commit.insert(0, earlier);
  if (!reply_.deleteBefore) reply_.deleteBefore = earlierDelete;
  if (!answered) {
    *eaten = unavailable(context, q.key, wParam, lParam);
    if (test) tested_ = {wParam, release, *eaten != FALSE, true};
    return true;
  }
  *eaten = reply_.taken;
  if (test) tested_ = {wParam, release, reply_.taken, true};
  apply(context);
  return true;
}

STDMETHODIMP TextService::OnTestKeyDown(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) {
  keyEvent(context, wParam, lParam, false, true, eaten);
  return S_OK;
}

STDMETHODIMP TextService::OnKeyDown(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) {
  keyEvent(context, wParam, lParam, false, false, eaten);
  return S_OK;
}

STDMETHODIMP TextService::OnTestKeyUp(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) {
  keyEvent(context, wParam, lParam, true, true, eaten);
  return S_OK;
}

STDMETHODIMP TextService::OnKeyUp(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) {
  keyEvent(context, wParam, lParam, true, false, eaten);
  return S_OK;
}

// --- The window's clicks and wheel, and the button's picks ---

// While the window waits for a key's list (windowWaits), it shows the last key's: a click there would pick from
// the server's new page, another word. It is ignored, as the wait lasts at most kListWait.
void TextService::select(int indexOnPage) {
  if (listWaiting_) return;
  Request q{Op::Select};
  q.index = indexOnPage;
  if (send(q)) apply(context_);
}

void TextService::selectAt(int globalIndex) {
  if (listWaiting_) return;
  Request q{Op::SelectAt};
  q.index = globalIndex;
  if (send(q)) apply(context_);
}

void TextService::page(bool next) {
  if (listWaiting_) return;
  Request q{Op::Page};
  q.next = next;
  if (send(q)) apply(context_);
}

void TextService::fetchExpanded(int offset, int count) {
  if (listWaiting_ || !window_) return;
  Request q{Op::Candidates};
  q.lang = lang_;
  q.index = offset;
  q.count = count > 0 ? count : kExpandedFetchCount;
  Reply r;
  if (server.call(q, r) && r.refreshed) {
    window_->showExpanded(r, !inlinePreedit(), caret_);
  } else {
    window_->collapse();
  }
}

void TextService::collapseExpanded(int globalCursor) {
  if (listWaiting_) return;
  Request q{globalCursor >= 0 ? Op::HighlightAt : Op::State};
  q.lang = lang_;
  q.index = globalCursor;
  if (send(q)) apply(context_);
}

void TextService::menu(int index) {
  followLayout();
  Request q{Op::Menu};
  q.lang = lang_;
  q.index = index;
  if (send(q)) apply(context_);
}

void TextService::refreshMenu() {
  followLayout();
  Request q{Op::State};
  q.lang = lang_;
  // Always receive into a temporary Reply and copy only tray metadata (lang/icon/menu) so an idle
  // menu refresh can never inherit another app's preedit, page, or commit (#872).
  Reply r;
  if (send(q, r)) {
    reply_.lang = r.lang;
    reply_.icon = r.icon;
    reply_.menu = std::move(r.menu);
    if (button_) button_->update();
  }
}

// A click on the button while the app closed the keyboard opens it again, as Microsoft's IMEs do.
void TextService::toggleLatin() {
  followLayout();
  if (!compartmentValue(threadMgr_, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, 1)) {
    setOpen();
    refreshMenu();
    if (button_) button_->update();
    return;
  }
  Request q{Op::Latin};
  q.lang = lang_;
  q.key.mods = (GetKeyState(VK_CAPITAL) & 1) ? mod::Lock : 0;
  if (send(q)) {
    apply(context_);
  } else {
    reply_.lang = lang_;
    reply_.icon = notReadyIcon(lang_, Readiness::Unavailable);
    if (button_) button_->update();
    watchReadiness();
  }
}

// --- The app ended the composition (a click elsewhere in the text, say): what was typed goes in where it
// was, as when focus moves away (#277). The app keeps the caret where it put it. ---

STDMETHODIMP TextService::OnCompositionTerminated(TfEditCookie ec, ITfComposition *composition) {
  if (composition == composition_) {
    dropHeld();  // they were for the list that showed
    const std::string unsent = std::exchange(reply_.commit, {});  // an edit's that hasn't run
    const Preedit shown = reply_.preedit;
    const bool answered = send({.op = Op::FocusOut, .lang = lang_});
    std::wstring typed = utf16(leftInField(answered, reply_, unsent, shown));
    reply_.commit.clear();  // typed in here, once
    if (!leaving_ && !active()) leaving_ = true;
    if (leaving_) typed.clear();  // the text goes, kana and all, for the next keyboard (#301)
    ITfRange *range = nullptr;
    if ((leaving_ || !typed.empty()) && SUCCEEDED(composition_->GetRange(&range))) {
      range->SetText(ec, 0, typed.c_str(), static_cast<LONG>(typed.size()));
      range->Release();
    }
    composition_->Release();
    composition_ = nullptr;
    if (window_) window_->hide();
  }
  return S_OK;
}

// --- Display attributes ---

STDMETHODIMP TextService::EnumDisplayAttributeInfo(IEnumTfDisplayAttributeInfo **out) {
  *out = new AttributeEnum();
  return S_OK;
}

STDMETHODIMP TextService::GetDisplayAttributeInfo(REFGUID guid, ITfDisplayAttributeInfo **out) {
  *out = guid == kAttrInput ? attributeInfo(0) : guid == kAttrTarget ? attributeInfo(1) : nullptr;
  return *out ? S_OK : E_INVALIDARG;
}

}  // namespace sebtype::win
