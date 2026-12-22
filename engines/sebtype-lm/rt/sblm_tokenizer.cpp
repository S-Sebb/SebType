// SebType zero-dependency inference runtime (sebtype-rt): char-level & SentencePiece BPE tokenizer.
// Apache-2.0, SebType.
#include "sblm_tokenizer.h"

#include <cstdio>
#include <cstring>
#include <queue>

namespace sblm {
namespace {

constexpr std::string_view kSpSpace = "\xE2\x96\x81";  // U+2581 "▁"

inline uint64_t hashPiece(std::string_view s) {
    uint64_t h = 14695981039346656037ULL;
    for (unsigned char c : s) {
        h ^= static_cast<uint64_t>(c);
        h *= 1099511628211ULL;
    }
    return h;
}

size_t utf8CharLen(unsigned char c) {
    if (c < 0x80) return 1;
    if ((c >> 5) == 0x6) return 2;
    if ((c >> 4) == 0xE) return 3;
    if ((c >> 3) == 0x1E) return 4;
    return 1;
}

bool parseBytePiece(std::string_view raw, uint8_t &outByte) {
    if (raw.size() != 6 || raw[0] != '<' || raw[1] != '0' || raw[2] != 'x' || raw[5] != '>') {
        return false;
    }
    auto hexVal = [](char ch) -> int {
        if (ch >= '0' && ch <= '9') return ch - '0';
        if (ch >= 'A' && ch <= 'F') return ch - 'A' + 10;
        if (ch >= 'a' && ch <= 'f') return ch - 'a' + 10;
        return -1;
    };
    const int hi = hexVal(raw[3]);
    const int lo = hexVal(raw[4]);
    if (hi < 0 || lo < 0) return false;
    outByte = static_cast<uint8_t>((hi << 4) | lo);
    return true;
}

std::string replaceSpSpace(std::string_view raw) {
    std::string out;
    out.reserve(raw.size());
    size_t i = 0;
    while (i < raw.size()) {
        if (i + 3 <= raw.size() && raw.substr(i, 3) == kSpSpace) {
            out.push_back(' ');
            i += 3;
        } else {
            out.push_back(raw[i]);
            ++i;
        }
    }
    return out;
}

}  // namespace

void Tokenizer::clear() {
    mVocabSize = 0;
    mIsBpe = false;
    mAddDummyPrefix = false;
    mBosId = -1;
    mEosId = -1;
    mUnkId = 0;
    mTokTId = -1;
    mTokSId = -1;
    mTokEId = -1;
    mTokBId = -1;
    mRaw.clear();
    mText.clear();
    mTypes.clear();
    mScores.clear();
    mHashTable.clear();
    mHashTable.shrink_to_fit();
    mHashMask = 0;
    for (int &b : mByteToken) b = -1;
}

bool Tokenizer::init(const SblmHeader &hdr, const uint8_t *vocabData, size_t vocabBytes) {
    clear();
    mVocabSize = static_cast<int>(hdr.vocab_size);
    mIsBpe = (hdr.flags & kFlagTokenizerBpe) != 0;
    mAddDummyPrefix = (hdr.flags & kFlagAddDummyPrefix) != 0;
    mBosId = hdr.bos_id;
    mEosId = hdr.eos_id;
    mUnkId = hdr.unk_id;
    mTokTId = hdr.tok_t_id;
    mTokSId = hdr.tok_s_id;
    mTokEId = hdr.tok_e_id;
    mTokBId = hdr.tok_b_id;

    if (mVocabSize <= 0) return false;
    const uint64_t tableBytes64 = static_cast<uint64_t>(mVocabSize) * sizeof(SblmVocabEntry);
    if (tableBytes64 > vocabBytes) return false;
    const size_t tableBytes = static_cast<size_t>(tableBytes64);

    const auto *entries = reinterpret_cast<const SblmVocabEntry *>(vocabData);
    const char *strPool = reinterpret_cast<const char *>(vocabData + tableBytes);
    const size_t strPoolBytes = vocabBytes - tableBytes;

    mRaw.resize(static_cast<size_t>(mVocabSize));
    mText.resize(static_cast<size_t>(mVocabSize));
    mTypes.resize(static_cast<size_t>(mVocabSize));
    mScores.resize(static_cast<size_t>(mVocabSize));
    // Size flat hash table to next power of 2 >= 2 * vocabSize (~50% max load factor).
    size_t tableCap = 16;
    while (tableCap < static_cast<size_t>(mVocabSize) * 2) tableCap <<= 1;
    mHashTable.assign(tableCap, -1);
    mHashMask = static_cast<uint32_t>(tableCap - 1);

    for (int id = 0; id < mVocabSize; ++id) {
        SblmVocabEntry e{};
        std::memcpy(&e, entries + id, sizeof(SblmVocabEntry));
        if (static_cast<uint64_t>(e.str_offset) + e.str_len > strPoolBytes) {
            clear();
            return false;
        }
        const std::string_view raw(strPool + e.str_offset, e.str_len);
        const auto ptype = static_cast<PieceType>(e.type);
        mRaw[static_cast<size_t>(id)] = raw;
        mTypes[static_cast<size_t>(id)] = ptype;
        mScores[static_cast<size_t>(id)] = e.score;
        uint32_t slot = static_cast<uint32_t>(hashPiece(raw)) & mHashMask;
        while (mHashTable[slot] >= 0) {
            if (mRaw[static_cast<size_t>(mHashTable[slot])] == raw) break;
            slot = (slot + 1) & mHashMask;
        }
        if (mHashTable[slot] < 0) mHashTable[slot] = id;

        uint8_t byteVal = 0;
        if (ptype == PieceType::Byte && parseBytePiece(raw, byteVal)) {
            mByteToken[byteVal] = id;
            mText[static_cast<size_t>(id)] = std::string(1, static_cast<char>(byteVal));
        } else if (ptype == PieceType::Control || ptype == PieceType::Unknown || ptype == PieceType::Unused) {
            mText[static_cast<size_t>(id)].clear();
        } else {
            mText[static_cast<size_t>(id)] = replaceSpSpace(raw);
            // Also register <0xXX> fallback if encoded as normal/byte.
            if (parseBytePiece(raw, byteVal) && mByteToken[byteVal] < 0) {
                mByteToken[byteVal] = id;
            }
        }
    }
    return true;
}

int Tokenizer::findPiece(std::string_view raw) const {
    if (mHashTable.empty()) return -1;
    uint32_t slot = static_cast<uint32_t>(hashPiece(raw)) & mHashMask;
    while (true) {
        const int32_t id = mHashTable[slot];
        if (id < 0) return -1;
        if (mRaw[static_cast<size_t>(id)] == raw) return id;
        slot = (slot + 1) & mHashMask;
    }
}

std::vector<int> Tokenizer::encode(std::string_view text, bool addBos) const {
    return mIsBpe ? encodeBpe(text, addBos) : encodeChar(text, addBos);
}

std::vector<int> Tokenizer::encodeChar(std::string_view text, bool addBos) const {
    std::vector<int> out;
    out.reserve(text.size() + (addBos ? 1 : 0));
    if (addBos && mBosId >= 0) out.push_back(mBosId);

    for (size_t i = 0; i < text.size();) {
        const size_t n = std::min(utf8CharLen(static_cast<unsigned char>(text[i])), text.size() - i);
        const std::string_view ch = text.substr(i, n);
        i += n;
        const std::string_view lookup = (ch == " ") ? kSpSpace : ch;
        const int found = findPiece(lookup);
        if (found >= 0) {
            out.push_back(found);
            continue;
        }
        for (char c : ch) {
            const int bt = mByteToken[static_cast<unsigned char>(c)];
            out.push_back(bt >= 0 ? bt : mUnkId);
        }
    }
    return out;
}

std::vector<int> Tokenizer::encodeBpe(std::string_view text, bool addBos) const {
    std::vector<int> out;
    if (addBos && mBosId >= 0) out.push_back(mBosId);
    if (text.empty()) return out;

    // SentencePiece preprocessing: optional dummy "▁" prefix + replace ASCII spaces with "▁".
    std::string norm;
    norm.reserve(text.size() + 16);
    if (mAddDummyPrefix) norm.append(kSpSpace);
    for (char c : text) {
        if (c == ' ') {
            norm.append(kSpSpace);
        } else {
            norm.push_back(c);
        }
    }

    struct Symbol {
        size_t start;
        size_t len;
        int prev;
        int next;
    };
    std::vector<Symbol> syms;
    syms.reserve(norm.size());
    for (size_t i = 0; i < norm.size();) {
        const size_t n = std::min(utf8CharLen(static_cast<unsigned char>(norm[i])), norm.size() - i);
        const int idx = static_cast<int>(syms.size());
        syms.push_back({i, n, idx - 1, -1});
        if (idx > 0) syms[static_cast<size_t>(idx - 1)].next = idx;
        i += n;
    }

    struct Merge {
        float score;
        int left;
        int right;
        size_t mergedLen;
        // Max-heap by score; tie-break by leftmost position (smaller left index wins).
        bool operator<(const Merge &o) const {
            if (score != o.score) return score < o.score;
            return left > o.left;
        }
    };
    std::priority_queue<Merge> pq;
    const std::string_view normView(norm);

    auto tryPush = [&](int left, int right) {
        if (left < 0 || right < 0) return;
        const auto &sl = syms[static_cast<size_t>(left)];
        const auto &sr = syms[static_cast<size_t>(right)];
        if (sl.len == 0 || sr.len == 0) return;
        const size_t mlen = sl.len + sr.len;
        const int id = findPiece(normView.substr(sl.start, mlen));
        if (id < 0) return;
        const PieceType pt = mTypes[static_cast<size_t>(id)];
        if (pt != PieceType::Normal && pt != PieceType::UserDefined) return;
        pq.push({mScores[static_cast<size_t>(id)], left, right, mlen});
    };

    for (size_t i = 0; i + 1 < syms.size(); ++i) {
        tryPush(static_cast<int>(i), static_cast<int>(i + 1));
    }

    while (!pq.empty()) {
        const Merge top = pq.top();
        pq.pop();
        auto &sl = syms[static_cast<size_t>(top.left)];
        auto &sr = syms[static_cast<size_t>(top.right)];
        if (sl.len == 0 || sr.len == 0 || sl.next != top.right || sl.len + sr.len != top.mergedLen) {
            continue;
        }
        sl.len += sr.len;
        sr.len = 0;
        sl.next = sr.next;
        if (sl.next >= 0) syms[static_cast<size_t>(sl.next)].prev = top.left;
        tryPush(sl.prev, top.left);
        tryPush(top.left, sl.next);
    }

    out.reserve(out.size() + syms.size());
    for (int idx = 0; idx >= 0; idx = syms[static_cast<size_t>(idx)].next) {
        const auto &s = syms[static_cast<size_t>(idx)];
        if (s.len == 0) continue;
        const std::string_view piece = normView.substr(s.start, s.len);
        const int id = findPiece(piece);
        if (id >= 0 && mTypes[static_cast<size_t>(id)] != PieceType::Unknown) {
            out.push_back(id);
        } else {
            for (char c : piece) {
                const int bt = mByteToken[static_cast<unsigned char>(c)];
                out.push_back(bt >= 0 ? bt : mUnkId);
            }
        }
    }
    return out;
}

}  // namespace sblm
