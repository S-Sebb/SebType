// SebType on Windows: the candidate window. Its sizes are Weasel's defaults (weasel.yaml's style); its colours
// are Windows' own (light or dark mode, the accent, high contrast) or SebType's Picnic scheme with the pig, as
// the Configurator set them for Weasel. The code is SebType's own. Apache-2.0, SebType.
#include "candidate_window.h"

#include "resource.h"

#include <sebtype/keycap.h>

#include <shellscalingapi.h>
#include <winreg.h>
#include <shlwapi.h>
#include <wincodec.h>

#include <algorithm>
#include <cmath>
#include <filesystem>

namespace sebtype::win {
namespace {

const wchar_t kFont[] = L"Microsoft YaHei";
constexpr UINT_PTR kNoticeTimer = 1;
constexpr UINT kNoticeMs = 1200;  // Weasel's show_notifications_time

// weasel.yaml's look, in pixels at 100 % (its layout: candidate_layout.cpp).
constexpr float kHilitePadding = 2, kRoundCorner = 4, kCornerRadius = 4, kBorder = 3;
// The page arrows' chevrons: their height in a text row, and their stroke in the font's size (#276).
constexpr float kChevronHeight = 0.5f, kChevronStroke = 0.12f;

template <class T>
void release(T *&p) {
  if (p) p->Release();
  p = nullptr;
}

// Windows' COLORREF is 0xBBGGRR; Direct2D's ColorF takes 0xRRGGBB.
constexpr UINT32 rgb(COLORREF bgr) { return ((bgr & 0xff) << 16) | (bgr & 0xff00) | ((bgr >> 16) & 0xff); }

// Windows' colour settings, read on each showing so a change of theme shows on the next word. The registry
// rather than WinRT's UISettings, which would need a WinRT apartment in every app the text service runs in.
SystemColors systemColors() {
  SystemColors c;
  HIGHCONTRASTW hc{sizeof(hc)};
  c.highContrast =
      SystemParametersInfoW(SPI_GETHIGHCONTRAST, sizeof(hc), &hc, 0) && (hc.dwFlags & HCF_HIGHCONTRASTON);
  c.window = rgb(GetSysColor(COLOR_WINDOW)), c.windowText = rgb(GetSysColor(COLOR_WINDOWTEXT));
  c.highlight = rgb(GetSysColor(COLOR_HIGHLIGHT)), c.highlightText = rgb(GetSysColor(COLOR_HIGHLIGHTTEXT));
  c.grayText = rgb(GetSysColor(COLOR_GRAYTEXT));
  DWORD light = 1, size = sizeof(light);
  RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
               L"AppsUseLightTheme", RRF_RT_REG_DWORD, nullptr, &light, &size);
  c.dark = light == 0;
  // The accent's shades, R G B A each: light 3, 2, 1, the accent, dark 1, 2, 3, and one unused. Windows 11's
  // default blue if it has none.
  BYTE shades[32];
  size = sizeof(shades);
  const bool read =
      RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent",
                   L"AccentPalette", RRF_RT_REG_BINARY, nullptr, shades, &size) == ERROR_SUCCESS &&
      size == sizeof(shades);
  auto shade = [&](int i) { return UINT32(shades[i * 4]) << 16 | UINT32(shades[i * 4 + 1]) << 8 | shades[i * 4 + 2]; };
  c.accentLight2 = read ? shade(1) : 0x4cc2ff;
  c.accentDark1 = read ? shade(4) : 0x0067c0;
  return c;
}

// sebtype.conf [Candidates], which the Configurator writes; Weasel's defaults otherwise: down, 14 pt, the
// system look.
struct Settings {
  bool vertical = true, picnic = false;
  int fontSize = 14;
};
std::wstring settingsFile() {
  wchar_t appData[MAX_PATH] = L"";
  GetEnvironmentVariableW(L"APPDATA", appData, MAX_PATH);
  return std::wstring(appData) + L"\\SebType\\sebtype.conf";
}
Settings readSettings() {
  const std::wstring file = settingsFile();
  Settings s;
  s.vertical = GetPrivateProfileIntW(L"Candidates", L"Vertical", 1, file.c_str()) != 0;
  s.picnic = GetPrivateProfileIntW(L"Candidates", L"Picnic", 0, file.c_str()) != 0;
  s.fontSize = std::clamp<int>(GetPrivateProfileIntW(L"Candidates", L"FontSize", 14, file.c_str()), 8, 72);
  return s;
}

// The window is per-monitor DPI aware whatever the app is: made, measured and placed in this context, in the
// screen's own pixels, so Windows never stretches it for a DPI-unaware app (blurry at 150 %, #275). Its own
// messages run in its context anyway.
struct ScreenPixels {
  DPI_AWARENESS_CONTEXT old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  ~ScreenPixels() {
    if (old) SetThreadDpiAwarenessContext(old);
  }
};

UINT dpiAt(const RECT &caret) {
  UINT dpiX = 96, dpiY = 96;
  GetDpiForMonitor(MonitorFromRect(&caret, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &dpiX, &dpiY);
  return dpiX;
}

// The work area of the caret's monitor, where the window has to stay.
RECT workArea(const RECT &caret) {
  MONITORINFO mi{sizeof(mi)};
  GetMonitorInfoW(MonitorFromRect(&caret, MONITOR_DEFAULTTONEAREST), &mi);
  return mi.rcWork;
}

}  // namespace

bool pinyinRowSetting() {
  return GetPrivateProfileIntW(L"Candidates", L"PinyinRow", 1, settingsFile().c_str()) != 0;
}

CandidateWindow::~CandidateWindow() {
  if (hwnd_) DestroyWindow(hwnd_);
  release(pig_);
  release(target_);
  release(round_);
  release(format_);
  release(dwrite_);
  release(d2d_);
}

bool CandidateWindow::create() {
  if (hwnd_) return true;
  WNDCLASSEXW wc{sizeof(wc)};
  wc.lpfnWndProc = proc;
  wc.hInstance = dllInstance;
  wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
  wc.lpszClassName = kWindowClass;
  RegisterClassExW(&wc);  // fails harmlessly when this DLL registered it already
  hwnd_ = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, kWindowClass, L"",
                          WS_POPUP, 0, 0, 0, 0, nullptr, nullptr, dllInstance, nullptr);
  if (!hwnd_) return false;
  SetWindowLongPtrW(hwnd_, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this));
  if (FAILED(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, &d2d_)) ||
      FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory),
                                 reinterpret_cast<IUnknown **>(&dwrite_))))
    return false;
  const auto props = D2D1::RenderTargetProperties(
      D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
      96, 96);  // so a unit is a pixel
  const auto round = D2D1::StrokeStyleProperties(D2D1_CAP_STYLE_ROUND, D2D1_CAP_STYLE_ROUND, D2D1_CAP_STYLE_ROUND);
  return SUCCEEDED(d2d_->CreateStrokeStyle(&round, nullptr, 0, &round_)) &&
         SUCCEEDED(d2d_->CreateDCRenderTarget(&props, &target_));
}

void CandidateWindow::loadStyle(UINT dpi) {
  const Settings s = readSettings();
  Style &st = style_;
  st.vertical = s.vertical;
  st.picnic = s.picnic;
  st.dpi = dpi;
  st.scale = dpi / 96.0f;
  st.fontPx = s.fontSize * 96.0f / 72.0f * st.scale;
  st.colors = s.picnic ? picnicPalette() : systemPalette(systemColors());
  if (format_ && formatPx_ != st.fontPx) release(format_);
  if (!format_ && SUCCEEDED(dwrite_->CreateTextFormat(kFont, nullptr, DWRITE_FONT_WEIGHT_NORMAL,
                                                      DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL,
                                                      st.fontPx, L"", &format_))) {
    format_->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    formatPx_ = st.fontPx;
  }
  styleLoaded_ = true;
}

IDWriteTextLayout *CandidateWindow::textLayout(const std::wstring &text, float maxWidth, bool ellipsis) {
  IDWriteTextLayout *layout = nullptr;
  if (format_ &&
      SUCCEEDED(dwrite_->CreateTextLayout(text.c_str(), static_cast<UINT32>(text.size()), format_, maxWidth, 1e5f,
                                          &layout)) &&
      ellipsis) {
    layout->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    IDWriteInlineObject *sign = nullptr;
    if (SUCCEEDED(dwrite_->CreateEllipsisTrimmingSign(format_, &sign))) {
      const DWRITE_TRIMMING trimming{DWRITE_TRIMMING_GRANULARITY_CHARACTER, 0, 0};
      layout->SetTrimming(&trimming, sign);
      sign->Release();
    }
  }
  return layout;
}

Box CandidateWindow::measure(const std::wstring &text, float x, float y) {
  DWRITE_TEXT_METRICS m{};
  if (IDWriteTextLayout *layout = textLayout(text)) {
    layout->GetMetrics(&m);
    layout->Release();
  }
  return {x, y, x + std::ceil(m.widthIncludingTrailingWhitespace), y + std::ceil(m.height)};
}

void CandidateWindow::layout(const RECT &caret) {
  const RECT work = workArea(caret);
  CandidateLayout &l = layout_;
  l.vertical = style_.vertical, l.picnic = style_.picnic, l.scale = style_.scale;
  l.maxWidth = static_cast<float>(work.right - work.left);
  l.run([this](const std::wstring &text, float x, float y) { return measure(text, x, y); });
}

ID2D1Bitmap *CandidateWindow::pig() {
  if (pig_) return pig_;
  HRSRC res = FindResourceW(dllInstance, MAKEINTRESOURCEW(IDR_PIG), RT_RCDATA);
  HGLOBAL data = res ? LoadResource(dllInstance, res) : nullptr;
  if (!data) return nullptr;
  IStream *stream = SHCreateMemStream(static_cast<const BYTE *>(LockResource(data)), SizeofResource(dllInstance, res));
  IWICImagingFactory *wic = nullptr;
  IWICBitmapDecoder *decoder = nullptr;
  IWICBitmapFrameDecode *frame = nullptr;
  IWICFormatConverter *converter = nullptr;
  if (stream &&
      SUCCEEDED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&wic))) &&
      SUCCEEDED(wic->CreateDecoderFromStream(stream, nullptr, WICDecodeMetadataCacheOnLoad, &decoder)) &&
      SUCCEEDED(decoder->GetFrame(0, &frame)) && SUCCEEDED(wic->CreateFormatConverter(&converter)) &&
      SUCCEEDED(converter->Initialize(frame, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr, 0,
                                      WICBitmapPaletteTypeCustom)))
    target_->CreateBitmapFromWicBitmap(converter, &pig_);
  release(converter);
  release(frame);
  release(decoder);
  release(wic);
  release(stream);
  return pig_;
}

void CandidateWindow::draw() {
  const CandidateLayout &l = layout_;
  const int w = static_cast<int>(std::ceil(l.width)), h = static_cast<int>(std::ceil(l.height));
  BITMAPINFO bi{};
  bi.bmiHeader = {sizeof(BITMAPINFOHEADER), w, -h, 1, 32, BI_RGB};
  void *bits = nullptr;
  HDC screen = GetDC(nullptr);
  HDC dc = CreateCompatibleDC(screen);
  HBITMAP bitmap = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &bits, nullptr, 0);
  HGDIOBJ old = SelectObject(dc, bitmap);
  const RECT all{0, 0, w, h};
  if (bitmap && SUCCEEDED(target_->BindDC(dc, &all))) {
    const float s = style_.scale, border = std::round(kBorder * s), pad = std::round(kHilitePadding * s);
    ID2D1SolidColorBrush *brush = nullptr;
    target_->BeginDraw();
    target_->Clear(D2D1::ColorF(0, 0));
    target_->CreateSolidColorBrush(D2D1::ColorF(style_.colors.back), &brush);
    auto color = [&](UINT32 c) { brush->SetColor(D2D1::ColorF(c)); };
    auto fill = [&](const Box &b, float inflate, float radius, UINT32 c) {
      color(c);
      target_->FillRoundedRectangle(
          D2D1::RoundedRect(D2D1::RectF(b.l - inflate, b.t - inflate, b.r + inflate, b.b + inflate), radius, radius),
          brush);
    };
    auto trimForEllipsis = [&](const std::wstring &t, float maxW) -> std::wstring {
      auto measureW = [&](const std::wstring &s) -> float {
        DWRITE_TEXT_METRICS m{};
        if (IDWriteTextLayout *tl = textLayout(s)) {
          tl->GetMetrics(&m);
          tl->Release();
        }
        return m.widthIncludingTrailingWhitespace;
      };
      if (measureW(t) <= maxW + 0.5f) return t;
      static const std::wstring kEllipsis = L"\u2026";
      if (measureW(kEllipsis) > maxW + 0.5f) return L"";
      std::vector<size_t> bounds;
      bounds.push_back(0);
      if (IDWriteTextLayout *full = textLayout(t)) {
        UINT32 count = 0;
        full->GetClusterMetrics(nullptr, 0, &count);
        if (count > 0) {
          std::vector<DWRITE_CLUSTER_METRICS> clusters(count);
          if (SUCCEEDED(full->GetClusterMetrics(clusters.data(), count, &count))) {
            size_t pos = 0;
            for (UINT32 idx = 0; idx < count && pos < t.size(); ++idx) {
              pos = std::min(t.size(), pos + static_cast<size_t>(clusters[idx].length));
              if (pos > bounds.back()) bounds.push_back(pos);
            }
          }
        }
        full->Release();
      }
      if (bounds.back() < t.size()) {
        bounds.resize(1);
        for (size_t i = 0; i < t.size();) {
          size_t step = 1;
          if (i + 1 < t.size() && t[i] >= 0xd800 && t[i] <= 0xdbff && t[i + 1] >= 0xdc00 && t[i + 1] <= 0xdfff) {
            step = 2;
          }
          i += step;
          bounds.push_back(i);
        }
      }
      size_t lo = 0, hi = bounds.size() - 1;
      while (lo < hi) {
        const size_t mid = (lo + hi + 1) / 2;
        if (measureW(t.substr(0, bounds[mid]) + kEllipsis) <= maxW + 0.5f) lo = mid;
        else hi = mid - 1;
      }
      std::wstring prefix = t.substr(0, bounds[lo]);
      while (!prefix.empty()) {
        const wchar_t back = prefix.back();
        if (back == L' ' || back == L'\t' || back == L'-' || back == L'\u2010' || back == L'\u2013' ||
            back == L'\u2014') {
          prefix.pop_back();
        } else {
          break;
        }
      }
      return prefix + kEllipsis;
    };

    auto text = [&](const std::wstring &t, const Box &b, UINT32 c, bool constrain = false) {
      if (constrain && b.empty()) return;
      std::wstring trimmed;
      const std::wstring *src = &t;
      if (constrain) {
        trimmed = trimForEllipsis(t, std::max(0.0f, b.r - b.l));
        if (trimmed.empty()) return;
        src = &trimmed;
      }
      IDWriteTextLayout *layout =
          constrain ? textLayout(*src, std::max(0.0f, b.r - b.l), /*ellipsis=*/true) : textLayout(*src);
      if (!layout) return;
      color(c);
      // Emoji in their own colours (Segoe UI Emoji's colour layers); the brush still colours the rest.
      // Colour only changes how glyphs are painted, not their advances, so measure() still matches.
      const D2D1_DRAW_TEXT_OPTIONS opts =
          constrain ? static_cast<D2D1_DRAW_TEXT_OPTIONS>(D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT |
                                                          D2D1_DRAW_TEXT_OPTIONS_CLIP)
                    : D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
      target_->DrawTextLayout(D2D1::Point2F(b.l, b.t), layout, brush, opts);
      layout->Release();
    };

    // The card and its border.
    const auto card = D2D1::RoundedRect(
        D2D1::RectF(border / 2, border / 2, l.width - border / 2, l.height - border / 2), kCornerRadius * s,
        kCornerRadius * s);
    color(style_.colors.back);
    target_->FillRoundedRectangle(card, brush);
    color(pillBorder_ ? pillBorder_ : style_.colors.border);
    target_->DrawRoundedRectangle(card, brush, border);

    for (size_t i = 0; i < l.preedit.size(); ++i) {
      const bool hi = static_cast<int>(i) == preeditHighlight_;
      if (hi) fill(l.preeditBoxes[i], pad, kRoundCorner * s, style_.colors.hiliteBack);
      text(l.preedit[i], l.preeditBoxes[i], hi ? style_.colors.hiliteText : style_.colors.text);
    }
    if (!l.aux.empty()) text(l.aux, l.auxBox, style_.colors.text, /*constrain=*/true);
    if (!l.dividerBox.empty()) {
      brush->SetColor(D2D1::ColorF(style_.colors.text, style_.picnic ? 0.20f : 0.16f));
      target_->FillRectangle(D2D1::RectF(l.dividerBox.l, l.dividerBox.t, l.dividerBox.r, l.dividerBox.b), brush);
    }
    for (size_t i = 0; i < l.cells.size(); ++i) {
      const auto &c = l.cells[i];
      const bool hi = static_cast<int>(i) == cursor_;
      if (hi) fill(l.highlightBox(i), pad, kRoundCorner * s, style_.colors.candHiliteBack);
      // Labels take the candidate's colour, comments their own unless highlighted (Weasel's fallbacks).
      const UINT32 fg = hi ? style_.colors.candHiliteText : style_.colors.candText;
      const UINT32 labelFg = (l.expanded && !hi) ? style_.colors.comment : fg;
      if (!c.label.empty()) text(c.label, c.labelBox, labelFg);
      text(c.text, c.textBox, fg, c.ellipsizeText);
      if (!c.comment.empty() && !c.commentBox.empty())
        text(c.comment, c.commentBox, hi ? fg : style_.colors.comment, c.ellipsizeComment);
    }
    // ‹ and ›: chevrons in the text's colour, faint where there is no page.
    auto chevron = [&](const Box &b, bool right, bool there) {
      if (b.empty()) return;
      const float half = std::round((b.b - b.t) * kChevronHeight / 2), cx = (b.l + b.r) / 2,
                  cy = (b.t + b.b) / 2, dx = half / 2 * (right ? 1 : -1);
      color(there ? style_.colors.text : style_.colors.faint);
      const float stroke = std::max(1.5f, style_.fontPx * kChevronStroke);
      target_->DrawLine(D2D1::Point2F(cx - dx, cy - half), D2D1::Point2F(cx + dx, cy), brush, stroke, round_);
      target_->DrawLine(D2D1::Point2F(cx + dx, cy), D2D1::Point2F(cx - dx, cy + half), brush, stroke, round_);
    };
    chevron(l.prevBox, false, l.hasPrev);
    chevron(l.nextBox, true, l.hasNext);
    if (!l.expandBox.empty()) {
      const Box &b = l.expandBox;
      const float half = std::round((b.b - b.t) * kChevronHeight / 2), cx = (b.l + b.r) / 2,
                  cy = (b.t + b.b) / 2, dy = half / 2 * (l.expanded ? -1.0f : 1.0f);
      color(style_.colors.text);
      const float stroke = std::max(1.5f, style_.fontPx * kChevronStroke);
      target_->DrawLine(D2D1::Point2F(cx - half, cy - dy), D2D1::Point2F(cx, cy + dy), brush, stroke, round_);
      target_->DrawLine(D2D1::Point2F(cx, cy + dy), D2D1::Point2F(cx + half, cy - dy), brush, stroke, round_);
    }
    if (!l.pigBox.empty() && pig())
      target_->DrawBitmap(pig_, D2D1::RectF(l.pigBox.l, l.pigBox.t, l.pigBox.r, l.pigBox.b), 1,
                          D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
    release(brush);
    if (target_->EndDraw() == D2DERR_RECREATE_TARGET) release(pig_);
  }
  RECT r;
  GetWindowRect(hwnd_, &r);
  POINT src{0, 0}, pos{r.left, r.top};
  SIZE size{w, h};
  BLENDFUNCTION blend{AC_SRC_OVER, 0, 255, AC_SRC_ALPHA};
  UpdateLayeredWindow(hwnd_, screen, &pos, &size, dc, &src, 0, &blend, ULW_ALPHA);
  SelectObject(dc, old);
  if (bitmap) DeleteObject(bitmap);
  DeleteDC(dc);
  ReleaseDC(nullptr, screen);
}

// Below the caret, or above it where the screen ends, as Weasel placed it; within the monitor's work area.
void CandidateWindow::place(const RECT &caret) {
  const RECT work = workArea(caret);
  const int w = static_cast<int>(std::ceil(layout_.width)), h = static_cast<int>(std::ceil(layout_.height));
  const int x = std::clamp<int>(caret.left, work.left, std::max<int>(work.left, work.right - w));
  int y = caret.bottom;
  if (y + h > work.bottom) y = caret.top - h;
  y = std::clamp<int>(y, work.top, std::max<int>(work.top, work.bottom - h));
  SetWindowPos(hwnd_, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
}

void CandidateWindow::collapse(bool clearSwallow) {
  expanded_.collapse(/*keepSwallow=*/!clearSwallow);
  expandedItems_.clear();
  expandedHasMore_ = false;
}

ExpandedGridMetrics CandidateWindow::expandedMetrics() const {
  ExpandedGridMetrics m;
  m.visibleCount = static_cast<int>(layout_.cells.size());
  m.gridCols = layout_.gridCols;
  m.rows.reserve(layout_.rows.size());
  for (const auto &r : layout_.rows) m.rows.push_back({r.start, r.end});
  m.cellCenterX.reserve(layout_.cells.size());
  for (const auto &c : layout_.cells) m.cellCenterX.push_back((c.all.l + c.all.r) * 0.5f);
  return m;
}

void CandidateWindow::enterExpanded() {
  if (style_.vertical || layout_.cells.empty()) return;
  const int ps = std::max(lastPageSize_, 1);
  const int h = lastHighlighted_ >= 0 ? lastHighlighted_ : std::max(cursor_, 0);
  const int collapsedStart = (h / ps) * ps;
  expanded_.enter(collapsedStart, h, layout_.width);
  service_.fetchExpanded(expanded_.pageStart(), expanded_.fetchCount());
}

void CandidateWindow::show(const Reply &reply, bool preeditRow, const RECT &caret) {
  pillBorder_ = 0;
  if (reply.pageSize > 0) lastPageSize_ = reply.pageSize;
  lastHighlighted_ = reply.highlighted;

  std::vector<std::wstring> segments;
  int highlight = -1;
  for (const Segment &seg : reply.preedit.segments) {
    if (seg.highlight) highlight = static_cast<int>(segments.size());
    segments.push_back(utf16(seg.text));
  }
  std::wstring w = pageWord(segments, highlight, reply.lang == Lang::Chinese);  // Rime's, in the row or inline

  if (expanded_.active()) {
    if (!style_.vertical && !reply.page.empty() && w == word_) {
      caret_ = caret;
      service_.fetchExpanded(expanded_.pageStart(), expanded_.fetchCount());
      return;
    }
    collapse();
  }

  CandidateLayout &l = layout_;
  l.expanded = false;
  l.maxRows = 0;
  l.forcedCols = 0;
  l.cursor = -1;
  l.preedit.clear();
  preeditHighlight_ = -1;
  if (preeditRow) {
    for (const Segment &seg : reply.preedit.segments) {
      if (seg.highlight) preeditHighlight_ = static_cast<int>(l.preedit.size());
      l.preedit.push_back(utf16(seg.text));
    }
  }
  l.aux = utf16(reply.aux);
  l.cells.clear();
  for (size_t i = 0; i < reply.page.items.size(); ++i) {
    CandidateLayout::Cell c;
    // The core's labels end in a trailing space ("1 " or "1. "); Windows shows "%s.".
    if (i < reply.page.labels.size()) {
      c.label = utf16(reply.page.labels[i]);
      while (!c.label.empty() && c.label.back() == L' ') c.label.pop_back();
      if (!c.label.empty() && c.label.back() != L'.') c.label += L".";
    }
    c.text = utf16(reply.page.items[i].text);
    c.comment = utf16(reply.page.items[i].comment);
    l.cells.push_back(std::move(c));
  }
  l.hasPrev = reply.page.hasPrev, l.hasNext = reply.page.hasNext;
  cursor_ = reply.page.cursor;
  if (l.cells.empty() && l.preedit.empty() && l.aux.empty()) return hideWindow(/*clearSwallow=*/false);
  ScreenPixels screen;
  if (!create()) return;
  KillTimer(hwnd_, kNoticeTimer);
  noticing_ = false;
  const bool shown = IsWindowVisible(hwnd_);
  // The Configurator's changes, once per showing; and the scale of a monitor the caret moved to.
  const UINT dpi = dpiAt(caret);
  const bool rescaled = shown && dpi != style_.dpi;
  if (!styleLoaded_ || !shown || rescaled) loadStyle(dpi);
  l.keepWidth = shown && !rescaled && w == word_ ? l.width : 0;
  word_ = std::move(w);
  caret_ = caret;
  layout(caret);
  place(caret);
  draw();
  ShowWindow(hwnd_, SW_SHOWNOACTIVATE);
}

void CandidateWindow::showExpanded(const Reply &reply, bool preeditRow, const RECT &caret) {
  if (!expanded_.active()) return;
  if (reply.pageSize > 0) lastPageSize_ = reply.pageSize;
  lastHighlighted_ = reply.highlighted;
  if (reply.page.items.empty()) {
    if (expanded_.pageStart() > 0) {
      expanded_.enter(0, 0, expanded_.lockedWidth());
      service_.fetchExpanded(0, expanded_.fetchCount());
      return;
    }
    collapse();
    return;
  }

  expandedItems_ = reply.page.items;
  expandedHasMore_ = reply.hasMore;
  expanded_.setFetchResult(static_cast<int>(expandedItems_.size()), expandedHasMore_);

  pillBorder_ = 0;
  CandidateLayout &l = layout_;
  l.expanded = true;
  l.maxRows = kExpandedRows;
  l.forcedCols = expanded_.forcedCols();
  l.cursor = expanded_.cursor();
  l.preedit.clear();
  preeditHighlight_ = -1;
  if (preeditRow) {
    for (const Segment &seg : reply.preedit.segments) {
      if (seg.highlight) preeditHighlight_ = static_cast<int>(l.preedit.size());
      l.preedit.push_back(utf16(seg.text));
    }
  }
  l.aux = utf16(reply.aux);

  ScreenPixels screen;
  if (!create()) return;
  KillTimer(hwnd_, kNoticeTimer);
  noticing_ = false;
  const UINT dpi = dpiAt(caret);
  if (!styleLoaded_ || dpi != style_.dpi) {
    const float oldScale = style_.scale > 0 ? style_.scale : 1.0f;
    loadStyle(dpi);
    if (style_.vertical) {
      collapse();
      return;
    }
    if (oldScale > 0 && style_.scale != oldScale) {
      expanded_.setLockedWidth(expanded_.lockedWidth() * style_.scale / oldScale);
    }
  }
  caret_ = caret;
  for (int iter = 0; iter < 8; ++iter) {
    l.cells.clear();
    l.cells.reserve(expandedItems_.size());
    for (const auto &item : expandedItems_) {
      CandidateLayout::Cell c;
      c.text = utf16(item.text);
      c.comment = utf16(item.comment);
      l.cells.push_back(std::move(c));
    }
    l.hasPrev = expanded_.hasPrev();
    l.hasNext = expandedHasMore_;
    l.keepWidth = expanded_.lockedWidth();
    layout(caret);
    const int trim = expanded_.alignBackwardTrim(static_cast<int>(l.cells.size()));
    if (trim <= 0 || trim >= static_cast<int>(expandedItems_.size())) break;
    expandedItems_.erase(expandedItems_.begin(), expandedItems_.begin() + trim);
  }
  cursor_ = expanded_.applyMetrics(expandedMetrics());
  l.updateActiveRow(cursor_, [this](const std::wstring &text, float x, float y) { return measure(text, x, y); });
  place(caret);
  draw();
  ShowWindow(hwnd_, SW_SHOWNOACTIVATE);
}

ExpandedKeyResult CandidateWindow::handleExpandedKey(const Key &key) {
  if (!expanded_.active() && !expanded_.hasSwallowed()) return {ExpandedKeyResult::Kind::PassThrough, -1};
  const auto res = expanded_.handleKey(key, expandedMetrics(), std::max(lastPageSize_, 1));
  if (res.kind == ExpandedKeyResult::Kind::Redraw) {
    cursor_ = expanded_.cursor();
    ScreenPixels screen;
    layout_.updateActiveRow(cursor_, [this](const std::wstring &text, float x, float y) { return measure(text, x, y); });
    draw();
  } else if (res.kind == ExpandedKeyResult::Kind::PassThrough && !key.release && !isModifier(key.sym)) {
    collapse();
  }
  return res;
}

void CandidateWindow::notice(const std::string &text, const std::string &icon, const RECT &caret) {
  collapse();
  ScreenPixels screen;
  if (text.empty() || !create()) return;
  loadStyle(dpiAt(caret));
  // Picnic's cream and ink, in a border of the tray key's base colour.
  pillBorder_ = style_.picnic ? keycap::base(icon) : 0;
  CandidateLayout &l = layout_;
  l.expanded = false;
  l.maxRows = 0;
  l.forcedCols = 0;
  l.cursor = -1;
  l.preedit = {utf16(text)};
  preeditHighlight_ = -1;
  l.aux.clear();
  l.cells.clear();
  l.hasPrev = l.hasNext = false;
  l.keepWidth = 0;
  word_.clear();
  caret_ = caret;
  layout(caret);
  place(caret);
  draw();
  ShowWindow(hwnd_, SW_SHOWNOACTIVATE);
  SetTimer(hwnd_, kNoticeTimer, kNoticeMs, nullptr);
  noticing_ = true;
}

void CandidateWindow::hideWindow(bool clearSwallow) {
  collapse(clearSwallow);
  if (!hwnd_) return;
  KillTimer(hwnd_, kNoticeTimer);
  noticing_ = false;
  ShowWindow(hwnd_, SW_HIDE);
  word_.clear();
  wheel_ = 0;
}

void CandidateWindow::hide() { hideWindow(/*clearSwallow=*/true); }

// The monitor's scale changed, or the window went to one with another (#327): what a fresh show at that DPI
// would draw. Hidden, the next show measures again anyway.
void CandidateWindow::rescale(UINT dpi) {
  if (dpi == style_.dpi) return;  // as when show() rescaled first and its place() moved the window here
  const float oldScale = style_.scale > 0 ? style_.scale : 1.0f;
  loadStyle(dpi);
  if (!IsWindowVisible(hwnd_)) return;
  if (expanded_.active()) {
    if (style_.vertical) {
      collapse();
      return;
    }
    expanded_.setLockedWidth(expanded_.lockedWidth() * style_.scale / oldScale);
    layout_.cells.clear();
    for (const auto &item : expandedItems_) {
      CandidateLayout::Cell c;
      c.text = utf16(item.text);
      c.comment = utf16(item.comment);
      layout_.cells.push_back(std::move(c));
    }
    layout_.hasPrev = expanded_.hasPrev();
    layout_.hasNext = expandedHasMore_;
    layout_.forcedCols = expanded_.forcedCols();
    layout_.keepWidth = expanded_.lockedWidth();
    layout(caret_);
    cursor_ = expanded_.applyMetrics(expandedMetrics());
    layout_.updateActiveRow(cursor_, [this](const std::wstring &text, float x, float y) { return measure(text, x, y); });
    place(caret_);
    draw();
    return;
  }
  layout_.keepWidth = 0;
  layout(caret_);
  place(caret_);
  draw();
}

void CandidateWindow::page(bool next) {
  if (expanded_.active()) {
    const int visible = static_cast<int>(layout_.cells.size());
    const bool moved =
        next ? expanded_.pageNext(visible, layout_.gridCols) : expanded_.pagePrev(visible, std::max(lastPageSize_, 1));
    if (moved) service_.fetchExpanded(expanded_.pageStart(), expanded_.fetchCount());
    return;
  }
  if (next ? layout_.hasNext : layout_.hasPrev) service_.page(next);
}

LRESULT CALLBACK CandidateWindow::proc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
  auto *self = reinterpret_cast<CandidateWindow *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
  switch (msg) {
    case WM_MOUSEACTIVATE: return MA_NOACTIVATE;  // the app keeps the focus
    // A top-level window's one DPI notification (a child's come before and after its parent's). The window
    // places itself by the caret, so the suggested rectangle in lParam goes unused.
    case WM_DPICHANGED:
      if (self) {
        ScreenPixels screen;
        self->rescale(LOWORD(wParam));
      }
      return 0;
    case WM_TIMER:
      if (self && wParam == kNoticeTimer) self->hide();
      return 0;
    case WM_LBUTTONUP:
      if (self) {
        const int at = self->layout_.hit(static_cast<short>(LOWORD(lParam)), static_cast<short>(HIWORD(lParam)));
        if (at == CandidateLayout::kExpand) {
          if (!self->expanded_.active()) {
            self->enterExpanded();
          } else {
            const int globalCur = self->expanded_.globalCursor();
            self->collapse();
            self->service_.collapseExpanded(globalCur);
          }
        } else if (self->expanded_.active()) {
          if (at >= 0) {
            const int globalIdx = self->expanded_.pageStart() + at;
            self->collapse();
            self->service_.selectAt(globalIdx);
          } else if (at == CandidateLayout::kPrev || at == CandidateLayout::kNext) {
            self->page(at == CandidateLayout::kNext);
          }
        } else if (at >= 0) {
          self->service_.select(at);
        } else if (at == CandidateLayout::kPrev || at == CandidateLayout::kNext) {
          self->page(at == CandidateLayout::kNext);
        }
      }
      return 0;
    // Windows sends the wheel to the window under the mouse (its default "scroll inactive windows"). A notch
    // down is the next page; a touchpad's smaller turns add up to one.
    case WM_MOUSEWHEEL:
      if (self) {
        self->wheel_ += GET_WHEEL_DELTA_WPARAM(wParam);
        while (self->wheel_ >= WHEEL_DELTA || self->wheel_ <= -WHEEL_DELTA) {
          const bool next = self->wheel_ < 0;
          self->wheel_ += next ? WHEEL_DELTA : -WHEEL_DELTA;
          self->page(next);
        }
      }
      return 0;
  }
  return DefWindowProcW(hwnd, msg, wParam, lParam);
}

}  // namespace sebtype::win
