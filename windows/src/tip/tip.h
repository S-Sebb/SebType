// SebType on Windows: the text service (TSF) in each app. It takes the keys of SebType's 中文 and 日本語
// input methods (one service, two language profiles), passes them to the SebType server, and draws what the
// server says: the text, the composition, the candidate window and the tray button with its menu. A separate
// zero-overhead English passthrough DLL (sebtype-en.dll / kClsidEn, #846, #855) shows SebType's English icon
// without touching keys.
// Apache-2.0, SebType.
#pragma once

#include "../pipe.h"
#include "guids.h"

#include <sebtype/not_ready.h>

#include <ole2.h>

#include <atomic>
#include <memory>
#include <string>
#include <vector>

namespace sebtype::win {

inline constexpr wchar_t kWindowClass[] = L"SebType.Candidates";

extern HINSTANCE dllInstance;
extern std::atomic<long> dllRefs;

class CandidateWindow;
class LangBarButton;

class TextService final : public ITfTextInputProcessorEx,
                          public ITfThreadMgrEventSink,
                          public ITfKeyEventSink,
                          public ITfCompositionSink,
                          public ITfDisplayAttributeProvider,
                          public ITfInputProcessorProfileActivationSink,
                          public ITfCompartmentEventSink {
 public:
  TextService();
  ~TextService();

  // IUnknown
  STDMETHODIMP QueryInterface(REFIID riid, void **out) override;
  STDMETHODIMP_(ULONG) AddRef() override;
  STDMETHODIMP_(ULONG) Release() override;

  // ITfTextInputProcessorEx
  STDMETHODIMP Activate(ITfThreadMgr *threadMgr, TfClientId clientId) override;
  STDMETHODIMP ActivateEx(ITfThreadMgr *threadMgr, TfClientId clientId, DWORD flags) override;
  STDMETHODIMP Deactivate() override;

  // ITfThreadMgrEventSink
  STDMETHODIMP OnInitDocumentMgr(ITfDocumentMgr *) override { return S_OK; }
  STDMETHODIMP OnUninitDocumentMgr(ITfDocumentMgr *) override { return S_OK; }
  STDMETHODIMP OnSetFocus(ITfDocumentMgr *focus, ITfDocumentMgr *previous) override;
  STDMETHODIMP OnPushContext(ITfContext *) override { return S_OK; }
  STDMETHODIMP OnPopContext(ITfContext *) override { return S_OK; }

  // ITfKeyEventSink
  STDMETHODIMP OnSetFocus(BOOL foreground) override;
  STDMETHODIMP OnTestKeyDown(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) override;
  STDMETHODIMP OnKeyDown(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) override;
  STDMETHODIMP OnTestKeyUp(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) override;
  STDMETHODIMP OnKeyUp(ITfContext *context, WPARAM wParam, LPARAM lParam, BOOL *eaten) override;
  STDMETHODIMP OnPreservedKey(ITfContext *, REFGUID, BOOL *eaten) override {
    *eaten = FALSE;
    return S_OK;
  }

  // ITfCompositionSink
  STDMETHODIMP OnCompositionTerminated(TfEditCookie ec, ITfComposition *composition) override;

  // ITfDisplayAttributeProvider
  STDMETHODIMP EnumDisplayAttributeInfo(IEnumTfDisplayAttributeInfo **out) override;
  STDMETHODIMP GetDisplayAttributeInfo(REFGUID guid, ITfDisplayAttributeInfo **out) override;

  // ITfInputProcessorProfileActivationSink
  STDMETHODIMP OnActivated(DWORD profileType, LANGID langid, REFCLSID clsid, REFGUID catid, REFGUID profile,
                           HKL hkl, DWORD flags) override;

  // ITfCompartmentEventSink: the thread's keyboard opened or closed.
  STDMETHODIMP OnChange(REFGUID compartment) override;

  // The candidate window's clicks and wheel, and the tray menu's picks.
  void select(int indexOnPage);
  void selectAt(int globalIndex);
  void page(bool next);
  void fetchExpanded(int offset, int count = 0);
  void collapseExpanded(int globalCursor);
  void menu(int index);
  void refreshMenu();
  void toggleLatin();
  // Called by the thread-local WH_MOUSE hook while Shift is armed to cancel Shift-tap on Shift+Click/Scroll (#778).
  void cancelPendingShift() { shiftInterrupted_ = true; }
  Lang lang() const { return lang_; }
  bool isActivated() const { return threadMgr_ != nullptr; }
  const Reply &reply() const { return reply_; }

  // For the edit sessions (edit.cpp).
  // undone: the commit 日本語's undo deletes first (#376), in the session apply asked for at once.
  HRESULT update(TfEditCookie ec, ITfContext *context, const std::wstring &undone = {});
  HRESULT endComposition(TfEditCookie ec, ITfContext *context);
  // Puts text where a composition is (replacing its pinyin or kana), the caret after it, and ends it.
  static void endComposition(TfEditCookie ec, ITfContext *context, ITfComposition *composition,
                             const std::wstring &text);
  // The same for context_'s composition, in a session of its own.
  void typeIn(const std::wstring &typed);
  bool active();

 private:
  // A key as the server takes it, from Windows' key message; false for keys SebType never takes.
  bool key(WPARAM wParam, LPARAM lParam, bool release, Key &out);
  void armShiftHook();
  void disarmShiftHook();
  // Asks the server (starting it when none answers) and applies the reply in an edit session.
  bool send(const Request &request);
  bool send(const Request &request, Reply &out);
  // replay: the held keys go to the app after the edit (#330).
  void apply(ITfContext *context);
  bool keyEvent(ITfContext *context, WPARAM wParam, LPARAM lParam, bool release, bool test, BOOL *eaten);
  void setLanguage(REFGUID profile);
  void followLayout();
  // The focused field's input scope, asked once per focus: a password field, where keys go to the app as they
  // are (as Mozc did), or a private one, where nothing typed is learned (#270). When beforeOut/hasBeforeOut are
  // provided for a non-password field, reads up to kMaxSurroundingUnits UTF-16 code units before the selection in
  // the same synchronous TF_ES_READ edit session (#815).
  static constexpr LONG kMaxSurroundingUnits = 256;
  enum class Field { Unknown, Text, Private, Password };
  Field field(ITfContext *context, std::string *beforeOut = nullptr, bool *hasBeforeOut = nullptr);
  // Reads up to maxUnits UTF-16 code units before selectionRange (stripping U+FFFC TS_CHAR_EMBEDDED).
  static bool readSurroundingBefore(TfEditCookie ec, ITfRange *selectionRange, LONG maxUnits, std::wstring &out);
  // Reads up to maxUnits UTF-16 code units before the selection via a fail-soft synchronous TF_ES_READ edit
  // session; returns false if the app cannot grant the lock or (when requireEmptySelection is true) text is selected.
  bool textBefore(ITfContext *context, LONG maxUnits, std::string &out, bool requireEmptySelection = false);
  bool composeOver(TfEditCookie ec, ITfContext *context, const std::wstring &commit);
  // The end of the last commit that the reply's undo deletes: chars characters, empty when it is shorter.
  std::wstring undone(int chars) const;
  // An undo that can't edit the app's text: its conversion goes, here and in the server.
  void dropUndo();
  void setOpen();
  // Keys go to the app untouched (#665), as Mozc and Microsoft's TSF sample let them: while the thread's keyboard
  // is closed (KEYBOARD_OPENCLOSE 0: an app's ImmSetOpenStatus(FALSE), as games do) or the context is disabled
  // (KEYBOARD_DISABLED: Unreal's focus outside a text field). EMPTYCONTEXT alone isn't: World of Warcraft types
  // into an empty one (DIME #155).
  bool bypassed(ITfContext *context);
  void dropComposition();
  void focus(ITfDocumentMgr *focus);
  // The server didn't take a key (#275): the key in grey with "!", and the popup at the first typed key.
  // True when it took the key itself: while composing, every key but a modifier (#330). The character it
  // types goes in after what was being typed, in the same edit; any other key is held and replayed after it.
  bool unavailable(ITfContext *context, const Key &key, WPARAM wParam, LPARAM lParam);
  // Keys held while a settling edit waits for the app's lock (#330), each with the keyboard state it came with
  // (Ctrl+Backspace stays Ctrl+Backspace after Ctrl is let go). Every key after the first waits behind it; they
  // go to the window that had the focus, in order, and are dropped if the focus moved meanwhile.
  struct Held {
    WPARAM wParam;
    LPARAM lParam;
    BYTE state[256];
    bool own = false;  // SebType's again when replayed: keyEvent takes it as typed (after a key the server declined)
  };
  void hold(WPARAM wParam, LPARAM lParam, bool own);
  Held heldKey(WPARAM wParam, LPARAM lParam);  // with the keyboard state now
  // The keys that waited for the window's drawing (drawQueue_), to the server in order, their commits and the last
  // undo together in reply_. From a key the server didn't take on, or one it didn't answer, they wait behind a
  // settling edit: that key goes to the app, the ones after it come back to SebType. False when none waited.
  bool sendHeld();
  void releaseHeld();  // drawTimer_: the wait is over, the keys go and what they bring is applied
  // A focus change, a language switch, a dropped composition: the keys waiting are dropped, and a drawing edit
  // asked for before it draws nothing (drawGen_).
  void forgetHeld();
  void dropHeld();  // the keys waiting and their timer only: the app going to the back, its composition ended
  void stopDrawTimer();
  // How much longer the window waits for the key's list.
  uint32_t boxWait() const;
  void replay();
  void endReplay();  // the keyboard state as it was, and nothing more replayed
  static LRESULT CALLBACK replayProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam);
  static wchar_t typedChar(WPARAM wParam, LPARAM lParam);
  // While the language isn't ready, its state is asked again every second until the key is 中 or あ again.
  void watchReadiness();
  void pollReadiness();
  void stopWatching();
  // While the reply says 中文's model has yet to send its list (#495), the candidates are asked for again every
  // timer tick, for at most two seconds, and the box shows them in place.
  void watchUpdates();
  void refresh();
  void stopRefreshing();
  // A reply whose list is coming (Reply::listComing) and that commits nothing leaves the window as it shows, for
  // up to kListWait from the first such reply: the key's pinyin and list then show at once, as the reference
  // keyboards draw a key once and never reorder its list, and 日本語's window doesn't hide until its suggestions
  // come (#694).
  bool windowWaits(bool commits);
  // The list waited for won't come in time (past kListWait, the server gone, the refreshes' end): the window shows
  // what it has.
  void showWaited();

  std::atomic<long> refs_{1};
  ITfThreadMgr *threadMgr_ = nullptr;
  TfClientId clientId_ = TF_CLIENTID_NULL;
  DWORD threadMgrCookie_ = TF_INVALID_COOKIE, activationCookie_ = TF_INVALID_COOKIE, openCookie_ = TF_INVALID_COOKIE;
  ITfComposition *composition_ = nullptr;
  ITfContext *context_ = nullptr;  // the focused one, for clicks and menu picks
  Field field_ = Field::Unknown;
  TfGuidAtom attrInput_ = TF_INVALID_GUIDATOM, attrTarget_ = TF_INVALID_GUIDATOM;
  Lang lang_ = Lang::Chinese;
  Reply reply_;
  bool leaving_ = false;  // another keyboard is being activated: what was typed is dropped (#301)
  bool foreground_ = true;        // false while another app/window has foreground (ITfKeyEventSink::OnSetFocus)
  HWND shiftFocus_ = nullptr;     // GetFocus() when Shift was pressed, to cancel Shift-tap across focus changes
  bool shiftInterrupted_ = false; // Win shortcut or focus loss happened while Shift was down
  bool pinyinRow_ = true;  // pinyinRowSetting(), read as each word starts
  // What is typed shows in the app's text, not the window's pinyin row: 日本語's always.
  bool inlinePreedit() const { return reply_.lang == Lang::Japanese || !pinyinRow_; }
  RECT caret_{};
  // OnTestKeyDown already sent this key; OnKeyDown takes its answer instead of sending it again.
  struct Tested {
    WPARAM wParam = 0;
    bool release = false, eaten = false, pending = false;
  } tested_;
  std::unique_ptr<CandidateWindow> window_;
  LangBarButton *button_ = nullptr;
  DWORD serverStarted_ = 0;  // GetTickCount of the last start, so a missing server isn't started every key
  std::vector<Held> held_, replayed_;  // waiting for the edit; being replayed
  HWND heldFor_ = nullptr;             // the window and field that had the focus when the first was held
  HWND replayWindow_ = nullptr;        // sets each replayed key's keyboard state, and paces them
  BYTE realState_[256]{};              // the keyboard state before the replay, put back after it
  bool settling_ = false;               // an edit committing what showed when the server stopped answering
  bool settleOwn_ = false;              // keys held behind it come back to SebType (sendHeld), not to the app
  std::wstring committed_;             // the last text committed, for textBefore and the undo
  bool rejected_ = false;              // the app refused that edit: asked for again at the next key
  bool replaying_ = false;             // the replayed keys are the app's: the text service lets them by
  bool replayOwn_ = false;             // except a replayed Held::own one, which replayProc hands keyEvent itself
  bool warned_ = false;      // the popup said the server doesn't answer, once until it does
  UINT_PTR poll_ = 0;        // watchReadiness's timer
  UINT_PTR refresh_ = 0;     // watchUpdates's
  DWORD refreshUntil_ = 0;   // its GetTickCount deadline
  bool listWaiting_ = false;  // the window keeps what it shows until the list comes (windowWaits)
  DWORD listWaitSince_ = 0;   // since when (GetTickCount)
  DrawQueue<Held> drawQueue_;  // keys waiting for the window to draw a key's reply (#662)
  uint32_t drawGen_ = 0;       // forgetHeld's count, which a drawing edit checks when it runs
  UINT_PTR drawTimer_ = 0;     // ends the keys' wait at DrawQueue::kWait
  ITfContext *drawContext_ = nullptr;  // the field the keys were typed in, which the timer's edit draws in
};

}  // namespace sebtype::win
