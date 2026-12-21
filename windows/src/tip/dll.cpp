// SebType on Windows: the text service's DLL, its COM class and registration as Windows' 中文 and 日本語
// input methods (Decisions #2, #92: short names, no "SebType"). English (kClsidEn) lives in its own
// lightweight sebtype-en.dll (#855). Apache-2.0, SebType.
#include "reg_util.h"
#include "resource.h"
#include "tip.h"

#include <cwchar>
#include <iterator>
#include <new>

namespace sebtype::win {

HINSTANCE dllInstance = nullptr;
std::atomic<long> dllRefs{0};

namespace {

class Factory final : public IClassFactory {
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
    ++dllRefs;
    return static_cast<ULONG>(++refs_);
  }
  STDMETHODIMP_(ULONG) Release() override {
    --dllRefs;
    return static_cast<ULONG>(--refs_);
  }
  STDMETHODIMP CreateInstance(IUnknown *outer, REFIID riid, void **out) override {
    if (!out) return E_INVALIDARG;
    *out = nullptr;
    if (outer) return CLASS_E_NOAGGREGATION;
    auto *service = new (std::nothrow) TextService();
    if (!service) return E_OUTOFMEMORY;
    const HRESULT hr = service->QueryInterface(riid, out);
    service->Release();
    return hr;
  }
  STDMETHODIMP LockServer(BOOL lock) override {
    lock ? ++dllRefs : --dllRefs;
    return S_OK;
  }

 private:
  std::atomic<long> refs_{0};
};

Factory factory;

// What Windows needs to offer the service: a keyboard text service that works in Store apps, shows its
// button in the taskbar's input indicator, and marks its composition's underlines.
const GUID *const kCategories[] = {
    &GUID_TFCAT_TIP_KEYBOARD,
    &GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    &GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    &GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    &GUID_TFCAT_TIPCAP_COMLESS,
};

struct Profile {
  LANGID lang;
  const GUID *guid;
  const wchar_t *name;
};
// Static profile icons are omitted so Windows 11 renders LangBarButton's dynamic GUID_LBI_INPUTMODE icon
// cleanly without duplicating it (#845).
const Profile kProfiles[] = {
    {kLangZh, &kProfileZh, L"中文"},
    {kLangJa, &kProfileJa, L"日本語"},
};

HRESULT registerServer() {
  wchar_t path[MAX_PATH];
  const DWORD len = GetModuleFileNameW(dllInstance, path, MAX_PATH);
  if (len == 0 || len >= MAX_PATH) return E_FAIL;
  HRESULT hr = registerClsid(kClsid, path);
  if (FAILED(hr)) return hr;

  ITfInputProcessorProfileMgr *profiles = nullptr;
  hr = CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                        IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&profiles));
  if (FAILED(hr)) return hr;
  for (const Profile &p : kProfiles) {
    // dwPreferredLayout must be 0 per msctf.h; bEnabledByDefault=TRUE is required so Windows does not
    // disable the profile whenever the user's language list changes (#65).
    hr = profiles->RegisterProfile(kClsid, p.lang, *p.guid, p.name, static_cast<ULONG>(wcslen(p.name)),
                                   L"", 0, 0, nullptr, 0, TRUE, 0);
    if (FAILED(hr)) break;
    clearProfileIcon(kClsid, p.lang, *p.guid);
  }
  profiles->Release();
  if (FAILED(hr)) return hr;

  return registerCategories(kClsid, kCategories, std::size(kCategories));
}

HRESULT unregisterServer() {
  ITfInputProcessorProfileMgr *profiles = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfileMgr, reinterpret_cast<void **>(&profiles)))) {
    for (const Profile &p : kProfiles) profiles->UnregisterProfile(kClsid, p.lang, *p.guid, 0);
    profiles->Release();
  }
  unregisterCategories(kClsid, kCategories, std::size(kCategories));
  // The two above leave their emptied keys; this removes the text service's whole key, as Mozc and Weasel do.
  ITfInputProcessorProfiles *tip = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_InputProcessorProfiles, nullptr, CLSCTX_INPROC_SERVER,
                                 IID_ITfInputProcessorProfiles, reinterpret_cast<void **>(&tip)))) {
    tip->Unregister(kClsid);
    tip->Release();
  }
  const std::wstring key = clsidKey(kClsid);
  if (!key.empty()) RegDeleteTreeW(HKEY_CLASSES_ROOT, key.c_str());
  return S_OK;
}

}  // namespace
}  // namespace sebtype::win

using namespace sebtype::win;

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID) {
  if (reason == DLL_PROCESS_ATTACH) {
    dllInstance = instance;
    DisableThreadLibraryCalls(instance);
  } else if (reason == DLL_PROCESS_DETACH) {
    UnregisterClassW(kWindowClass, instance);  // a reloaded DLL registers it with its own code
  }
  return TRUE;
}

STDAPI DllGetClassObject(REFCLSID clsid, REFIID riid, void **out) {
  if (clsid == kClsid) return factory.QueryInterface(riid, out);
  if (out) *out = nullptr;
  return CLASS_E_CLASSNOTAVAILABLE;
}

STDAPI DllCanUnloadNow() { return dllRefs == 0 ? S_OK : S_FALSE; }

STDAPI DllRegisterServer() {
  const HRESULT hr = registerServer();
  if (FAILED(hr)) unregisterServer();
  return hr;
}

STDAPI DllUnregisterServer() { return unregisterServer(); }
