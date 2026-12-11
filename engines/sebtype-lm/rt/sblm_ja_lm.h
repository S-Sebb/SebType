// SebType's Japanese model on sebtype-rt (.sblm): drop-in API match to engines/sebtype-lm/ja_lm.h.
// Not thread-safe: one thread at a time. Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <string>
#include <utility>
#include <vector>

#include "sblm_model.h"

namespace sblm_ja_lm {

constexpr size_t kMaxInput = 64;

struct Profile {
    enum Step { Prefix, Advance, BeamNorm, BeamDecode, BeamCache, BranchCache, BranchDecode, ScoreNorm, Steps };
    static constexpr const char *names[Steps] = {"prefix", "advance", "beam_norm", "beam_decode", "beam_cache",
                                                 "branch_cache", "branch_decode", "score_norm"};
    double us[Steps] = {};
    int decodes = 0, tokens = 0;
};

struct Text {
    std::string text;
    float logProb;
};

class Model {
public:
    explicit Model(const std::string &path, int threads = 1, bool polling = false,
                   int64_t offset = 0, int64_t length = 0);
    ~Model() = default;
    Model(const Model &) = delete;
    Model &operator=(const Model &) = delete;

    void prime(const std::string &context);
    std::vector<float> score(const std::string &context, const std::string &typed,
                             const std::vector<std::string> &texts);
    std::vector<float> scoreFast(const std::string &context, const std::string &typed,
                                 const std::vector<std::string> &texts);
    std::vector<Text> generate(const std::string &context, const std::string &typed, int width, int maxChars);
    std::vector<float> plain(const std::string &context, const std::vector<std::string> &texts);
    std::vector<Text> nextWords(const std::string &context, size_t n);
    std::vector<Text> nextWordsFast(const std::string &context, const std::vector<std::string> &candidates, size_t n);

    const sblm::Model &rawModel() const { return mModel; }
    const sblm::Session &session() const { return *mSession; }

    Profile profile;
    std::function<bool()> stale;

private:
    std::vector<int> tokenize(const std::string &text) const;
    std::vector<int> contextTokens(const std::string &context) const;
    std::vector<int> typedTokens(const std::string &typed) const;
    std::vector<int> examplePrefix(const std::string &context, const std::string &typed) const;
    std::vector<float> advance(const std::vector<int> &prefix);
    void clearBranches();
    void resetState();
    void decodeExample(const std::vector<int> &prefix, const std::vector<std::vector<int>> &followers);
    std::vector<float> pathScores(const std::vector<std::vector<int>> &paths);
    float logNorm(const float *logits) const;
    float logEnd(const float *logits) const;

    sblm::Model mModel;
    std::unique_ptr<sblm::Session> mSession;
    int mVocabSize = 0;
    int mT = -1, mS = -1, mE = -1, mB = -1, mBos = -1;
    std::vector<int> mJa;
    std::vector<int> mStandaloneJa;

    std::vector<int> mCached;
    std::vector<int32_t> mCachedCells;
    std::vector<int32_t> mBranchCells;

    struct Node {
        int32_t cell;
        float norm;
        std::vector<float> logits;
    };
    std::vector<int> mExample;
    std::map<std::vector<int>, Node> mNodes;
    std::vector<std::vector<int>> mGuesses;
    std::pair<size_t, std::vector<Text>> mEmptyWords;
};

}  // namespace sblm_ja_lm
