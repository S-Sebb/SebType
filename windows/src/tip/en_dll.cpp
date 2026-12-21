// SebType on Windows: standalone zero-overhead English passthrough text service (sebtype-en.dll, #846, #855).
// Hosting kClsidEn in its own DLL guarantees in-place upgrades can load English cleanly even in apps that still
// have an older sebtype.dll mapped, and publishing a lightweight GUID_LBI_INPUTMODE button lets Windows 11
// render the 1:1 DPI-matched English tray icon beside ENG without 32->16 downscale blur. Apache-2.0, SebType.
#include "guids.h"
#include "resource.h"

#include <ctfutb.h>
#include <olectl.h>
#include <ole2.h>

#include <atomic>
#include <cwchar>
#include <new>
#include <string>

namespace sebtype::win {
namespace {

HINSTANCE enDllInstance = nullptr;
std::atomic<long> enDllRefs{0};

constexpr DWORD kSinkCookie = 1;  // one sink at a time

// Lightweight GUID_LBI_INPUTMODE button for English: supplies a 1:1 taskbar-DPI HICON from IDI_EN with no
// popup menu, no key interception, and no server IPC (#855).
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
    info->dwStyle = TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_SHOWNINTRAY;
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
  STDMETHODIMP OnClick(TfLBIClick, POINT, const RECT *) override { return S_OK; }
  STDMETHODIMP InitMenu(ITfMenu *) override { return E_NOTIMPL; }
  STDMETHODIMP OnMenuSelect(UINT) override { return E_NOTIMPL; }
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
    button_ = new (std::nothrow) EnglishLangBarButton();
    if (!button_) {
      Deactivate();
      return E_OUTOFMEMORY;
    }
    ITfLangBarItemMgr *items = nullptr;
    if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfLangBarItemMgr, reinterpret_cast<void **>(&items)))) {
      items->AddItem(button_);
      items->Release();
    }
    return S_OK;
  }
  STDMETHODIMP Deactivate() override {
    if (button_) {
      if (threadMgr_) {
        ITfLangBarItemMgr *items = nullptr;
        if (SUCCEEDED(threadMgr_->QueryInterface(IID_ITfLangBarItemMgr, reinterpret_cast<void **>(&items)))) {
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
      return S_OK;
    }
    *out = nullptr;
    return E_NOINTERFACE;
  }
  STDMETHODIMP_(ULONG) AddRef() override { return 2; }  // static
  STDMETHODIMP_(ULONG) Release() override { return 1; }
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
};

EnglishFactory englishFactory;

const GUID *const kEnglishCategories[] = {
    &GUID_TFCAT_TIP_KEYBOARD,
    &GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    &GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    &GUID_TFCAT_TIPCAP_COMLESS,
};

std::wstring clsidKey(REFCLSID clsid) {
  wchar_t str[39];
  StringFromGUID2(clsid, str, 39);
  return std::wstring(L"CLSID\\") + str;
}

HRESULT registerClsid(REFCLSID clsid, const wchar_t *path) {
  HKEY key = nullptr;
  if (RegCreateKeyExW(HKEY_CLASSES_ROOT, (clsidKey(clsid) + L"\\InprocServer32").c_str(), 0, nullptr, 0, KEY_WRITE,
                      nullptr, &key, nullptr) != ERROR_SUCCESS)
    return E_FAIL;
  RegSetValueExW(key, nullptr, 0, REG_SZ, reinterpret_cast<const BYTE *>(path),
                 static_cast<DWORD>((wcslen(path) + 1) * sizeof(wchar_t)));
  static const wchar_t kApartment[] = L"Apartment";
  RegSetValueExW(key, L"ThreadingModel", 0, REG_SZ, reinterpret_cast<const BYTE *>(kApartment), sizeof(kApartment));
  RegCloseKey(key);
  return S_OK;
}

// Removes any IconFile/IconIndex left by v0.6.3 so Windows 11 renders our crisp 1:1 GUID_LBI_INPUTMODE icon
// instead of downscaling a static 32x32 profile icon to 16x16 (#855).
void clearProfileIcon(REFCLSID clsid, LANGID lang, REFGUID profile) {
  wchar_t clsidStr[39], profileStr[39], langHex[16];
  if (!StringFromGUID2(clsid, clsidStr, 39) || !StringFromGUID2(profile, profileStr, 39)) return;
  swprintf_s(langHex, L"0x%08X", static_cast<unsigned>(lang));
  const std::wstring subkey = std::wstring(L"SOFTWARE\\Microsoft\\CTF\\TIP\\") + clsidStr +
                              L"\\LanguageProfile\\" + langHex + L"\\" + profileStr;
  HKEY key = nullptr;
  if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.c_str(), 0, KEY_SET_VALUE | KEY_WOW64_64KEY, &key) == ERROR_SUCCESS) {
    RegDeleteValueW(key, L"IconFile");
    RegDeleteValueW(key, L"IconIndex");
    RegCloseKey(key);
  }
}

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

  ITfCategoryMgr *categories = nullptr;
  hr = CoCreateInstance(CLSID_TF_CategoryMgr, nullptr, CLSCTX_INPROC_SERVER, IID_ITfCategoryMgr,
                        reinterpret_cast<void **>(&categories));
  if (FAILED(hr)) return hr;
  for (const GUID *c : kEnglishCategories) categories->RegisterCategory(kClsidEn, *c, kClsidEn);
  categories->Release();
  return S_OK;
}

HRESULT unregisterServer() {
  ITfInputProcessorProfileMgr *profiles = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&profiles)))) {
    profiles->UnregisterProfile(kClsidEn, kLangEn, kProfileEn, 0);
    profiles->Release();
  }
  ITfCategoryMgr *categories = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_CategoryMgr, nullptr, CLSCTX_INPROC_SERVER, IID_ITfCategoryMgr,
                                 reinterpret_cast<void **>(&categories)))) {
    for (const GUID *c : kEnglishCategories) categories->UnregisterCategory(kClsidEn, *c, kClsidEn);
    categories->Release();
  }
  ITfInputProcessorProfiles *tip = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfiles, reinterpret_cast<void **>(&tip)))) {
    tip->Unregister(kClsidEn);
    tip->Release();
  }
  RegDeleteTreeW(HKEY_CLASSES_ROOT, clsidKey(kClsidEn).c_str());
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
