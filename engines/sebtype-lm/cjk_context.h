// Shared CJK multi-line context normalization, anchored hysteresis windowing, and whole-character token
// clamping for zh_lm and ja_lm (#815). Apache-2.0, SebType.
#pragma once

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace sblm_cjk {

inline char32_t nextCodepoint(const std::string &s, size_t &pos) {
    if (pos >= s.size()) return 0;
    const unsigned char c = static_cast<unsigned char>(s[pos]);
    if (c < 0x80) {
        pos += 1;
        return c;
    }
    if ((c >> 5) == 0x6 && pos + 1 < s.size()) {
        const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
        if ((c1 & 0xc0) == 0x80) {
            pos += 2;
            return ((c & 0x1f) << 6) | (c1 & 0x3f);
        }
    }
    if ((c >> 4) == 0xe && pos + 2 < s.size()) {
        const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
        const unsigned char c2 = static_cast<unsigned char>(s[pos + 2]);
        if ((c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80) {
            pos += 3;
            return ((c & 0x0f) << 12) | ((c1 & 0x3f) << 6) | (c2 & 0x3f);
        }
    }
    if ((c >> 3) == 0x1e && pos + 3 < s.size()) {
        const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
        const unsigned char c2 = static_cast<unsigned char>(s[pos + 2]);
        const unsigned char c3 = static_cast<unsigned char>(s[pos + 3]);
        if ((c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80 && (c3 & 0xc0) == 0x80) {
            pos += 4;
            return ((c & 0x07) << 18) | ((c1 & 0x3f) << 12) | ((c2 & 0x3f) << 6) | (c3 & 0x3f);
        }
    }
    pos += 1;
    return 0;
}

inline bool isTurnPunct(char32_t cp) {
    switch (cp) {
        case 0x3002:  // 。
        case 0xFF01:  // ！
        case 0xFF1F:  // ？
        case '!':
        case '?':
        case 0x2026:  // …
        case '.':
        case ';':
        case 0xFF1B:  // ；
        case ':':
        case 0xFF1A:  // ：
        case ',':
        case 0xFF0C:  // ，
        case 0x3001:  // 、
            return true;
        default:
            return false;
    }
}

inline std::string normalizeContext(const std::string &context) {
    size_t start = 0;
    size_t end = context.size();
    while (end > 0 && (context[end - 1] == '\n' || context[end - 1] == '\r')) --end;
    const bool hadTrailingNewline = (end < context.size());
    while (start < end && (context[start] == '\n' || context[start] == '\r')) ++start;

    std::string out;
    out.reserve(end - start + (hadTrailingNewline ? 3 : 0));
    char32_t lastNonWs = 0;
    size_t i = start;
    while (i < end) {
        if (context[i] == '\n' || context[i] == '\r') {
            while (i < end) {
                while (i < end && (context[i] == '\n' || context[i] == '\r')) ++i;
                size_t ws = i;
                while (ws < end && (context[ws] == ' ' || context[ws] == '\t')) ++ws;
                if (ws < end && (context[ws] == '\n' || context[ws] == '\r')) {
                    i = ws;
                    continue;
                }
                break;
            }
            if (lastNonWs != 0 && !isTurnPunct(lastNonWs)) {
                while (!out.empty() && (out.back() == ' ' || out.back() == '\t')) out.pop_back();
                out.append("\xe3\x80\x82");  // "。"
                lastNonWs = 0x3002;
            }
            continue;
        }
        const size_t cpStart = i;
        const char32_t cp = nextCodepoint(context, i);
        out.append(context, cpStart, i - cpStart);
        if (cp != ' ' && cp != '\t' && cp != 0x3000) {
            lastNonWs = cp;
        }
    }
    if (hadTrailingNewline && lastNonWs != 0 && !isTurnPunct(lastNonWs)) {
        while (!out.empty() && (out.back() == ' ' || out.back() == '\t')) out.pop_back();
        out.append("\xe3\x80\x82");  // "。"
    }
    return out;
}

inline std::vector<size_t> utf8CharOffsets(const std::string &s) {
    std::vector<size_t> offsets;
    offsets.reserve(s.size() + 1);
    for (size_t i = 0; i < s.size(); ++i) {
        if ((static_cast<unsigned char>(s[i]) & 0xc0u) != 0x80u) {
            offsets.push_back(i);
        }
    }
    offsets.push_back(s.size());
    return offsets;
}

struct ContextWindow {
    size_t minChars = 128;
    size_t maxChars = 256;
    std::string last;

    void setBudget(size_t minC, size_t maxC, size_t maxTokensCap) {
        maxChars = std::min(maxC, maxTokensCap);
        minChars = maxChars == 0 ? 0 : std::clamp<size_t>(minC, 1, maxChars);
    }

    void clear() { last.clear(); }

    std::string window(const std::string &context) const {
        if (maxChars == 0) return {};
        const std::string norm = normalizeContext(context);
        if (norm.empty()) return {};

        const auto offsets = utf8CharOffsets(norm);
        const size_t nChars = offsets.size() - 1;
        if (nChars <= maxChars) return norm;

        const size_t earliestByte = offsets[nChars - maxChars];
        const size_t latestByte = offsets[nChars - minChars];
        if (minChars < maxChars && !last.empty()) {
            for (auto at = norm.rfind(last, latestByte); at != std::string::npos && at >= earliestByte;
                 at = (at == 0 ? std::string::npos : norm.rfind(last, at - 1))) {
                if ((static_cast<unsigned char>(norm[at]) & 0xc0u) != 0x80u) {
                    return norm.substr(at);
                }
            }
        }
        return norm.substr(latestByte);
    }

    // Computes [bosId, ...contextTokens] clamped to <= maxCtxTokens by trimming whole UTF-8
    // characters from the front whenever byte-fallback (e.g., emojis) expands a character into
    // multiple tokens. Updates `last` to the exact UTF-8 window tokenized.
    template <class EncodeFn>
    std::vector<int> tokenizeClamped(const std::string &context, int bosId, size_t maxCtxTokens, EncodeFn &&encode) {
        std::string win = window(context);
        std::vector<int> text = encode(win);
        const size_t maxTextToks = maxCtxTokens > 1 ? maxCtxTokens - 1 : 0;
        if (text.size() > maxTextToks) {
            const auto offsets = utf8CharOffsets(win);
            const size_t nChars = offsets.size() - 1;
            size_t lo = 0;
            size_t hi = nChars;
            while (lo < hi) {
                const size_t mid = lo + (hi - lo) / 2;
                if (encode(win.substr(offsets[mid])).size() <= maxTextToks) {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            win = win.substr(offsets[lo]);
            text = encode(win);
        }
        last = std::move(win);
        std::vector<int> out;
        out.reserve(1 + text.size());
        out.push_back(bosId);
        out.insert(out.end(), text.begin(), text.end());
        return out;
    }
};

}  // namespace sblm_cjk
