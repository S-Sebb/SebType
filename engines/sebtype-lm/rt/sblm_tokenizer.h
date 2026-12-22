// SebType zero-dependency inference runtime (sebtype-rt): char-level & SentencePiece BPE tokenizer.
// Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

#include "sblm_format.h"

namespace sblm {

class Tokenizer {
public:
    bool init(const SblmHeader &hdr, const uint8_t *vocabData, size_t vocabBytes);
    void clear();

    int vocabSize() const { return mVocabSize; }
    bool isBpe() const { return mIsBpe; }
    bool addDummyPrefix() const { return mAddDummyPrefix; }

    int bosId() const { return mBosId; }
    int eosId() const { return mEosId; }
    int unkId() const { return mUnkId; }
    int tokTId() const { return mTokTId; }
    int tokSId() const { return mTokSId; }
    int tokEId() const { return mTokEId; }
    int tokBId() const { return mTokBId; }

    std::string_view pieceRaw(int id) const { return mRaw[static_cast<size_t>(id)]; }
    const std::string &pieceText(int id) const { return mText[static_cast<size_t>(id)]; }
    PieceType pieceType(int id) const { return mTypes[static_cast<size_t>(id)]; }
    float pieceScore(int id) const { return mScores[static_cast<size_t>(id)]; }
    bool isControl(int id) const {
        const PieceType t = mTypes[static_cast<size_t>(id)];
        return t == PieceType::Control || t == PieceType::Unknown || t == PieceType::Unused;
    }

    // Returns piece id or -1 if not present.
    int findPiece(std::string_view raw) const;

    // Encode text using the model's native mode (char-level for ZH/JA, BPE for EN).
    std::vector<int> encode(std::string_view text, bool addBos = false) const;

    // Explicit mode encoders (also useful for tests).
    std::vector<int> encodeChar(std::string_view text, bool addBos = false) const;
    std::vector<int> encodeBpe(std::string_view text, bool addBos = false) const;

private:
    int mVocabSize = 0;
    bool mIsBpe = false;
    bool mAddDummyPrefix = false;
    int mBosId = -1;
    int mEosId = -1;
    int mUnkId = 0;
    int mTokTId = -1;
    int mTokSId = -1;
    int mTokEId = -1;
    int mTokBId = -1;

    std::vector<std::string_view> mRaw;
    std::vector<std::string> mText;
    std::vector<PieceType> mTypes;
    std::vector<float> mScores;
    // Open-addressed flat hash table (piece raw string_view -> vocab id; -1 = empty).
    // Replaces std::unordered_map to eliminate ~16k node mallocs per model (~1.5 MB heap saved).
    std::vector<int32_t> mHashTable;
    uint32_t mHashMask = 0;
    int mByteToken[256] = {};
};

}  // namespace sblm
