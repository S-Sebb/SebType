// SebType's Japanese model (tools/japanese-lm) on sebtype-rt (.sblm, #565, #790): scores Japanese conversion
// candidates given context + canonical hiragana (plus optional trailing ASCII romaji), generates beam
// candidates, computes plain-text scores, and predicts next words. Not thread-safe: one thread at a time.
// Apache-2.0, SebType.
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

namespace ja_lm {

// Maximum typed input tokens read by the model (canonical hiragana + optional trailing ASCII
// romaji): with context, candidate, and <E>, stays within the context window.
// Avoid MAX_INPUT (collides with glibc <limits.h> macro on Linux/GCC 15).
constexpr size_t kMaxInput = 64;

// Where a key's time goes: microseconds per step since last reset, and decode/token counts.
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

    // Reads CONTEXT ahead so subsequent score()/generate()/plain() calls only decode what follows.
    void prime(const std::string &context);
    // For each of TEXTS, log P(text, <E>, and word-end <B> | CONTEXT, TYPED): the model's
    // kana-input example "context <T>typed<S>text<E>", where TYPED is canonical hiragana
    // (+ optional trailing ASCII romaji). Normalization uses a float log-sum-exp with a -16.0
    // logit cutoff (terms < exp(-16) ≈ 1.1e-7 below max are skipped).
    std::vector<float> score(const std::string &context, const std::string &typed,
                             const std::vector<std::string> &texts);
    // Fast ranking variant of score() for calls not followed by generate(): avoids per-node
    // full-vocabulary copies and mNodes map allocations, and skips output projection + logNorm
    // on prefix nodes where every valid candidate takes the exact same next token (not <E>).
    // Preserves relative score differences (and ranking order) identically up to that shared
    // additive prefix constant.
    std::vector<float> scoreFast(const std::string &context, const std::string &typed,
                                 const std::vector<std::string> &texts);
    // Beam search of WIDTH from <S>, emitting Japanese candidates (Kanji, Hiragana, Katakana,
    // ー, 々), best first, each with its log probability as score() would give it. Reuses
    // score()'s decoded tree when CONTEXT and TYPED match.
    std::vector<Text> generate(const std::string &context, const std::string &typed, int width, int maxChars);
    // For each of TEXTS, log P(text | CONTEXT) as plain text with no <T> input. Decodes aside
    // when called after score() so the cached example stays intact for the next key.
    std::vector<float> plain(const std::string &context, const std::vector<std::string> &texts);
    // Top N likeliest Japanese words (1 to 6 Japanese characters ending where <B> predicts a
    // morpheme end) after CONTEXT.
    std::vector<Text> nextWords(const std::string &context, size_t n);
    // Single-pass next-word ranking after CONTEXT: runs one advance() decode (zero autoregressive
    // beam steps) to rerank CANDIDATES by first-token logit (shifted by a shared logNorm constant
    // and mild rank prior) blended with valid standalone single-character Japanese particles.
    std::vector<Text> nextWordsFast(const std::string &context, const std::vector<std::string> &candidates, size_t n);

    const sblm::Model &rawModel() const { return mModel; }
    const sblm::Session &session() const { return *mSession; }
    // Releases unused KV/Canon arena pages and cached branch nodes while preserving trunk context.
    void trim();

    Profile profile;
    // Queried between generate() steps: returning true aborts early with empty output.
    std::function<bool()> stale;

private:
    std::vector<int> tokenize(const std::string &text) const;
    size_t maxContextTokens() const;
    std::vector<int> contextTokens(const std::string &context);
    std::vector<int> typedTokens(const std::string &typed) const;
    std::vector<int> examplePrefix(const std::string &context, const std::string &typed);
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
    sblm_cjk::ContextWindow mCtxWindow;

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

}  // namespace ja_lm
