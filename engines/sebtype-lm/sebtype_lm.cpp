// SebType's English model on sebtype-rt (.sblm). Apache-2.0, SebType.
#include "sebtype_lm.h"

#include <algorithm>
#include <cctype>
#include <cmath>
#include <functional>
#include <map>
#include <set>
#include <stdexcept>

namespace sebtype_lm {
namespace {

constexpr int CELLS = 768;
constexpr size_t MAX_HINT_LETTERS = 64;
constexpr int NEXT_WORD_PIECES = 5;
constexpr int NEXT_WORD_MAX_PIECES = 4;
constexpr size_t NEXT_WORDS_SHOWN = 3;
constexpr float DECODER_WEIGHT = 1.5f;
constexpr float MIN_DECODER_SCORE = 1e-3f;
constexpr float MAX_DECODER_SCORE = 10.0f;
constexpr float MARGIN_WORD = 4.0f;
constexpr float MARGIN_NON_WORD = 10.0f;
const std::string SPACE = "\xe2\x96\x81";
const std::set<std::string> CONTRACTION_ENDS = {"t", "s", "d", "m", "ll", "re", "ve"};

bool sentenceStart(const std::string &context) {
    const auto end = context.find_last_not_of(" \t");
    return end == std::string::npos || std::string(".!?\r\n").find(context[end]) != std::string::npos;
}

std::string normalizeEnContext(const std::string &context) {
    std::string out;
    out.reserve(context.size() + 8);
    size_t i = 0;
    while (i < context.size()) {
        if (context[i] == '\n' || context[i] == '\r') {
            while (i < context.size() && (context[i] == '\n' || context[i] == '\r' || context[i] == ' ')) {
                ++i;
            }
            while (!out.empty() && out.back() == ' ') out.pop_back();
            if (!out.empty()) {
                const bool hasPunct = std::string(".!?,;:").find(out.back()) != std::string::npos;
                if (!hasPunct) out.push_back('.');
                if (i < context.size()) out.push_back(' ');
            }
        } else {
            out.push_back(context[i++]);
        }
    }
    const auto last = out.find_last_not_of(' ');
    if (last == std::string::npos) return {};
    out.erase(last + 1);
    return out;
}

std::string lower(std::string s) {
    for (char &c : s) c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
    return s;
}

const std::pair<char32_t, const char *> FOLDED[] = {
    {0xa0, " "}, {0xa8, " "}, {0xaa, "a"}, {0xaf, " "}, {0xb2, "2"}, {0xb3, "3"}, {0xb4, " "}, {0xb8, " "},
    {0xb9, "1"}, {0xba, "o"}, {0xc0, "A"}, {0xc1, "A"}, {0xc2, "A"}, {0xc3, "A"}, {0xc4, "A"}, {0xc5, "A"},
    {0xc6, "AE"}, {0xc7, "C"}, {0xc8, "E"}, {0xc9, "E"}, {0xca, "E"}, {0xcb, "E"}, {0xcc, "I"}, {0xcd, "I"},
    {0xce, "I"}, {0xcf, "I"}, {0xd1, "N"}, {0xd2, "O"}, {0xd3, "O"}, {0xd4, "O"}, {0xd5, "O"}, {0xd6, "O"},
    {0xd8, "O"}, {0xd9, "U"}, {0xda, "U"}, {0xdb, "U"}, {0xdc, "U"}, {0xdd, "Y"}, {0xdf, "ss"}, {0xe0, "a"},
    {0xe1, "a"}, {0xe2, "a"}, {0xe3, "a"}, {0xe4, "a"}, {0xe5, "a"}, {0xe6, "ae"}, {0xe7, "c"}, {0xe8, "e"},
    {0xe9, "e"}, {0xea, "e"}, {0xeb, "e"}, {0xec, "i"}, {0xed, "i"}, {0xee, "i"}, {0xef, "i"}, {0xf1, "n"},
    {0xf2, "o"}, {0xf3, "o"}, {0xf4, "o"}, {0xf5, "o"}, {0xf6, "o"}, {0xf8, "o"}, {0xf9, "u"}, {0xfa, "u"},
    {0xfb, "u"}, {0xfc, "u"}, {0xfd, "y"}, {0xff, "y"}, {0x100, "A"}, {0x101, "a"}, {0x102, "A"}, {0x103, "a"},
    {0x104, "A"}, {0x105, "a"}, {0x106, "C"}, {0x107, "c"}, {0x108, "C"}, {0x109, "c"}, {0x10a, "C"}, {0x10b, "c"},
    {0x10c, "C"}, {0x10d, "c"}, {0x10e, "D"}, {0x10f, "d"}, {0x111, "d"}, {0x112, "E"}, {0x113, "e"}, {0x114, "E"},
    {0x115, "e"}, {0x116, "E"}, {0x117, "e"}, {0x118, "E"}, {0x119, "e"}, {0x11a, "E"}, {0x11b, "e"}, {0x11c, "G"},
    {0x11d, "g"}, {0x11e, "G"}, {0x11f, "g"}, {0x120, "G"}, {0x121, "g"}, {0x122, "G"}, {0x123, "g"}, {0x124, "H"},
    {0x125, "h"}, {0x128, "I"}, {0x129, "i"}, {0x12a, "I"}, {0x12b, "i"}, {0x12c, "I"}, {0x12d, "i"}, {0x12e, "I"},
    {0x12f, "i"}, {0x130, "I"}, {0x131, "i"}, {0x132, "IJ"}, {0x133, "ij"}, {0x134, "J"}, {0x135, "j"},
    {0x136, "K"}, {0x137, "k"}, {0x139, "L"}, {0x13a, "l"}, {0x13b, "L"}, {0x13c, "l"}, {0x13d, "L"}, {0x13e, "l"},
    {0x141, "L"}, {0x142, "l"}, {0x143, "N"}, {0x144, "n"}, {0x145, "N"}, {0x146, "n"}, {0x147, "N"}, {0x148, "n"},
    {0x14c, "O"}, {0x14d, "o"}, {0x14e, "O"}, {0x14f, "o"}, {0x150, "O"}, {0x151, "o"}, {0x154, "R"}, {0x155, "r"},
    {0x156, "R"}, {0x157, "r"}, {0x158, "R"}, {0x159, "r"}, {0x15a, "S"}, {0x15b, "s"}, {0x15c, "S"}, {0x15d, "s"},
    {0x15e, "S"}, {0x15f, "s"}, {0x160, "S"}, {0x161, "s"}, {0x162, "T"}, {0x163, "t"}, {0x164, "T"}, {0x165, "t"},
    {0x168, "U"}, {0x169, "u"}, {0x16a, "U"}, {0x16b, "u"}, {0x16c, "U"}, {0x16d, "u"}, {0x16e, "U"}, {0x16f, "u"},
    {0x170, "U"}, {0x171, "u"}, {0x172, "U"}, {0x173, "u"}, {0x174, "W"}, {0x175, "w"}, {0x176, "Y"}, {0x177, "y"},
    {0x178, "Y"}, {0x179, "Z"}, {0x17a, "z"}, {0x17b, "Z"}, {0x17c, "z"}, {0x17d, "Z"}, {0x17e, "z"}, {0x17f, "s"},
    {0x2009, " "}, {0x2013, "-"}, {0x2014, "-"}, {0x2018, "'"}, {0x2019, "'"}, {0x201a, "'"}, {0x201c, "\""},
    {0x201d, "\""}, {0x201e, "\""}, {0x2026, "..."}, {0x202f, " "},
};

std::string fold(const std::string &text) {
    std::string out;
    for (size_t i = 0; i < text.size();) {
        const auto c = static_cast<unsigned char>(text[i]);
        if (c < 0x80) {
            out += text[i++];
            continue;
        }
        if (c < 0xc0) {
            i++;
            continue;
        }
        const int n = c >= 0xf0 ? 4 : c >= 0xe0 ? 3 : 2;
        char32_t cp = c & (0x3f >> (n - 1));
        for (int k = 1; k < n && i + static_cast<size_t>(k) < text.size(); k++) {
            cp = (cp << 6) | (static_cast<unsigned char>(text[i + static_cast<size_t>(k)]) & 0x3f);
        }
        i += static_cast<size_t>(n);
        const auto it = std::lower_bound(std::begin(FOLDED), std::end(FOLDED), cp,
                                         [](const auto &f, char32_t v) { return f.first < v; });
        if (it != std::end(FOLDED) && it->first == cp) out += it->second;
    }
    return out;
}

const std::string ALPHABET = "abcdefghijklmnopqrstuvwxyz'";

std::string hintLetters(const std::string &word) {
    std::string out;
    for (char c : lower(word))
        if (ALPHABET.find(c) != std::string::npos) out += c;
    return out;
}

std::string stripped(std::string s) {
    s.erase(std::remove(s.begin(), s.end(), '\''), s.end());
    return s;
}

bool common(const std::string &own) {
    static const std::set<std::string> ends = {"re", "ve", "ll", "d"};
    static const std::set<std::string> is = {"it", "he", "she", "that", "there", "here", "what", "where", "when",
                                             "why", "how", "who", "let", "this", "everyone", "everybody",
                                             "someone", "somebody", "nobody", "one"};
    const auto at = own.rfind('\'');
    const std::string stem = own.substr(0, at), end = own.substr(at + 1);
    return (end == "t" && !stem.empty() && stem.back() == 'n') || ends.count(end) || (end == "m" && stem == "i") ||
           (end == "s" && is.count(stem)) || own == "o'clock" || own == "y'all" || own == "ma'am";
}

bool contractionOf(const std::string &word, const std::string &letters) {
    const std::string own = hintLetters(fold(word));
    return word.find(' ') == std::string::npos &&
           (!std::isupper(static_cast<unsigned char>(word[0])) || word.rfind("I'", 0) == 0) &&
           own != letters && own.find('\'') != std::string::npos && stripped(own) == stripped(letters) &&
           common(own);
}

bool capitals(const std::string &w) {
    const auto upper = std::count_if(w.begin(), w.end(), [](unsigned char c) { return std::isupper(c) != 0; });
    return upper > 1 && std::none_of(w.begin(), w.end(), [](unsigned char c) { return std::islower(c) != 0; });
}

std::string lastWord(const std::string &text) {
    std::string s = text.substr(0, text.find_last_not_of(' ') + 1);
    s = s.substr(s.rfind('\n') + 1);
    return s.substr(s.rfind(' ') + 1);
}

bool shoutedText(const std::string &text) {
    const std::string last = lastWord(text);
    const std::string before = lastWord(text.substr(0, text.find_last_not_of(' ') + 1 - last.size()));
    return capitals(last) &&
           (hintLetters(before) == "i" || capitals(before) || last.find('\'') != std::string::npos);
}

}  // namespace

Model::Model(const std::string &path, int threads, bool polling, int64_t offset, int64_t length) {
    if (!mModel.openFile(path, offset, length)) {
        throw std::runtime_error("sblm-en-lm: can't load " + path);
    }
    const auto &tok = mModel.tokenizer();
    mVocabSize = tok.vocabSize();
    mTypo = tok.tokTId();
    mSep = tok.tokSId();

    std::map<std::string, int> single;
    mEndsWord.resize(static_cast<size_t>(mVocabSize));
    mWordStart.resize(static_cast<size_t>(mVocabSize));
    mText.resize(static_cast<size_t>(mVocabSize));
    for (int t = 0; t < mVocabSize; ++t) {
        const std::string text(tok.pieceRaw(t));
        if (text == "<T>") mTypo = t;
        if (text == "<S>") mSep = t;
        const bool space = text.rfind(SPACE, 0) == 0;
        const std::string word = space ? text.substr(SPACE.size()) : text;
        const bool letter = !word.empty() && std::isalpha(static_cast<unsigned char>(word[0])) != 0;
        const bool apostrophe = !word.empty() && word[0] == '\'';
        const bool control = tok.isControl(t) || t == tok.eosId();
        mEndsWord[static_cast<size_t>(t)] = space || control || !(letter || apostrophe);
        mWordStart[static_cast<size_t>(t)] = space && letter && !control;
        mText[static_cast<size_t>(t)] = (space ? " " : "") + word;
        if (!space && !control) single.emplace(word, t);
    }
    for (char c : ALPHABET) {
        const auto it = single.find(std::string(1, c));
        if (it == single.end()) throw std::runtime_error("sblm-en-lm: no piece for typed letter");
        mLetter.push_back(it->second);
    }
    if (mTypo < 0 || mSep < 0) throw std::runtime_error("sblm-en-lm: missing <T> or <S>");
    mSession = std::make_unique<sblm::Session>(mModel, threads, polling, CELLS);
}

void Model::setContextBudget(size_t minChars, size_t maxChars) {
    constexpr size_t kMaxBudgetChars = 4096;
    mMaxContextChars = std::min(maxChars, kMaxBudgetChars);
    mMinContextChars = mMaxContextChars == 0 ? 0 : std::clamp<size_t>(minChars, 1, mMaxContextChars);
}

std::vector<int> Model::tokenize(const std::string &text, bool bos) const {
    return mModel.tokenizer().encode(text, bos);
}

std::string Model::window(const std::string &context) const {
    if (mMaxContextChars == 0) return {};
    std::string line = normalizeEnContext(context);
    if (line.size() <= mMaxContextChars) return line;
    const size_t earliest = line.size() - mMaxContextChars;
    const size_t latest = line.size() - mMinContextChars;
    if (mMinContextChars < mMaxContextChars && !mWindow.empty()) {
        for (auto at = line.rfind(mWindow, latest); at != std::string::npos && at >= earliest;
             at = (at == 0 ? std::string::npos : line.rfind(mWindow, at - 1))) {
            if (at > 0 && line[at - 1] == ' ') return line.substr(at);
        }
    }
    auto space = latest > 0 ? line.rfind(' ', latest - 1) : std::string::npos;
    if (space == std::string::npos || space + 1 < earliest) space = line.find(' ', latest);
    return space == std::string::npos ? "" : line.substr(space + 1);
}

std::vector<int> Model::contextTokens(const std::string &context) {
    mWindow = window(fold(context));
    std::vector<int> toks = tokenize(mWindow, true);
    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    const size_t maxToks = maxCtx > 96 ? (maxCtx - 96) : std::max<size_t>(1, maxCtx / 2);
    if (toks.size() > maxToks) {
        const size_t targetToks = std::max<size_t>(1, (maxToks * 3) / 4);
        while (toks.size() > maxToks || (toks.size() > targetToks && mWindow.size() > mMinContextChars)) {
            const auto sp = mWindow.find(' ');
            if (sp == std::string::npos || sp + 1 >= mWindow.size()) break;
            const size_t goal = (mWindow.size() > mMinContextChars) ? targetToks : maxToks;
            const size_t excess = toks.size() > goal ? (toks.size() - goal) : 1;
            const size_t jump = std::min(mWindow.size() - 1, std::max<size_t>(sp + 1, excess));
            auto cut = mWindow.find(' ', jump);
            if (cut == std::string::npos || cut + 1 >= mWindow.size()) cut = sp;
            mWindow.erase(0, cut + 1);
            toks = tokenize(mWindow, true);
        }
        if (toks.size() > maxToks) {
            if (maxToks <= 1) {
                toks.resize(maxToks);
            } else {
                const size_t keepTail = maxToks - 1;
                toks.erase(toks.begin() + 1, toks.end() - static_cast<std::ptrdiff_t>(keepTail));
            }
        }
    }
    return toks;
}

void Model::dropBranches() {
    mSession->freeCells(mBranchCells);
    mBranchCells.clear();
    mBranchLogits.clear();
    mBranchLogitSlot.clear();
}

void Model::trim() {
    dropBranches();
    mBranchCells.shrink_to_fit();
    mBranchLogits.shrink_to_fit();
    mBranchLogitSlot.shrink_to_fit();
    mSession->trim();
}

std::vector<float> Model::advance(const std::vector<int> &prefix) {
    dropBranches();
    size_t keep = 0;
    while (keep < mCached.size() && keep < prefix.size() && mCached[keep] == prefix[keep]) ++keep;
    keep = std::min(keep, prefix.size() - 1);
    for (size_t i = keep; i < mCachedCells.size(); ++i) mSession->freeCell(mCachedCells[i]);
    mCached.resize(keep);
    mCachedCells.resize(keep);

    std::vector<sblm::Session::BatchItem> batch;
    batch.reserve(prefix.size() - keep);
    int32_t parent = keep > 0 ? mCachedCells[keep - 1] : -1;
    for (size_t i = keep; i < prefix.size(); ++i) {
        const int32_t c = mSession->allocCell(prefix[i], parent);
        if (c < 0) {
            mSession->reset();
            mCached.clear();
            mCachedCells.clear();
            throw std::runtime_error("sblm-en-lm: arena full in advance()");
        }
        mCached.push_back(prefix[i]);
        mCachedCells.push_back(c);
        batch.push_back({c, i + 1 == prefix.size()});
        parent = c;
    }
    std::vector<float> logits;
    if (mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), logits) != 1) {
        mSession->reset();
        mCached.clear();
        mCachedCells.clear();
        throw std::runtime_error("sblm-en-lm: evalBatch failed in advance()");
    }
    return logits;
}

std::vector<std::vector<int>> Model::branch(const std::vector<std::vector<int>> &followers,
                                            const std::vector<size_t> &from,
                                            const std::vector<std::vector<bool>> &read,
                                            std::vector<int32_t> *outNodeCells) {
    dropBranches();
    std::map<std::pair<size_t, std::vector<int>>, int> node;
    std::vector<std::vector<int>> index(followers.size());
    std::vector<int> tokens;
    std::vector<int32_t> parents;
    std::vector<bool> needLogits;

    for (size_t i = 0; i < followers.size(); ++i) {
        if (followers[i].empty()) continue;
        const size_t start = from.empty() ? mCached.size() : from[i];
        int32_t prevCell = start > 0 ? mCachedCells[start - 1] : -1;
        std::pair<size_t, std::vector<int>> path{start, {}};
        for (size_t j = 0; j < followers[i].size(); ++j) {
            const int t = followers[i][j];
            path.second.push_back(t);
            auto [it, added] = node.emplace(path, static_cast<int>(tokens.size()));
            if (added) {
                const int32_t c = mSession->allocCell(t, prevCell);
                if (c < 0) {
                    dropBranches();
                    throw std::runtime_error("sblm-en-lm: arena full in branch()");
                }
                mBranchCells.push_back(c);
                tokens.push_back(t);
                parents.push_back(prevCell);
                needLogits.push_back(false);
            }
            if (read[i][j]) needLogits[static_cast<size_t>(it->second)] = true;
            prevCell = mBranchCells[static_cast<size_t>(it->second)];
            index[i].push_back(it->second);
        }
    }
    if (outNodeCells) *outNodeCells = mBranchCells;
    if (tokens.empty()) return index;

    std::vector<sblm::Session::BatchItem> batch;
    batch.reserve(tokens.size());
    mBranchLogitSlot.assign(tokens.size(), -1);
    int slot = 0;
    for (size_t i = 0; i < tokens.size(); ++i) {
        batch.push_back({mBranchCells[i], needLogits[i]});
        if (needLogits[i]) mBranchLogitSlot[i] = slot++;
    }
    const int nLogits = mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), mBranchLogits);
    if (nLogits != slot) {
        dropBranches();
        throw std::runtime_error("sblm-en-lm: evalBatch failed in branch()");
    }
    return index;
}

const float *Model::branchLogits(int at) const {
    const int slot = mBranchLogitSlot[static_cast<size_t>(at)];
    return mBranchLogits.data() + static_cast<size_t>(slot) * static_cast<size_t>(mVocabSize);
}

Model::Row Model::row(const float *logits) const {
    float top = -INFINITY, topEnd = -INFINITY, nextVal = -INFINITY;
    int next = -1;
    for (int t = 0; t < mVocabSize; ++t) {
        const float v = logits[t];
        if (v > top) top = v;
        if (mEndsWord[static_cast<size_t>(t)]) {
            if (v > topEnd) topEnd = v;
        } else if (next < 0 || v > nextVal) {
            next = t;
            nextVal = v;
        }
    }
    // exp(-18) ~= 1.5e-8 < float32 ULP for sum >= 1.0; skips ~95% of 16k expf calls per row
    // while keeping end-of-word probability accurate even when topEnd << top.
    const float sumCutoff = top - 18.0f;
    const float endCutoff = topEnd - 18.0f;
    float sum = 0.0f, end = 0.0f;
    if (topEnd > sumCutoff) {
        for (int t = 0; t < mVocabSize; ++t) {
            const float v = logits[t];
            if (v > sumCutoff) {
                const float p = std::exp(v - top);
                sum += p;
                if (mEndsWord[static_cast<size_t>(t)]) end += p;
            } else if (mEndsWord[static_cast<size_t>(t)] && v > endCutoff) {
                end += std::exp(v - top);
            }
        }
        const float logSum = std::log(sum);
        return {top, logSum, std::log(end) - logSum, next};
    }
    for (int t = 0; t < mVocabSize; ++t) {
        const float v = logits[t];
        if (v > sumCutoff) sum += std::exp(v - top);
        if (mEndsWord[static_cast<size_t>(t)] && v > endCutoff) end += std::exp(v - topEnd);
    }
    const float logSum = std::log(sum);
    const float logEnd = (end > 0.0f) ? (topEnd + std::log(end) - top - logSum) : -INFINITY;
    return {top, logSum, logEnd, next};
}

float Model::logSoftmax(const float *logits, int token, const Row &r) {
    return logits[token] - r.top - r.log;
}

std::vector<Word> Model::nextWords(const std::string &context, size_t n) {
    if (n == 0) return {};
    const std::string folded = fold(context);
    const bool shouted = shoutedText(folded);
    const std::vector<float> rootLogits = advance(contextTokens(shouted ? lower(folded) : context));
    const float *logits = rootLogits.data();

    // Zero-allocation top-K scan for word-start pieces instead of collecting + partial_sorting ~10k ids.
    int firstBuf[NEXT_WORD_PIECES];
    size_t firstCount = 0;
    for (int t = 0; t < mVocabSize; ++t) {
        if (!mWordStart[static_cast<size_t>(t)]) continue;
        const float v = logits[t];
        if (firstCount < static_cast<size_t>(NEXT_WORD_PIECES)) {
            size_t j = firstCount++;
            while (j > 0 && v > logits[firstBuf[j - 1]]) {
                firstBuf[j] = firstBuf[j - 1];
                --j;
            }
            firstBuf[j] = t;
        } else if (v > logits[firstBuf[NEXT_WORD_PIECES - 1]]) {
            size_t j = static_cast<size_t>(NEXT_WORD_PIECES - 1);
            while (j > 0 && v > logits[firstBuf[j - 1]]) {
                firstBuf[j] = firstBuf[j - 1];
                --j;
            }
            firstBuf[j] = t;
        }
    }
    std::vector<int> first(firstBuf, firstBuf + firstCount);

    struct Path {
        int piece;
        int32_t cell;
        int at;
        std::string word;
        float logProb;
        int stem = -1;
    };
    std::vector<Path> paths;
    const Row start = row(logits);
    std::vector<std::vector<int>> followers;
    for (size_t i = 0; i < first.size(); ++i) {
        paths.push_back({first[i], -1, 0, mText[static_cast<size_t>(first[i])].substr(1),
                         logSoftmax(logits, first[i], start)});
        followers.push_back({first[i]});
    }
    std::vector<int32_t> nodeCells;
    const auto index = branch(followers, {}, std::vector<std::vector<bool>>(first.size(), {true}), &nodeCells);
    for (size_t i = 0; i < paths.size(); ++i) {
        paths[i].at = index[i][0];
        paths[i].cell = nodeCells[static_cast<size_t>(index[i][0])];
    }

    std::vector<Word> words;
    const size_t shown = std::min(n, NEXT_WORDS_SHOWN);
    auto nth = [&] {
        if (words.size() < shown) return -INFINITY;
        std::vector<float> lp;
        for (const Word &w : words) lp.push_back(w.logProb);
        std::nth_element(lp.begin(), lp.begin() + static_cast<std::ptrdiff_t>(shown - 1), lp.end(), std::greater<>());
        return lp[shown - 1];
    };

    std::vector<float> stepLogits;
    bool useStepLogits = false;
    for (int depth = 1; !paths.empty(); ++depth) {
        std::vector<Path> longer;
        for (const Path &p : paths) {
            const float *after = useStepLogits
                                     ? (stepLogits.data() + static_cast<size_t>(p.at) * static_cast<size_t>(mVocabSize))
                                     : branchLogits(p.at);
            const Row r = row(after);
            if (p.word.back() != '\'') words.push_back({p.word, p.logProb + r.end});
            if (r.next < 0 || depth >= NEXT_WORD_MAX_PIECES) continue;
            Path q{r.next, p.cell, 0, p.word + mText[static_cast<size_t>(r.next)],
                   p.logProb + logSoftmax(after, r.next, r), p.stem};
            if (p.word.back() != '\'') q.stem = q.logProb > words.back().logProb ? static_cast<int>(words.size()) - 1 : -1;
            if (p.word.back() == '\'' && CONTRACTION_ENDS.count(mText[static_cast<size_t>(r.next)])) {
                words.push_back({q.word, q.logProb});
                if (q.stem >= 0) words[static_cast<size_t>(q.stem)].logProb = -INFINITY;
            } else {
                longer.push_back(std::move(q));
            }
        }
        const float bar = nth();
        longer.erase(std::remove_if(longer.begin(), longer.end(), [&](const Path &p) {
                         if (p.logProb > bar) return false;
                         if (p.stem >= 0) words[static_cast<size_t>(p.stem)].logProb = -INFINITY;
                         return true;
                     }),
                     longer.end());
        paths = std::move(longer);
        if (paths.empty()) break;

        std::vector<sblm::Session::BatchItem> batch;
        batch.reserve(paths.size());
        for (size_t i = 0; i < paths.size(); ++i) {
            const int32_t c = mSession->allocCell(paths[i].piece, paths[i].cell);
            if (c < 0) {
                dropBranches();
                throw std::runtime_error("sblm-en-lm: arena full in nextWords()");
            }
            mBranchCells.push_back(c);
            paths[i].cell = c;
            paths[i].at = static_cast<int>(i);
            batch.push_back({c, true});
        }
        if (mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), stepLogits) !=
            static_cast<int>(batch.size())) {
            dropBranches();
            throw std::runtime_error("sblm-en-lm: evalBatch failed in nextWords()");
        }
        useStepLogits = true;
    }

    std::stable_sort(words.begin(), words.end(), [](const Word &a, const Word &b) { return a.logProb > b.logProb; });
    std::vector<Word> out;
    for (Word &w : words) {
        if (w.word == "i" || w.word.rfind("i'", 0) == 0) w.word[0] = 'I';
        if (shouted)
            for (char &c : w.word) c = static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
        const bool seen =
            std::any_of(out.begin(), out.end(), [&](const Word &o) { return lower(o.word) == lower(w.word); });
        if (!seen && out.size() < n && w.logProb > -INFINITY) out.push_back(w);
    }
    return out;
}

std::vector<float> Model::score(const std::string &context, const std::string &typed,
                                const std::vector<std::string> &words, bool typedIsWord,
                                std::vector<float> *asTyped, bool typedKept, float *typedEnd,
                                PieceScores *pieceScores) {
    const std::string typedText = fold(typed), folded = fold(context);
    const bool shouted = capitals(typedText), textShouted = shouted && shoutedText(folded + " " + typedText);
    const bool typedCapital = !typedText.empty() && std::isupper(static_cast<unsigned char>(typedText[0])) != 0;
    const bool capital = !textShouted && (sentenceStart(folded) || (typedCapital && !shouted));
    auto shown = [&](std::string w, bool first) {
        if (shouted && w == typedText) w = lower(w);
        if (first && capital && !w.empty()) w[0] = static_cast<char>(std::toupper(static_cast<unsigned char>(w[0])));
        return w;
    };

    std::vector<int> prefix = contextTokens(textShouted ? lower(folded) : context);
    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    prefix.push_back(mTypo);
    const size_t hintStart = prefix.size();
    const std::string letters = hintLetters(typedText);
    const size_t maxHint = std::min<size_t>(MAX_HINT_LETTERS, maxCtx > hintStart + 2 ? maxCtx - hintStart - 2 : 0);
    for (size_t li = 0; li < std::min(letters.size(), maxHint); ++li) {
        prefix.push_back(mLetter[ALPHABET.find(letters[li])]);
    }
    prefix.push_back(mSep);
    const std::vector<float> rootLogits = advance(prefix);
    const float *logits = rootLogits.data();

    struct Term {
        int after;
        int token;
    };
    std::vector<std::vector<int>> followers(words.size());
    std::vector<size_t> from(words.size(), prefix.size());
    std::vector<std::vector<Term>> terms(words.size());
    std::vector<float> out(words.size(), 0.0f);
    std::vector<size_t> contractions;
    std::vector<std::vector<int>> spelt(words.size());

    for (size_t i = 0; i < words.size(); ++i) {
        std::vector<int> &f = followers[i];
        for (size_t start = 0; start <= words[i].size();) {
            const size_t space = std::min(words[i].find(' ', start), words[i].size());
            const std::string w = shown(fold(words[i].substr(start, space - start)), start == 0);
            if (start == 0 && contractionOf(words[i], letters)) contractions.push_back(i);
            const auto pieces = tokenize(w, false);
            if (pieces.empty()) out[i] = -INFINITY;
            for (int t : pieces) terms[i].push_back({static_cast<int>(f.size()) - 1, t}), f.push_back(t);
            spelt[i].insert(spelt[i].end(), pieces.begin(), pieces.end());
            start = space + 1;
        }
    }

    const bool typedEnds = !typedKept || !contractions.empty();
    auto starts = [](const std::vector<int> &a, const std::vector<int> &b) {
        return !a.empty() && b.size() > a.size() && std::equal(a.begin(), a.end(), b.begin());
    };
    std::vector<std::set<int>> goesOn(words.size());
    for (size_t i = 0; i < words.size(); ++i)
        for (const std::vector<int> &o : spelt)
            if (starts(spelt[i], o)) goesOn[i].insert(o[spelt[i].size()]);

    auto ending = [&](size_t i, const float *l, const Row &r) {
        if (i + 1 >= words.size()) return r.end;
        float p = 0.0f;
        for (int t : goesOn[i]) p += std::exp(logSoftmax(l, t, r));
        return std::log1p(-std::min(p, 0.999f));
    };

    for (size_t i = 0; i < words.size(); ++i) {
        const bool continued = !goesOn[i].empty();
        if ((i + 1 == words.size() && typedEnds) || continued)
            terms[i].push_back({static_cast<int>(followers[i].size()) - 1, -1});
        else if (!followers[i].empty())
            followers[i].pop_back();
        if (from[i] + followers[i].size() > maxCtx) {
            followers[i].clear();
            terms[i].clear();
            out[i] = -INFINITY;
        }
    }

    auto inText = [&](const std::string &w) {
        std::vector<int> f{prefix[hintStart - 2]};
        terms.emplace_back();
        for (int t : tokenize(shown(fold(w), true), false))
            terms.back().push_back({static_cast<int>(f.size()) - 1, t}), f.push_back(t);
        terms.back().push_back({static_cast<int>(f.size()) - 1, -1});
        const size_t startAt = hintStart - 2;
        if (startAt + f.size() > maxCtx) {
            f.clear();
            terms.back().clear();
            followers.push_back(std::move(f));
            from.push_back(startAt);
            out.push_back(-INFINITY);
        } else {
            followers.push_back(std::move(f));
            from.push_back(startAt);
            out.push_back(0.0f);
        }
        return out.size() - 1;
    };

    struct Share {
        std::vector<std::pair<size_t, size_t>> capped, raised;
    };
    std::vector<Share> shares;
    if (!contractions.empty()) {
        Share s;
        for (size_t i = 0; i < words.size(); ++i)
            if (words[i].find(' ') == std::string::npos && hintLetters(fold(words[i])) == letters &&
                (typedIsWord || words[i] != typed))
                s.raised.emplace_back(i, inText(words[i]));
        if (!s.raised.empty()) {
            for (size_t i : contractions) s.capped.emplace_back(i, inText(words[i]));
            shares.push_back(std::move(s));
        }
    }
    std::map<std::string, std::vector<size_t>> sameLetters;
    for (size_t i = 0; i + 1 < words.size(); ++i)
        if (words[i].find(' ') == std::string::npos && out[i] > -INFINITY)
            sameLetters[stripped(hintLetters(fold(words[i])))].push_back(i);
    const auto apostrophe = [&](size_t i) { return words[i].find('\'') != std::string::npos; };
    for (const auto &[key, group] : sameLetters)
        if (key != stripped(letters) && std::any_of(group.begin(), group.end(), apostrophe) &&
            !std::all_of(group.begin(), group.end(), apostrophe)) {
            Share s;
            for (size_t i : group) (apostrophe(i) ? s.capped : s.raised).emplace_back(i, inText(words[i]));
            shares.push_back(std::move(s));
        }

    const Row hint = row(logits);
    std::vector<float> own(words.size(), 0.0f);
    auto add = [&](size_t i, const Term &t, const float *after, const Row &r) {
        const float lp = t.token < 0 ? ending(i, after, r) : logSoftmax(after, t.token, r);
        out[i] += lp;
        if (t.token >= 0 && i < own.size()) own[i] += lp;
    };
    for (size_t i = 0; i < terms.size(); ++i)
        for (const Term &t : terms[i])
            if (t.after < 0) add(i, t, logits, hint);

    float end = 0.0f;
    std::vector<std::vector<bool>> read;
    for (size_t i = 0; i < followers.size(); ++i) {
        read.emplace_back(followers[i].size(), false);
        for (const Term &t : terms[i])
            if (t.after >= 0) read[i][static_cast<size_t>(t.after)] = true;
    }
    const auto index = branch(followers, from, read);
    std::map<int, Row> rows;
    for (size_t i = 0; i < terms.size(); ++i)
        for (const Term &t : terms[i]) {
            if (t.after < 0) continue;
            const int at = index[i][static_cast<size_t>(t.after)];
            const float *after = branchLogits(at);
            auto it = rows.find(at);
            if (it == rows.end()) it = rows.emplace(at, row(after)).first;
            add(i, t, after, it->second);
            if (t.token < 0 && i + 1 == words.size()) end = it->second.end;
        }
    if (typedEnd) *typedEnd = end;
    if (pieceScores) *pieceScores = {prefix, spelt, own};
    const std::vector<float> hinted = out;
    if (asTyped) asTyped->assign(hinted.begin(), hinted.begin() + static_cast<std::ptrdiff_t>(words.size()));

    for (const auto &[capped, raised] : shares) {
        const auto logSum = [](const std::vector<float> &v) {
            const float top = *std::max_element(v.begin(), v.end());
            if (!std::isfinite(top)) return -INFINITY;
            float sum = 0.0f;
            for (float x : v) sum += std::exp(x - top);
            return top + std::log(sum);
        };
        std::vector<float> hints, texts;
        for (const auto &group : {capped, raised})
            for (const auto &[i, text] : group) hints.push_back(hinted[i]), texts.push_back(out[text]);
        const float both = logSum(hints), all = logSum(texts);
        if (!std::isfinite(both) || !std::isfinite(all)) continue;
        for (const auto &[c, text] : capped) out[c] = std::min(out[c], both + out[text] - all);
        std::vector<float> rh, rt;
        for (const auto &[t, text] : raised) rh.push_back(hinted[t]), rt.push_back(out[text]);
        const float rhl = logSum(rh), rtl = logSum(rt);
        if (!std::isfinite(rhl) || !std::isfinite(rtl)) continue;
        const float lift = std::max(0.0f, both + rtl - all - rhl);
        for (const auto &[t, text] : raised) out[t] = hinted[t] + lift;
    }
    out.resize(words.size());
    if (shouted && !textShouted && typedIsWord)
        for (size_t i : contractions) out[i] = -INFINITY;
    return out;
}

std::vector<float> Model::scoreInContext(const std::string &context, const std::vector<std::string> &words) {
    std::vector<float> out(words.size(), 0.0f);
    if (words.empty()) return out;
    const std::string folded = fold(context);
    const bool shouted = shoutedText(folded);
    const std::vector<int> prefix = contextTokens(shouted ? lower(folded) : context);
    const std::vector<float> rootLogits = advance(prefix);
    const float *logits = rootLogits.data();
    const Row start = row(logits);

    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    std::vector<std::vector<int>> pieces(words.size());
    for (size_t i = 0; i < words.size(); ++i) {
        for (size_t pos = 0; pos <= words[i].size();) {
            const size_t space = std::min(words[i].find(' ', pos), words[i].size());
            std::string w = fold(words[i].substr(pos, space - pos));
            if (shouted) w = lower(std::move(w));
            const auto part = tokenize(w, false);
            pieces[i].insert(pieces[i].end(), part.begin(), part.end());
            pos = space + 1;
        }
        if (pieces[i].empty() || prefix.size() + pieces[i].size() > maxCtx) {
            pieces[i].clear();
            out[i] = -INFINITY;
        } else {
            out[i] = logSoftmax(logits, pieces[i][0], start);
        }
    }

    constexpr size_t kChunk = 32;
    for (size_t base = 0; base < words.size(); base += kChunk) {
        const size_t count = std::min<size_t>(kChunk, words.size() - base);
        std::vector<std::vector<int>> followers(count);
        std::vector<std::vector<bool>> read(count);
        for (size_t k = 0; k < count; ++k) {
            const auto &p = pieces[base + k];
            if (p.empty()) continue;
            followers[k] = p;
            read[k].assign(p.size(), true);
        }
        const auto index = branch(followers, {}, read);
        std::map<int, Row> rows;
        for (size_t k = 0; k < count; ++k) {
            const auto &p = pieces[base + k];
            if (p.empty()) continue;
            for (size_t j = 1; j < p.size(); ++j) {
                const int at = index[k][j - 1];
                const float *after = branchLogits(at);
                auto it = rows.find(at);
                if (it == rows.end()) it = rows.emplace(at, row(after)).first;
                out[base + k] += logSoftmax(after, p[j], it->second);
            }
            const int endAt = index[k][p.size() - 1];
            const float *after = branchLogits(endAt);
            auto it = rows.find(endAt);
            if (it == rows.end()) it = rows.emplace(endAt, row(after)).first;
            out[base + k] += it->second.end;
        }
    }
    return out;
}

std::vector<std::string> rankedWords(const std::string &typed, const std::vector<Candidate> &candidates,
                                     size_t maxCandidates) {
    std::vector<std::string> words;
    for (const Candidate &c : candidates)
        if (c.word != typed && words.size() < maxCandidates &&
            std::find(words.begin(), words.end(), c.word) == words.end())
            words.push_back(c.word);
    words.push_back(typed);
    return words;
}

Ranked decide(const std::string &typed, const std::vector<Candidate> &candidates, bool typedIsWord,
              const std::vector<float> &logProbs, bool typedIsLearned, const std::vector<float> &asTyped,
              float typedEnd, size_t maxCandidates) {
    const auto words = rankedWords(typed, candidates, maxCandidates);
    auto decoder = [&](const std::string &word) {
        float d = 0.0f;
        for (const Candidate &c : candidates)
            if (c.word == word) d = std::max(d, c.decoderScore);
        return std::max(d, MIN_DECODER_SCORE);
    };
    const float cap = typedIsWord ? MAX_DECODER_SCORE : INFINITY;
    const float typedDecoder = std::min(decoder(typed), cap);
    std::vector<float> score(words.size());
    score.back() = logProbs.back() + DECODER_WEIGHT * std::log(typedDecoder);
    const std::string letters = hintLetters(fold(typed));
    auto contraction = [&](size_t i) { return contractionOf(words[i], letters); };
    const auto upper = [](char c) { return std::isupper(static_cast<unsigned char>(c)) != 0; };
    const bool titled = !typed.empty() && upper(typed[0]) && std::none_of(typed.begin() + 1, typed.end(), upper);
    std::vector<float> commit(words.size(), -INFINITY);
    bool contractions = false;
    for (size_t i = 0; i + 1 < words.size(); ++i) contractions |= contraction(i);
    float typedBest = logProbs.back();
    for (size_t i = 0; i + 1 < words.size(); ++i)
        if (lower(words[i]) == lower(typed)) typedBest = std::max(typedBest, logProbs[i]);
    for (size_t i = 0; i + 1 < words.size(); ++i) {
        const bool ownLetters = stripped(hintLetters(fold(words[i]))) == stripped(letters);
        score[i] = logProbs[i] + DECODER_WEIGHT * std::log(std::min(decoder(words[i]), ownLetters ? cap : MAX_DECODER_SCORE));
        if (!typedIsWord || !contraction(i)) {
            if (typedIsWord || !contractions || contraction(i)) commit[i] = score[i];
            if (!typedIsWord || lower(words[i]) != lower(typed)) commit[i] += typedEnd;
            continue;
        }
        score[i] = logProbs[i] + DECODER_WEIGHT * std::log(typedDecoder);
        if (!asTyped.empty() && logProbs[i] > typedBest) {
            commit[i] = score.back() + asTyped[i] - asTyped.back() +
                        DECODER_WEIGHT * std::log(decoder(words[i]) / typedDecoder);
            score[i] = std::max(score[i], commit[i]);
        }
    }
    std::vector<size_t> order(words.size() - 1);
    for (size_t i = 0; i < order.size(); ++i) order[i] = i;
    std::stable_sort(order.begin(), order.end(), [&](size_t a, size_t b) { return score[a] > score[b]; });
    const auto learned = [&](size_t i) {
        return std::any_of(candidates.begin(), candidates.end(),
                           [&](const Candidate &c) { return c.learned && c.word == words[i]; });
    };
    Ranked out{{}, typed};
    for (size_t i : order)
        if (!learned(i)) out.strip.push_back(words[i]);
    for (size_t i = 0; i + 1 < words.size(); ++i)
        if (learned(i)) out.strip.insert(out.strip.begin() + static_cast<std::ptrdiff_t>(std::min(i, out.strip.size())), words[i]);
    const auto best = static_cast<size_t>(std::max_element(commit.begin(), commit.end() - 1) - commit.begin());
    const bool oneLetter = std::count_if(typed.begin(), typed.end(), [](char c) { return (c & 0xc0) != 0x80; }) == 1;
    const bool sameWord = lower(words[best]) == lower(typed), recased = !oneLetter && sameWord;
    const float margin = recased && titled              ? 0.0f
                         : !typedIsWord && contractions ? 0.0f
                         : typedIsWord                  ? MARGIN_WORD
                                                        : MARGIN_NON_WORD;
    if (!order.empty() && !typedIsLearned && (!oneLetter || sameWord) &&
        commit[best] - score.back() > margin) {
        out.committed = words[best];
    }
    return out;
}

}  // namespace sebtype_lm
