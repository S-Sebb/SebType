// SebType on Windows: standalone zero-overhead English passthrough text service (sebtype-en.dll, #846, #855).
// Hosting kClsidEn in its own DLL guarantees in-place upgrades can load English cleanly even in apps that still
// have an older sebtype.dll mapped, and publishing a lightweight GUID_LBI_INPUTMODE button lets Windows 11
// render the 1:1 DPI-matched English tray icon beside ENG without 32->16 downscale blur. Apache-2.0, SebType.
#include "guids.h"
#include "reg_util.h"
#include "resource.h"
#include "tray_util.h"

#include <ctfutb.h>
#include <olectl.h>
#include <ole2.h>

#include <atomic>
#include <cwchar>
#include <iterator>
#include <new>

namespace sebtype::win {
namespace {

HINSTANCE enDllInstance = nullptr;
std::atomic<long> enDllRefs{0};

constexpr DWORD kSinkCookie = 1;  // one sink at a time

void queryEnabledSebTypeProfiles(bool &hasZh, bool &hasJa) {
  hasZh = hasJa = false;
  ITfInputProcessorProfileMgr *mgr = nullptr;
  if (FAILED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                              IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&mgr))) ||
      !mgr) {
    return;
  }
  IEnumTfInputProcessorProfiles *en = nullptr;
  if (SUCCEEDED(mgr->EnumProfiles(0, &en)) && en) {
    TF_INPUTPROCESSORPROFILE p{};
    ULONG fetched = 0;
    while (en->Next(1, &p, &fetched) == S_OK && fetched == 1) {
      if (p.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR && p.clsid == kClsid &&
          (p.dwFlags & TF_IPP_FLAG_ENABLED) != 0) {
        if (p.langid == kLangZh && p.guidProfile == kProfileZh) hasZh = true;
        if (p.langid == kLangJa && p.guidProfile == kProfileJa) hasJa = true;
      }
    }
    en->Release();
  }
  mgr->Release();
}

// Switches the active thread's input language and activates the target SebType profile. Uses
// ITfInputProcessorProfiles::ChangeCurrentLanguage + ActivateLanguageProfile first so cross-language
// switches from English (0x0409) to Chinese (0x0804) / Japanese (0x0411) take effect immediately
// (unlike TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE, which defers across input languages), with a
// TF_IPPMF_FORPROCESS fallback if needed (#872).
bool activateSebTypeProfile(LANGID langid, REFGUID profile) {
  ITfInputProcessorProfiles *profiles = nullptr;
  if (FAILED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                              IID_ITfInputProcessorProfiles, reinterpret_cast<void **>(&profiles))) ||
      !profiles) {
    return false;
  }
  HRESULT hr = profiles->ChangeCurrentLanguage(langid);
  if (SUCCEEDED(hr)) {
    hr = profiles->ActivateLanguageProfile(kClsid, langid, profile);
  }
  if (FAILED(hr)) {
    ITfInputProcessorProfileMgr *mgr = nullptr;
    if (SUCCEEDED(profiles->QueryInterface(IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&mgr))) &&
        mgr) {
      hr = mgr->ActivateProfile(TF_PROFILETYPE_INPUTPROCESSOR, langid, kClsid, profile, nullptr,
                                TF_IPPMF_FORPROCESS);
      mgr->Release();
    }
  }
  profiles->Release();
  return SUCCEEDED(hr);
}

// Lightweight GUID_LBI_INPUTMODE button for English: supplies a 1:1 taskbar-DPI HICON from IDI_EN with no
// key interception and no server IPC (#855), and offers quick language switching + Configurator on click (#872).
class EnglishLangBarButton final : public ITfLangBarItemButton, public ITfSource {
 public:
  EnglishLangBarButton() { ++enDllRefs; }
  ~EnglishLangBarButton() {
    if (sink_) sink_->Release();
    --enDllRefs;
  }

  // IUnknown
  STDMETHODIMP QueryInterface(REFIID riid, void **out) override {
    if (!out) return E_INVALIDARG;
    if (riid == IID_IUnknown || riid == IID_ITfLangBarItem || riid == IID_ITfLangBarItemButton) {
      *out = static_cast<ITfLangBarItemButton *>(this);
    } else if (riid == IID_ITfSource) {
      *out = static_cast<ITfSource *>(this);
    } else {
      *out = nullptr;
      return E_NOINTERFACE;
    }
    AddRef();
    return S_OK;
  }
  STDMETHODIMP_(ULONG) AddRef() override { return ++refs_; }
  STDMETHODIMP_(ULONG) Release() override {
    const long n = --refs_;
    if (!n) delete this;
    return n;
  }

  // ITfLangBarItem
  STDMETHODIMP GetInfo(TF_LANGBARITEMINFO *info) override {
    if (!info) return E_INVALIDARG;
    info->clsidService = kClsidEn;
    info->guidItem = kLbiInputMode;
    info->dwStyle = TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_BTN_MENU | TF_LBI_STYLE_SHOWNINTRAY;
    info->ulSort = 0;
    wcsncpy_s(info->szDescription, L"English", _TRUNCATE);
    return S_OK;
  }
  STDMETHODIMP GetStatus(DWORD *status) override {
    if (!status) return E_INVALIDARG;
    *status = 0;
    return S_OK;
  }
  STDMETHODIMP Show(BOOL) override { return E_NOTIMPL; }
  STDMETHODIMP GetTooltipString(BSTR *out) override {
    if (!out) return E_INVALIDARG;
    *out = SysAllocString(L"English");
    return *out ? S_OK : E_OUTOFMEMORY;
  }

  // ITfLangBarItemButton
  STDMETHODIMP OnClick(TfLBIClick click, POINT pt, const RECT *) override {
    if (click == TF_LBI_CLK_LEFT || click == TF_LBI_CLK_RIGHT) {
      AddRef();
      const UINT id = showTrayPopupMenu(enDllInstance, pt, menuEntries(), kMenuIdOpenConfigurator);
      if (id) handleCommand(id);
      Release();
    }
    return S_OK;
  }
  STDMETHODIMP InitMenu(ITfMenu *menu) override {
    if (!menu) return E_INVALIDARG;
    populateTfMenu(menu, menuEntries());
    return S_OK;
  }
  STDMETHODIMP OnMenuSelect(UINT id) override {
    handleCommand(id);
    return S_OK;
  }
  STDMETHODIMP GetIcon(HICON *out) override {
    if (!out) return E_INVALIDARG;
    const DPI_AWARENESS_CONTEXT old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    const HWND taskbar = FindWindowW(L"Shell_TrayWnd", nullptr);
    const int size = GetSystemMetricsForDpi(SM_CXSMICON, taskbar ? GetDpiForWindow(taskbar) : GetDpiForSystem());
    if (old) SetThreadDpiAwarenessContext(old);
    *out = static_cast<HICON>(
        LoadImageW(enDllInstance, MAKEINTRESOURCEW(IDI_EN), IMAGE_ICON, size, size, LR_DEFAULTCOLOR));
    return *out ? S_OK : E_FAIL;
  }
  STDMETHODIMP GetText(BSTR *out) override { return GetTooltipString(out); }

  // ITfSource
  STDMETHODIMP AdviseSink(REFIID riid, IUnknown *sink, DWORD *cookie) override {
    if (!sink || !cookie) return E_INVALIDARG;
    if (riid != IID_ITfLangBarItemSink) return CONNECT_E_CANNOTCONNECT;
    if (sink_) return CONNECT_E_ADVISELIMIT;
    if (FAILED(sink->QueryInterface(IID_ITfLangBarItemSink, reinterpret_cast<void **>(&sink_)))) {
      sink_ = nullptr;
      return E_NOINTERFACE;
    }
    *cookie = kSinkCookie;
    return S_OK;
  }
  STDMETHODIMP UnadviseSink(DWORD cookie) override {
    if (cookie != kSinkCookie || !sink_) return CONNECT_E_NOCONNECTION;
    sink_->Release();
    sink_ = nullptr;
    return S_OK;
  }

 private:
  static std::vector<TrayMenuEntry> menuEntries() {
    bool hasZh = false, hasJa = false;
    queryEnabledSebTypeProfiles(hasZh, hasJa);
    return buildEnglishTrayMenu(hasZh, hasJa, canLaunchConfigurator());
  }
  static void handleCommand(UINT id) {
    if (id == kMenuIdSwitchChinese) {
      activateSebTypeProfile(kLangZh, kProfileZh);
    } else if (id == kMenuIdSwitchJapanese) {
      activateSebTypeProfile(kLangJa, kProfileJa);
    } else if (id == kMenuIdOpenConfigurator) {
      launchConfigurator(enDllInstance);
    }
  }

  std::atomic<long> refs_{1};
  ITfLangBarItemSink *sink_ = nullptr;
};

// Zero-overhead English passthrough text service (#846, #855): publishes only EnglishLangBarButton while
// advising no key event sink, creating no compositions/windows, and never calling sebtype-server.exe.
class EnglishService final : public ITfTextInputProcessorEx {
 public:
  EnglishService() { ++enDllRefs; }
  ~EnglishService() {
    Deactivate();
    --enDllRefs;
  }

  STDMETHODIMP QueryInterface(REFIID riid, void **out) override {
    if (!out) return E_INVALIDARG;
    if (riid == IID_IUnknown || riid == IID_ITfTextInputProcessor || riid == IID_ITfTextInputProcessorEx) {
      *out = static_cast<ITfTextInputProcessorEx *>(this);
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

  STDMETHODIMP Activate(ITfThreadMgr *threadMgr, TfClientId clientId) override {
    return ActivateEx(threadMgr, clientId, 0);
  }
  STDMETHODIMP ActivateEx(ITfThreadMgr *threadMgr, TfClientId, DWORD) override {
    if (!threadMgr) return E_INVALIDARG;
    if (threadMgr_ || button_) Deactivate();
    threadMgr_ = threadMgr;
    threadMgr_->AddRef();
    ITfLangBarItemMgr *items = nullptr;
    if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfLangBarItemMgr, reinterpret_cast<void **>(&items))) && items) {
      auto *btn = new (std::nothrow) EnglishLangBarButton();
      if (btn) {
        if (SUCCEEDED(items->AddItem(btn))) {
          button_ = btn;
        } else {
          btn->Release();
        }
      }
      items->Release();
    }
    return S_OK;
  }
  STDMETHODIMP Deactivate() override {
    if (button_) {
      if (threadMgr_) {
        ITfLangBarItemMgr *items = nullptr;
        if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfLangBarItemMgr, reinterpret_cast<void **>(&items))) && items) {
          items->RemoveItem(button_);
          items->Release();
        }
      }
      button_->Release();
      button_ = nullptr;
    }
    if (threadMgr_) {
      threadMgr_->Release();
      threadMgr_ = nullptr;
    }
    return S_OK;
  }

 private:
  std::atomic<long> refs_{1};
  ITfThreadMgr *threadMgr_ = nullptr;
  EnglishLangBarButton *button_ = nullptr;
};

class EnglishFactory final : public IClassFactory {
 public:
  STDMETHODIMP QueryInterface(REFIID riid, void **out) override {
    if (!out) return E_INVALIDARG;
    if (riid == IID_IUnknown || riid == IID_IClassFactory) {
      *out = this;
      AddRef();
      return S_OK;
    }
    *out = nullptr;
    return E_NOINTERFACE;
  }
  STDMETHODIMP_(ULONG) AddRef() override {
    ++enDllRefs;
    return static_cast<ULONG>(++refs_);
  }
  STDMETHODIMP_(ULONG) Release() override {
    --enDllRefs;
    return static_cast<ULONG>(--refs_);
  }
  STDMETHODIMP CreateInstance(IUnknown *outer, REFIID riid, void **out) override {
    if (!out) return E_INVALIDARG;
    *out = nullptr;
    if (outer) return CLASS_E_NOAGGREGATION;
    auto *service = new (std::nothrow) EnglishService();
    if (!service) return E_OUTOFMEMORY;
    const HRESULT hr = service->QueryInterface(riid, out);
    service->Release();
    return hr;
  }
  STDMETHODIMP LockServer(BOOL lock) override {
    lock ? ++enDllRefs : --enDllRefs;
    return S_OK;
  }

 private:
  std::atomic<long> refs_{0};
};

EnglishFactory englishFactory;

const GUID *const kEnglishCategories[] = {
    &GUID_TFCAT_TIP_KEYBOARD,
    &GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    &GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    &GUID_TFCAT_TIPCAP_COMLESS,
};

HRESULT registerServer() {
  wchar_t path[MAX_PATH];
  const DWORD len = GetModuleFileNameW(enDllInstance, path, MAX_PATH);
  if (len == 0 || len >= MAX_PATH) return E_FAIL;
  HRESULT hr = registerClsid(kClsidEn, path);
  if (FAILED(hr)) return hr;

  ITfInputProcessorProfileMgr *profiles = nullptr;
  hr = CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                        IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&profiles));
  if (FAILED(hr)) return hr;
  static const wchar_t kName[] = L"English";
  // icon=0 omits static IconFile/IconIndex; EnglishLangBarButton renders the crisp 1:1 icon beside ENG (#855).
  hr = profiles->RegisterProfile(kClsidEn, kLangEn, kProfileEn, kName, static_cast<ULONG>(wcslen(kName)),
                                 L"", 0, 0, nullptr, 0, TRUE, 0);
  profiles->Release();
  if (FAILED(hr)) return hr;
  clearProfileIcon(kClsidEn, kLangEn, kProfileEn);

  return registerCategories(kClsidEn, kEnglishCategories, std::size(kEnglishCategories));
}

HRESULT unregisterServer() {
  ITfInputProcessorProfileMgr *profiles = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&profiles)))) {
    profiles->UnregisterProfile(kClsidEn, kLangEn, kProfileEn, 0);
    profiles->Release();
  }
  unregisterCategories(kClsidEn, kEnglishCategories, std::size(kEnglishCategories));
  ITfInputProcessorProfiles *tip = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfiles, reinterpret_cast<void **>(&tip)))) {
    tip->Unregister(kClsidEn);
    tip->Release();
  }
  const std::wstring key = clsidKey(kClsidEn);
  if (!key.empty()) RegDeleteTreeW(HKEY_CLASSES_ROOT, key.c_str());
  return S_OK;
}

}  // namespace
}  // namespace sebtype::win

using namespace sebtype::win;

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID) {
  if (reason == DLL_PROCESS_ATTACH) {
    enDllInstance = instance;
    DisableThreadLibraryCalls(instance);
  }
  return TRUE;
}

STDAPI DllGetClassObject(REFCLSID clsid, REFIID riid, void **out) {
  if (clsid == kClsidEn) return englishFactory.QueryInterface(riid, out);
  if (out) *out = nullptr;
  return CLASS_E_CLASSNOTAVAILABLE;
}

STDAPI DllCanUnloadNow() { return enDllRefs == 0 ? S_OK : S_FALSE; }

STDAPI DllRegisterServer() {
  const HRESULT hr = registerServer();
  if (FAILED(hr)) unregisterServer();
  return hr;
}

STDAPI DllUnregisterServer() { return unregisterServer(); }
