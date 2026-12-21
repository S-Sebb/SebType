// SebType on Windows: shared COM/TSF registration helpers for sebtype.dll and sebtype-en.dll.
// Apache-2.0, SebType.
#pragma once

#include "guids.h"

#include <ole2.h>

#include <cwchar>
#include <string>

namespace sebtype::win {

inline std::wstring clsidKey(REFCLSID clsid) {
  wchar_t str[39];
  if (!StringFromGUID2(clsid, str, 39)) return {};
  return std::wstring(L"CLSID\\") + str;
}

inline HRESULT registerClsid(REFCLSID clsid, const wchar_t *path) {
  const std::wstring base = clsidKey(clsid);
  if (base.empty()) return E_FAIL;
  HKEY key = nullptr;
  LONG err = RegCreateKeyExW(HKEY_CLASSES_ROOT, (base + L"\\InprocServer32").c_str(), 0, nullptr, 0, KEY_WRITE,
                             nullptr, &key, nullptr);
  if (err != ERROR_SUCCESS) return HRESULT_FROM_WIN32(err);
  err = RegSetValueExW(key, nullptr, 0, REG_SZ, reinterpret_cast<const BYTE *>(path),
                       static_cast<DWORD>((wcslen(path) + 1) * sizeof(wchar_t)));
  if (err == ERROR_SUCCESS) {
    static const wchar_t kApartment[] = L"Apartment";
    err = RegSetValueExW(key, L"ThreadingModel", 0, REG_SZ, reinterpret_cast<const BYTE *>(kApartment),
                         sizeof(kApartment));
  }
  RegCloseKey(key);
  return err == ERROR_SUCCESS ? S_OK : HRESULT_FROM_WIN32(err);
}

// Removes any IconFile/IconIndex left by an older SebType install so Windows 11 renders our crisp 1:1
// GUID_LBI_INPUTMODE icon instead of duplicating or downscaling a static 32x32 profile icon (#845, #855).
inline void clearProfileIcon(REFCLSID clsid, LANGID lang, REFGUID profile) {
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

inline HRESULT registerCategories(REFCLSID clsid, const GUID *const *cats, size_t count) {
  ITfCategoryMgr *categories = nullptr;
  HRESULT hr = CoCreateInstance(CLSID_TF_CategoryMgr, nullptr, CLSCTX_INPROC_SERVER, IID_ITfCategoryMgr,
                                reinterpret_cast<void **>(&categories));
  if (FAILED(hr)) return hr;
  for (size_t i = 0; i < count; ++i) {
    hr = categories->RegisterCategory(clsid, *cats[i], clsid);
    if (FAILED(hr)) break;
  }
  categories->Release();
  return hr;
}

inline void unregisterCategories(REFCLSID clsid, const GUID *const *cats, size_t count) {
  ITfCategoryMgr *categories = nullptr;
  if (SUCCEEDED(CoCreateInstance(CLSID_TF_CategoryMgr, nullptr, CLSCTX_INPROC_SERVER, IID_ITfCategoryMgr,
                                 reinterpret_cast<void **>(&categories)))) {
    for (size_t i = 0; i < count; ++i) categories->UnregisterCategory(clsid, *cats[i], clsid);
    categories->Release();
  }
}

}  // namespace sebtype::win
