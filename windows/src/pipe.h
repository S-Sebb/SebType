// SebType on Windows: the server's named pipe, one per user and session, and a call over it. MIT, SebType.
#pragma once

#include "protocol.h"

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

#include <atomic>
#include <mutex>
#include <string>
#include <vector>

namespace sebtype::win {

// \\.\pipe\SebType.<session>.<user>: apps of every integrity level and app container in the session reach it
// (the server's security descriptor), other users and sessions have their own.
inline std::wstring pipeName() {
  DWORD session = 0;
  ProcessIdToSessionId(GetCurrentProcessId(), &session);
  wchar_t user[257] = L"";
  DWORD n = 257;
  GetUserNameW(user, &n);
  return L"\\\\.\\pipe\\SebType." + std::to_wstring(session) + L"." + user;
}

// A connection to the server's pipe, in message mode, or INVALID_HANDLE_VALUE when no server takes it within
// connectMs.
inline HANDLE connect(DWORD connectMs) {
  static const std::wstring name = pipeName();
  for (DWORD waited = 0;; waited += 50) {
    HANDLE pipe = CreateFileW(name.c_str(), GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING,
                              FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr);
    if (pipe != INVALID_HANDLE_VALUE) {
      DWORD mode = PIPE_READMODE_MESSAGE;
      if (SetNamedPipeHandleState(pipe, &mode, nullptr, nullptr)) return pipe;
      const DWORD error = GetLastError();
      CloseHandle(pipe);
      SetLastError(error);
      return INVALID_HANDLE_VALUE;
    }
    if (GetLastError() != ERROR_PIPE_BUSY || waited >= connectMs) return INVALID_HANDLE_VALUE;
    WaitNamedPipeW(name.c_str(), 50);
  }
}

// One request and its reply over a connection. False (the pipe is then of no more use) with the pipe's error,
// or ERROR_TIMEOUT when the server doesn't reply within replyMs; sent says whether the request went out: then
// it may still be carried out, so it isn't sent again.
inline bool exchange(HANDLE pipe, const Request &request, Reply &reply, DWORD replyMs, bool &sent) {
  sent = false;
  OVERLAPPED o{};
  o.hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  const DWORD start = GetTickCount();
  // Finishes one read or write within what is left of replyMs; ERROR_MORE_DATA stays the last error.
  auto finish = [&](BOOL done, DWORD &n) {
    if (done || GetLastError() != ERROR_IO_PENDING) return done != FALSE;
    const DWORD spent = GetTickCount() - start;
    if (WaitForSingleObject(o.hEvent, spent < replyMs ? replyMs - spent : 0) != WAIT_OBJECT_0) {
      CancelIo(pipe);
      GetOverlappedResult(pipe, &o, &n, TRUE);
      SetLastError(ERROR_TIMEOUT);
      return false;
    }
    return GetOverlappedResult(pipe, &o, &n, FALSE) != FALSE;
  };
  DWORD n = 0;
  const std::string out = encode(request);
  bool ok = finish(WriteFile(pipe, out.data(), static_cast<DWORD>(out.size()), &n, &o), n) && n == out.size();
  // A write that timed out may have gone out (the server reads it later).
  sent = ok || GetLastError() == ERROR_TIMEOUT;
  std::string in;
  char buf[16384];
  for (bool more = ok; more;) {
    more = false;
    if (finish(ReadFile(pipe, buf, sizeof(buf), &n, &o), n)) {
      in.append(buf, n);
    } else if (GetLastError() == ERROR_MORE_DATA) {
      in.append(buf, n);
      more = true;
    } else {
      ok = false;
    }
  }
  const DWORD error = GetLastError();
  CloseHandle(o.hEvent);
  SetLastError(error);
  return ok && decode(in, reply);
}

// Sends one request on a connection of its own and reads the reply. False when no server takes it within
// connectMs, or (last error ERROR_TIMEOUT) when it doesn't reply within replyMs: a server that hangs costs an
// app that much, not its keyboard, and the request may still be carried out, so it isn't sent again.
inline bool call(const Request &request, Reply &reply, DWORD connectMs = 1000, DWORD replyMs = 5000) {
  HANDLE pipe = connect(connectMs);
  if (pipe == INVALID_HANDLE_VALUE) return false;
  bool sent = false;
  const bool ok = exchange(pipe, request, reply, replyMs, sent);
  const DWORD error = GetLastError();
  CloseHandle(pipe);
  SetLastError(error);
  return ok;
}

// The server's side of a connection: each request in turn, answered by handle(request), until the app closes
// it; one app keeps its connections for its next keys (Guarded). False from handle ends it after its reply;
// after() runs once each reply is out, while the app reads it, unless the app's next request is already there:
// what after() does for the last one would only hold that one up (#674).
template <class Handle, class After>
void serveConnection(HANDLE pipe, Handle handle, After after) {
  for (bool open = true; open;) {
    std::string in;
    char buf[4096];
    DWORD n = 0;
    bool read = true;
    for (bool more = true; more;) {
      more = false;
      if (ReadFile(pipe, buf, sizeof(buf), &n, nullptr)) {
        in.append(buf, n);
      } else if (GetLastError() == ERROR_MORE_DATA) {
        in.append(buf, n);
        more = true;
      } else {
        read = false;  // the app closed it, or went
      }
    }
    Request q;
    if (!read || in.empty() || !decode(in, q)) break;
    std::string out;
    open = handle(q, out);
    if (!WriteFile(pipe, out.data(), static_cast<DWORD>(out.size()), &n, nullptr)) break;
    DWORD waiting = 0;
    if (!(PeekNamedPipe(pipe, nullptr, 0, nullptr, &waiting, nullptr) && waiting)) after();
  }
  FlushFileBuffers(pipe);  // the last reply read before the connection goes
  DisconnectNamedPipe(pipe);
  CloseHandle(pipe);
}

// On the server's end of a connection: the app closed it, having stopped waiting for the reply.
inline bool clientGone(HANDLE pipe) {
  DWORD available = 0;
  return !PeekNamedPipe(pipe, nullptr, 0, nullptr, &available, nullptr) && GetLastError() == ERROR_BROKEN_PIPE;
}

// The text service's calls, which run on the app's thread (#275). A server that doesn't reply within replyMs
// costs one key that wait, not every key: until it answers again, calls fail at once (ERROR_TIMEOUT, so no
// second server is started), and at most every retryMs a Reset request that waits only probeMs asks whether
// it does, and drops what the keys it stopped waiting for may have begun, unless another app has typed since
// (Composer; the server drops the keys still waiting, clientGone). Only then does the call itself go out, so no key reaches a server the app stopped waiting for.
// One per app: its threads' text services share the server. replyMs is over the slowest request seen on YukaROG,
// the switch to 日本語 that loads Mozc (1.4 s): a key the app stops waiting for may still be typed by the server.
// Its connections stay open for the next calls, one per thread calling at once: a new one for each key cost
// the app's thread more than the Japanese IME's whole key (#674), and the server a pipe and a thread of its own.
class Guarded {
 public:
  explicit Guarded(DWORD replyMs = 3000, DWORD retryMs = 1000, DWORD probeMs = 100,
                   uint32_t client = GetCurrentProcessId())
      : replyMs_(replyMs), retryMs_(retryMs), probeMs_(probeMs), client_(client) {}
  ~Guarded() {
    for (HANDLE pipe : idle_) CloseHandle(pipe);
  }
  Guarded(const Guarded &) = delete;
  Guarded &operator=(const Guarded &) = delete;

  bool call(Request request, Reply &reply) {
    request.client = client_;
    request.thread = GetCurrentThreadId();
    if (down_) {
      const DWORD now = GetTickCount();
      DWORD last = tried_;
      // One thread probes; the others fail at once meanwhile.
      if (now - last < retryMs_ || !tried_.compare_exchange_strong(last, now)) {
        SetLastError(ERROR_TIMEOUT);
        return false;
      }
      Request reset{Op::Reset};
      reset.client = client_;
      Reply state;
      if (!win::call(reset, state, 0, probeMs_)) {
        // A server that is gone is no longer waited for: the caller may start one.
        if (GetLastError() == ERROR_FILE_NOT_FOUND) down_ = false;
        else SetLastError(ERROR_TIMEOUT);
        return false;
      }
      down_ = false;
    }
    if (send(request, reply)) return true;
    if (GetLastError() == ERROR_TIMEOUT) {
      tried_ = GetTickCount();
      down_ = true;
    }
    return false;
  }

  bool down() const { return down_; }

 private:
  // On a kept connection, else on a new one, kept while the server says it keeps it (an older one closes each
  // after its reply): a kept one the server closed (it quit, or restarted) fails before the request goes out.
  bool send(const Request &request, Reply &reply) {
    HANDLE pipe = INVALID_HANDLE_VALUE;
    {
      std::lock_guard<std::mutex> hold(idleLock_);
      if (!idle_.empty()) pipe = idle_.back(), idle_.pop_back();
    }
    bool sent = false;
    if (pipe != INVALID_HANDLE_VALUE) {
      if (exchange(pipe, request, reply, replyMs_, sent)) return keep(pipe, reply.keeps), true;
      const DWORD error = GetLastError();
      CloseHandle(pipe);
      SetLastError(error);
      if (sent) return false;
    }
    pipe = connect(1000);
    if (pipe == INVALID_HANDLE_VALUE) return false;
    if (exchange(pipe, request, reply, replyMs_, sent)) return keep(pipe, reply.keeps), true;
    const DWORD error = GetLastError();
    CloseHandle(pipe);  // the server sees the app gone (clientGone) when it gets to the request
    SetLastError(error);
    return false;
  }
  void keep(HANDLE pipe, bool kept) {
    if (!kept) return void(CloseHandle(pipe));
    std::lock_guard<std::mutex> hold(idleLock_);
    idle_.push_back(pipe);
  }

  const DWORD replyMs_, retryMs_, probeMs_;
  const uint32_t client_;
  std::atomic<bool> down_{false};
  std::atomic<DWORD> tried_{0};
  std::mutex idleLock_;
  std::vector<HANDLE> idle_;
};

inline std::wstring utf16(const std::string &s) {
  if (s.empty()) return {};
  std::wstring w(MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), nullptr, 0), L'\0');
  MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), w.data(), static_cast<int>(w.size()));
  return w;
}

inline std::string utf8(const std::wstring &w) {
  if (w.empty()) return {};
  std::string s(WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), nullptr, 0, nullptr, nullptr),
                '\0');
  WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), s.data(), static_cast<int>(s.size()), nullptr,
                      nullptr);
  return s;
}

}  // namespace sebtype::win
