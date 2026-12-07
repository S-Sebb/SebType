// SebType's Japanese model (tools/japanese-lm) on llama.cpp (#565): scores Japanese conversion
// candidates given context + canonical hiragana (plus optional trailing ASCII romaji), generates
// beam candidates, computes plain-text scores, and predicts next words. Not thread-safe: one
// thread at a time. Apache-2.0, SebType.
#pragma once

#include <functional>
#include <map>
#include <string>
#include <utility>
#include <vector>

struct ggml_threadpool;
struct llama_context;
struct llama_model;
struct llama_vocab;

namespace ja_lm {

// Maximum typed input tokens read by the model (canonical hiragana + optional trailing ASCII
// romaji): with context, candidate, and <E>, stays within the 256-token training window.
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
    // POLLING: worker threads spin for the next decode (llama.cpp's default) instead of sleeping.
    explicit Model(const std::string &path, int threads = 1, bool polling = true);
    ~Model();
    Model(const Model &) = delete;
    Model &operator=(const Model &) = delete;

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

    Profile profile;
    // Queried between generate() steps: returning true aborts early with empty output.
    std::function<bool()> stale;

private:
    std::vector<int> tokenize(const std::string &text) const;
    std::vector<int> contextTokens(const std::string &context) const;
    std::vector<int> typedTokens(const std::string &typed) const;
    std::vector<int> examplePrefix(const std::string &context, const std::string &typed) const;
    const float *advance(const std::vector<int> &prefix);
    void clearBranches();
    void release();
    void decodeExample(const std::vector<int> &prefix, const std::vector<std::vector<int>> &followers);
    std::vector<float> pathScores(const std::vector<std::vector<int>> &paths);
    float logNorm(const float *logits) const;
    float logEnd(const float *logits) const;

    llama_model *mModel = nullptr;
    llama_context *mCtx = nullptr;
    ggml_threadpool *mPool = nullptr;
    void (*mFreePool)(ggml_threadpool *) = nullptr;
    const llama_vocab *mVocab = nullptr;
    int mVocabSize = 0;
    int mT = -1, mS = -1, mE = -1, mB = -1, mBos = -1;
    std::vector<int> mJa;  // single-char Japanese pieces (Kanji, Hiragana, Katakana, ー, 々)
    std::vector<int> mStandaloneJa;  // valid standalone 1-char particles for single-pass nextWordsFast()
    std::vector<std::string> mText;
    std::map<std::string, int> mPiece;
    std::vector<int> mCached;
    int mBranches = 0;
    struct Node {
        int seq;
        float norm;
        std::vector<float> logits;
    };
    std::vector<int> mExample;
    std::map<std::vector<int>, Node> mNodes;
    std::vector<std::vector<int>> mGuesses;
    std::pair<size_t, std::vector<Text>> mEmptyWords;
};

}  // namespace ja_lm
