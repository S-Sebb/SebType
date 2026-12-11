// SebType's English model on sebtype-rt (.sblm): drop-in API match to engines/sebtype-lm/sebtype_lm.h.
// Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <map>
#include <memory>
#include <string>
#include <utility>
#include <vector>

#include "sblm_model.h"

namespace sblm_en_lm {

struct Word {
    std::string word;
    float logProb;
};

struct PieceScores {
    std::vector<int> prompt;
    std::vector<std::vector<int>> pieces;
    std::vector<float> logProbs;
};

class Model {
public:
    explicit Model(const std::string &path, int threads = 1, bool polling = false,
                   int64_t offset = 0, int64_t length = 0);
    ~Model() = default;
    Model(const Model &) = delete;
    Model &operator=(const Model &) = delete;

    std::vector<Word> nextWords(const std::string &context, size_t n);

    std::vector<float> score(const std::string &context, const std::string &typed,
                             const std::vector<std::string> &words, bool typedIsWord,
                             std::vector<float> *asTyped = nullptr, bool typedKept = false,
                             float *typedEnd = nullptr, PieceScores *pieceScores = nullptr);

    std::vector<float> scoreInContext(const std::string &context, const std::vector<std::string> &words);

    std::string window(const std::string &context) const;

    const sblm::Model &rawModel() const { return mModel; }
    const sblm::Session &session() const { return *mSession; }

private:
    std::vector<int> tokenize(const std::string &text, bool bos) const;
    std::vector<int> contextTokens(const std::string &context);
    std::vector<float> advance(const std::vector<int> &prefix);
    std::vector<std::vector<int>> branch(const std::vector<std::vector<int>> &followers,
                                         const std::vector<size_t> &from,
                                         const std::vector<std::vector<bool>> &read,
                                         std::vector<int32_t> *outNodeCells = nullptr);
    const float *branchLogits(int at) const;
    void dropBranches();

    struct Row {
        float top;
        float log;
        float end;
        int next;
    };
    Row row(const float *logits) const;
    static float logSoftmax(const float *logits, int token, const Row &r);

    sblm::Model mModel;
    std::unique_ptr<sblm::Session> mSession;
    int mVocabSize = 0;
    int mTypo = -1, mSep = -1;
    std::vector<int> mLetter;
    std::vector<bool> mEndsWord;
    std::vector<bool> mWordStart;
    std::vector<std::string> mText;

    std::vector<int> mCached;
    std::vector<int32_t> mCachedCells;
    std::vector<int32_t> mBranchCells;
    std::vector<float> mBranchLogits;
    std::vector<int> mBranchLogitSlot;  // node index -> logit row index (-1 if not read)
    std::string mWindow;
};

struct Candidate {
    std::string word;
    float decoderScore;
    bool learned = false;
};

struct Ranked {
    std::vector<std::string> strip;
    std::string committed;
};

std::vector<std::string> rankedWords(const std::string &typed, const std::vector<Candidate> &candidates);
Ranked decide(const std::string &typed, const std::vector<Candidate> &candidates, bool typedIsWord,
              const std::vector<float> &logProbs, bool typedIsLearned = false,
              const std::vector<float> &asTyped = {}, float typedEnd = 0);

inline Ranked rank(Model &model, const std::string &context, const std::string &typed,
                   const std::vector<Candidate> &candidates, bool typedIsWord, bool typedIsLearned = false) {
    std::vector<float> asTyped;
    float typedEnd = 0;
    const auto logProbs = model.score(context, typed, rankedWords(typed, candidates), typedIsWord, &asTyped,
                                      typedIsLearned, &typedEnd);
    return decide(typed, candidates, typedIsWord, logProbs, typedIsLearned, asTyped, typedEnd);
}

}  // namespace sblm_en_lm
