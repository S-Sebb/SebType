// SebType on Windows: the input indicator's button. Apache-2.0, SebType.
#include "langbar.h"

#include "resource.h"
#include "tray_util.h"

#include <olectl.h>

#include <string_view>

namespace sebtype::win {
namespace {

constexpr DWORD kCookie = 1;  // one sink at a time

int iconId(std::string_view name, Lang lang) {
  if (name == "zh-a") return IDI_ZH_A;
  if (name == "zh-caps") return IDI_ZH_CAPS;
  if (name == "hira") return IDI_HIRA;
  if (name == "kata") return IDI_KATA;
  if (name == "ja-a") return IDI_JA_A;
  if (name == "ja-caps") return IDI_JA_CAPS;
  if (name == "zh-wait") return IDI_ZH_WAIT;
  if (name == "zh-off") return IDI_ZH_OFF;
  if (name == "hira-wait") return IDI_HIRA_WAIT;
  if (name == "hira-off") return IDI_HIRA_OFF;
  if (name == "zh") return IDI_ZH;
  return lang == Lang::Japanese ? IDI_HIRA : IDI_ZH;
}

}  // namespace

Lang LangBarButton::effectiveLang() const {
  const Lang rLang = service_.reply().lang;
  return rLang == Lang::English ? service_.lang() : rLang;
}

STDMETHODIMP LangBarButton::QueryInterface(REFIID riid, void **out) {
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

STDMETHODIMP_(ULONG) LangBarButton::Release() {
  const long n = --refs_;
  if (!n) delete this;
  return n;
}

STDMETHODIMP LangBarButton::GetInfo(TF_LANGBARITEMINFO *info) {
  if (!info) return E_INVALIDARG;
  info->clsidService = kClsid;
  info->guidItem = kLbiInputMode;
  info->dwStyle = TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_BTN_MENU | TF_LBI_STYLE_SHOWNINTRAY;
  info->ulSort = 0;
  wcsncpy_s(info->szDescription, modeLabel(effectiveLang(), service_.reply().icon).c_str(), _TRUNCATE);
  return S_OK;
}

STDMETHODIMP LangBarButton::GetStatus(DWORD *status) {
  if (!status) return E_INVALIDARG;
  *status = 0;
  return S_OK;
}

STDMETHODIMP LangBarButton::GetTooltipString(BSTR *out) {
  if (!out) return E_INVALIDARG;
  *out = SysAllocString(modeLabel(effectiveLang(), service_.reply().icon).c_str());
  return *out ? S_OK : E_OUTOFMEMORY;
}

STDMETHODIMP LangBarButton::GetText(BSTR *out) { return GetTooltipString(out); }

STDMETHODIMP LangBarButton::OnClick(TfLBIClick click, POINT pt, const RECT *) {
  if (click == TF_LBI_CLK_LEFT) {
    AddRef();
    service_.AddRef();
    if (service_.isActivated()) service_.toggleLatin();
    service_.Release();
    Release();
  }
  if (click == TF_LBI_CLK_RIGHT) popup(pt);
  return S_OK;
}

void LangBarButton::handleCommand(UINT id) {
  if (id == kMenuIdOpenConfigurator) {
    launchConfigurator(dllInstance);
  } else if (id >= kMenuIdSwitchBase) {
    service_.menu(static_cast<int>(id - kMenuIdSwitchBase));
  }
}

// A right-click on Windows' input indicator comes here, and the text service shows the menu itself (as
// Mozc's did): the same items as InitMenu, the language bar's way, following Win32 KB135788 (#872).
// Holds COM references across the modal TrackPopupMenuEx loop in case TSF deactivates the service mid-popup.
void LangBarButton::popup(POINT pt) {
  AddRef();
  service_.AddRef();
  if (service_.isActivated()) {
    service_.refreshMenu();
    const auto entries = buildLangBarMenu(service_.reply().menu, canLaunchConfigurator());
    const UINT id = showTrayPopupMenu(dllInstance, pt, entries, kMenuIdOpenConfigurator);
    if (id && (id == kMenuIdOpenConfigurator || service_.isActivated())) handleCommand(id);
  }
  service_.Release();
  Release();
}

// The core's menu without its language list, which Windows shows itself: the language's switch plus
// Open SebType Configurator (when allowed for the host process).
STDMETHODIMP LangBarButton::InitMenu(ITfMenu *menu) {
  if (!menu) return E_INVALIDARG;
  service_.refreshMenu();
  populateTfMenu(menu, buildLangBarMenu(service_.reply().menu, canLaunchConfigurator()));
  return S_OK;
}

STDMETHODIMP LangBarButton::OnMenuSelect(UINT id) {
  AddRef();
  service_.AddRef();
  if (id == kMenuIdOpenConfigurator || service_.isActivated()) handleCommand(id);
  service_.Release();
  Release();
  return S_OK;
}

// At the taskbar's DPI, where it is drawn: a DPI-unaware app's SM_CXSMICON is 16 at any scaling, and the taskbar
// stretched that icon (blurry at 150 %, #275).
STDMETHODIMP LangBarButton::GetIcon(HICON *out) {
  if (!out) return E_INVALIDARG;
  const DPI_AWARENESS_CONTEXT old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  const HWND taskbar = FindWindowW(L"Shell_TrayWnd", nullptr);
  const int size = GetSystemMetricsForDpi(SM_CXSMICON, taskbar ? GetDpiForWindow(taskbar) : GetDpiForSystem());
  if (old) SetThreadDpiAwarenessContext(old);
  *out = static_cast<HICON>(LoadImageW(dllInstance, MAKEINTRESOURCEW(iconId(service_.reply().icon, effectiveLang())),
                                       IMAGE_ICON, size, size, LR_DEFAULTCOLOR));
  return *out ? S_OK : E_FAIL;
}

STDMETHODIMP LangBarButton::AdviseSink(REFIID riid, IUnknown *sink, DWORD *cookie) {
  if (!sink || !cookie) return E_INVALIDARG;
  if (riid != IID_ITfLangBarItemSink) return CONNECT_E_CANNOTCONNECT;
  if (sink_) return CONNECT_E_ADVISELIMIT;
  if (FAILED(sink->QueryInterface(IID_ITfLangBarItemSink, reinterpret_cast<void **>(&sink_)))) {
    sink_ = nullptr;
    return E_NOINTERFACE;
  }
  *cookie = kCookie;
  return S_OK;
}

STDMETHODIMP LangBarButton::UnadviseSink(DWORD cookie) {
  if (cookie != kCookie || !sink_) return CONNECT_E_NOCONNECTION;
  sink_->Release();
  sink_ = nullptr;
  return S_OK;
}

void LangBarButton::update() {
  if (sink_) sink_->OnUpdate(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP);
}

}  // namespace sebtype::win
