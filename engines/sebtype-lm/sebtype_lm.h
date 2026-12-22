// SebType's English model (tools/english-lm) on sebtype-rt (.sblm): next words, and how likely each of the
// decoder's candidates is the word meant by the letters typed so far. Apache-2.0, SebType.
#pragma once

#include <cstdint>
#include <map>
#include <memory>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "sblm_model.h"

namespace sebtype_lm {

struct Word {
    std::string word;
    float logProb;
};

// What Model::score() read each word's pieces from, for tools/english-lm/parity.py to read the same tokens
// with the checkpoint (#609): the prompt up to the hint's <S>, and per word its pieces and their log
// probabilities summed, without its ending or a share.
struct PieceScores {
    std::vector<int> prompt;
    std::vector<std::vector<int>> pieces;
    std::vector<float> logProbs;
};

class Model {
public:
    // Loads the .sblm model at PATH (optionally a [OFFSET, OFFSET+LENGTH) byte slice for zero-copy APK mmap);
    // the model runs on THREADS threads.
    explicit Model(const std::string &path, int threads = 1, bool polling = false,
                   int64_t offset = 0, int64_t length = 0);
    ~Model() = default;
    Model(const Model &) = delete;
    Model &operator=(const Model &) = delete;

    // The N likeliest words to follow CONTEXT (the text before the cursor), best first, one per spelling
    // whatever its case.
    std::vector<Word> nextWords(const std::string &context, size_t n);

    // For each of WORDS, the log probability that it is the word meant by TYPED (the letters typed, any
    // case) after CONTEXT. Words are scored as they would show: in capitals if TYPED is, else capitalised where
    // a sentence starts or TYPED is. TYPED_IS_WORD: TYPED is a dictionary word, which a contraction of its
    // letters may not outscore by more than the context allows.
    // AS_TYPED, if given and TYPED is a word: each word's log probability read after TYPED's letters as its
    // hint, as all but a contraction of them are read, before that contraction and TYPED share their odds.
    // TYPED_KEPT: TYPED stays whatever it scores (a learned word), so where it ends isn't read unless a
    // contraction shares with it. TYPED_END, if given: the part of TYPED's score that is its ending there.
    // PIECE_SCORES, if given: the tokens each word was read from and their raw scores.
    std::vector<float> score(const std::string &context, const std::string &typed,
                             const std::vector<std::string> &words, bool typedIsWord,
                             std::vector<float> *asTyped = nullptr, bool typedKept = false,
                             float *typedEnd = nullptr, PieceScores *pieceScores = nullptr);

    // Plain-context log probability of each word in WORDS following CONTEXT (no typo hint), including its
    // word-ending probability. Used for 9-key / T9 disambiguation where all candidates match the same keys.
    std::vector<float> scoreInContext(const std::string &context, const std::vector<std::string> &words);

    // Configures the anchored hysteresis context window in characters (defaults: 450..900).
    void setContextBudget(size_t minChars, size_t maxChars);

    // The part of CONTEXT read by the model: line breaks normalized to sentence boundaries (". " / "." when
    // not already punctuated, else " "), keeping the last [minChars..maxChars] characters from a word's start,
    // anchored at the previous window's start while that stays within budget (#359, #815).
    std::string window(const std::string &context) const;

    const sblm::Model &rawModel() const { return mModel; }
    const sblm::Session &session() const { return *mSession; }
    // Releases unused KV/Canon arena pages and temporary scratch buffers while preserving cached context.
    void trim();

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

    // What is read from a row of logits, in one pass over the vocabulary: its normaliser,
    // log P(the word before ends here), and the likeliest piece continuing that word (-1 if none).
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
    int mTypo = -1, mSep = -1;          // <T> and <S>: a correction example's start and its word's start
    std::vector<int> mLetter;            // the piece of each letter a-z and the apostrophe, as typed
    std::vector<bool> mEndsWord;         // pieces that can't continue a word: a new word, punctuation, </s>
    std::vector<bool> mWordStart;        // pieces that start a word with a letter: next-word candidates
    std::vector<std::string> mText;      // each piece's text, "▁" as a space

    std::vector<int> mCached;            // the tokens cached on the main trunk
    std::vector<int32_t> mCachedCells;   // corresponding KV cells for mCached
    std::vector<int32_t> mBranchCells;   // temporary KV cells allocated by branch()
    std::vector<float> mBranchLogits;
    std::vector<int> mBranchLogitSlot;   // node index -> logit row index (-1 if not read)
    size_t mMinContextChars = 450;
    size_t mMaxContextChars = 900;
    std::string mWindow;                 // the last window read
};

// The keyboard's strip and autocorrection from the decoder's candidates and the model's scores.
constexpr size_t kScoredCandidates = 6;
constexpr size_t kScoredCandidatesWithContext = 8;
inline size_t scoredLimit(std::string_view context) {
    return context.find_first_not_of(" \t\r\n") != std::string_view::npos
               ? kScoredCandidatesWithContext
               : kScoredCandidates;
}
struct Candidate {
    std::string word;
    float decoderScore;    // the decoder's normalised score for the typed letters
    bool learned = false;  // the typed letters start it, and only the user's learned or personal words have it
};
struct Ranked {
    std::vector<std::string> strip;  // best first, without the typed word itself
    std::string committed;           // what a space commits: the correction, or the typed word
};
// The words rank() asks the model about: the decoder's first candidates and the typed word, last.
std::vector<std::string> rankedWords(const std::string &typed, const std::vector<Candidate> &candidates,
                                     size_t maxCandidates = kScoredCandidates);
// CANDIDATES: the decoder's, best first, the typed word among them if the dictionary has it (TYPED_IS_WORD).
// LOG_PROBS and AS_TYPED: Model::score for rankedWords(). TYPED_IS_LEARNED: the typed word is one the user's
// learned or personal words have and the dictionary doesn't, which a space keeps as typed. TYPED_END: Model::
// score's.
Ranked decide(const std::string &typed, const std::vector<Candidate> &candidates, bool typedIsWord,
              const std::vector<float> &logProbs, bool typedIsLearned = false,
              const std::vector<float> &asTyped = {}, float typedEnd = 0,
              size_t maxCandidates = kScoredCandidates);
inline Ranked rank(Model &model, const std::string &context, const std::string &typed,
                   const std::vector<Candidate> &candidates, bool typedIsWord, bool typedIsLearned = false) {
    std::vector<float> asTyped;
    float typedEnd = 0;
    const size_t limit = scoredLimit(context);
    const auto logProbs = model.score(context, typed, rankedWords(typed, candidates, limit), typedIsWord, &asTyped,
                                      typedIsLearned, &typedEnd);
    return decide(typed, candidates, typedIsWord, logProbs, typedIsLearned, asTyped, typedEnd, limit);
}

}  // namespace sebtype_lm
