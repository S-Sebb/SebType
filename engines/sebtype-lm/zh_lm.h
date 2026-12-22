// SebType's Chinese model (tools/chinese-lm) on sebtype-rt (.sblm, #259, #264, #790): how likely each
// candidate is the text meant by the letters typed, the model's own candidates for them, and next words.
// Not thread-safe: one thread at a time. Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <string>
#include <utility>
#include <vector>

#include "cjk_context.h"
#include "sblm_model.h"

namespace zh_lm {

// The letters the model reads, at most: with the context, a candidate and its end, within the context window.
// The rest are left out.
constexpr size_t MAX_LETTERS = 64;

// Where a key's time goes (main.cpp's profile=1): microseconds per step since the last reset, and counts.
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
    // POLLING: worker threads briefly spin for the next decode instead of sleeping immediately.
    // OFFSET/LENGTH: optional byte slice inside a container file (e.g., zero-copy Android APK mmap).
    explicit Model(const std::string &path, int threads = 1, bool polling = true,
                   int64_t offset = 0, int64_t length = 0);
    ~Model() = default;
    Model(const Model &) = delete;
    Model &operator=(const Model &) = delete;

    // Configures the anchored hysteresis context window in UTF-8 characters (defaults: 128..256).
    void setContextBudget(size_t minChars, size_t maxChars);
    // Returns the normalized, windowed context string read by the model for CONTEXT.
    std::string window(const std::string &context) const;

    // Reads CONTEXT ahead, as the keyboard would when the text before the cursor changes, so the calls below
    // decode only what follows it.
    void prime(const std::string &context);
    // For each of TEXTS, log P(text, then its end, and a word ending with it | CONTEXT, the letters TYPED): the
    // model's pinyin example "context <T>typed<S>text<E>", with <B>'s chance that a word ends at its last
    // character, so that a text which stops inside a word (剪个深) scores low (#502).
    std::vector<float> score(const std::string &context, const std::string &typed,
                             const std::vector<std::string> &texts);
    // The model's own candidates for TYPED: a beam search of WIDTH from <S>, where every beam also ends at <E>,
    // best first, each with its log probability as score() would give it. After score() with the same CONTEXT
    // and TYPED, it decodes only the steps off the texts score() decoded.
    std::vector<Text> generate(const std::string &context, const std::string &typed, int width, int maxChars);
    // For each of TEXTS, log P(text | CONTEXT) as plain text, with no letters: score() alone overrates a text
    // whose first character fits the letters and the context but whose rest doesn't (剪个深 for jiangeshen),
    // as the letters leave the model no choice once it is there (#502). Call it after generate(), which
    // reuses score()'s tree.
    std::vector<float> plain(const std::string &context, const std::vector<std::string> &texts);
    // The N likeliest words (1 to 4 Han characters, ending where the model's <B> says a word ends) after CONTEXT.
    std::vector<Text> nextWords(const std::string &context, size_t n);

    const sblm::Model &rawModel() const { return mModel; }
    const sblm::Session &session() const { return *mSession; }
    // Releases unused KV/Canon arena pages and cached branch nodes while preserving trunk context.
    void trim();

    Profile profile;
    // Asked between generate()'s steps: true ends it early, with no candidates (the letters changed since).
    std::function<bool()> stale;

private:
    std::vector<int> tokenize(const std::string &text) const;
    size_t maxContextTokens() const;
    std::vector<int> contextTokens(const std::string &context);
    std::vector<float> advance(const std::vector<int> &prefix);
    // Ensures the trunk holds CTX followed by [mT, typed letters...], decoding each new letter one token at a
    // time so the KV cache is identical regardless of typing speed / skipped intermediate keystrokes (#769).
    void ensureLetters(const std::vector<int> &ctx, const std::string &typed);
    void clearBranches();
    void resetState();
    // Decodes the example PREFIX after what the cache holds of it, and FOLLOWERS after it as a tree in one
    // batch, into mNodes. ALLOW_ASIDE keeps the trunk's longer cached example intact (used only by plain()
    // right after score()).
    void decodeExample(const std::vector<int> &prefix, const std::vector<std::vector<int>> &followers,
                       bool allowAside = false);
    // Each of PATHS' log probability in the tree decodeExample() left, with <B> at an <E>; -inf for one left out.
    std::vector<float> pathScores(const std::vector<std::vector<int>> &paths);
    // log softmax over every token but <B>.
    float logNorm(const float *logits) const;
    float logEnd(const float *logits) const;  // log sigmoid of <B>'s logit: a word ends at this token

    sblm::Model mModel;
    std::unique_ptr<sblm::Session> mSession;
    int mVocabSize = 0;
    int mT = -1, mS = -1, mE = -1, mB = -1, mBos = -1;
    std::vector<int> mLetter;  // a-z
    std::vector<int> mHan;     // single-char Han pieces

    std::vector<int> mCached;
    std::vector<int32_t> mCachedCells;
    std::vector<int32_t> mBranchCells;
    sblm_cjk::ContextWindow mCtxWindow;

    // A text decoded after the example mExample, by its tokens after <S> ({} is <S> itself).
    struct Node {
        int32_t cell;
        float norm;
        std::vector<float> logits;
    };
    std::vector<int> mExample;
    std::map<std::vector<int>, Node> mNodes;
    std::vector<int> mGuessesPrefix;
    std::vector<std::vector<int>> mGuesses;
    std::pair<size_t, std::vector<Text>> mEmptyWords;
};

}  // namespace zh_lm
