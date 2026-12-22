// SebType's Chinese model on sebtype-rt (.sblm). Apache-2.0, SebType.
#include "zh_lm.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <optional>
#include <stdexcept>

namespace zh_lm {
namespace {

constexpr int CELLS = 768;
constexpr size_t TREE_MAX = 240;
constexpr int NEXT_FIRST = 8;
constexpr int NEXT_BEAM = 6;
constexpr int NEXT_MAX = 4;

char32_t codepoint(const std::string &s) {
    size_t pos = 0;
    return sblm_cjk::nextCodepoint(s, pos);
}

bool han(char32_t c) { return (c >= 0x3400 && c <= 0x4dbf) || (c >= 0x4e00 && c <= 0x9fff); }

struct Timer {
    Timer(double &slot) : slot(slot) {}
    double &slot;
    std::chrono::steady_clock::time_point start = std::chrono::steady_clock::now();
    ~Timer() {
        slot += std::chrono::duration<double, std::micro>(std::chrono::steady_clock::now() - start).count();
    }
};

float logSigmoid(float x) { return x >= 0 ? -std::log1p(std::exp(-x)) : x - std::log1p(std::exp(x)); }

// Zero-allocation top-K selection over `pool` with exact tie-breaking (smaller token id wins).
size_t selectTopK(const std::vector<int> &pool, const float *l, size_t k, int *outIdx) {
    if (k == 0) return 0;
    size_t n = 0;
    for (int t : pool) {
        const float v = l[t];
        if (n < k) {
            size_t j = n++;
            while (j > 0 && (v > l[outIdx[j - 1]] || (v == l[outIdx[j - 1]] && t < outIdx[j - 1]))) {
                outIdx[j] = outIdx[j - 1];
                --j;
            }
            outIdx[j] = t;
        } else {
            const int last = outIdx[k - 1];
            const float lv = l[last];
            if (v > lv || (v == lv && t < last)) {
                size_t j = k - 1;
                while (j > 0 && (v > l[outIdx[j - 1]] || (v == l[outIdx[j - 1]] && t < outIdx[j - 1]))) {
                    outIdx[j] = outIdx[j - 1];
                    --j;
                }
                outIdx[j] = t;
            }
        }
    }
    return n;
}

}  // namespace

Model::Model(const std::string &path, int threads, bool polling, int64_t offset, int64_t length) {
    if (!mModel.openFile(path, offset, length)) {
        throw std::runtime_error("sblm-zh-lm: can't load " + path);
    }
    const auto &tok = mModel.tokenizer();
    mVocabSize = tok.vocabSize();
    mBos = tok.bosId();
    mT = tok.tokTId();
    mS = tok.tokSId();
    mE = tok.tokEId();
    mB = tok.tokBId();
    if (mBos < 0 || mT < 0 || mS < 0 || mE < 0 || mB < 0) {
        throw std::runtime_error("sblm-zh-lm: missing special tokens (<T>/<S>/<E>/<B>/<s>)");
    }
    for (char c = 'a'; c <= 'z'; ++c) {
        const std::string s(1, c);
        const int id = tok.findPiece(s);
        if (id < 0) throw std::runtime_error("sblm-zh-lm: missing letter piece " + s);
        mLetter.push_back(id);
    }
    for (int t = 0; t < mVocabSize; ++t) {
        if (tok.isControl(t) || t == mT || t == mS || t == mE || t == mB) continue;
        const std::string &txt = tok.pieceText(t);
        if (txt.size() == 3 && han(codepoint(txt))) {
            mHan.push_back(t);
        }
    }
    mSession = std::make_unique<sblm::Session>(mModel, threads, polling, CELLS);
    const size_t maxText = maxContextTokens() > 1 ? maxContextTokens() - 1 : 0;
    mCtxWindow.setBudget(128, 256, maxText);
}

size_t Model::maxContextTokens() const {
    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    return maxCtx > MAX_LETTERS + 48 ? std::min<size_t>(384, maxCtx - MAX_LETTERS - 48)
                                     : (maxCtx > 16 ? maxCtx / 2 : 1);
}

void Model::setContextBudget(size_t minChars, size_t maxChars) {
    const size_t maxText = maxContextTokens() > 1 ? maxContextTokens() - 1 : 0;
    mCtxWindow.setBudget(minChars, maxChars, maxText);
}

std::string Model::window(const std::string &context) const {
    return mCtxWindow.window(context);
}

std::vector<int> Model::tokenize(const std::string &text) const {
    return mModel.tokenizer().encodeChar(text, false);
}

std::vector<int> Model::contextTokens(const std::string &context) {
    return mCtxWindow.tokenizeClamped(context, mBos, maxContextTokens(),
                                      [this](const std::string &s) { return tokenize(s); });
}

void Model::clearBranches() {
    mSession->freeCells(mBranchCells);
    mBranchCells.clear();
    mExample.clear();
    mNodes.clear();
}

void Model::trim() {
    clearBranches();
    mBranchCells.shrink_to_fit();
    mSession->trim();
}

void Model::resetState() {
    mSession->reset();
    mCached.clear();
    mCachedCells.clear();
    mBranchCells.clear();
    mExample.clear();
    mNodes.clear();
    mCtxWindow.clear();
}

std::vector<float> Model::advance(const std::vector<int> &prefix) {
    Timer timer{profile.us[Profile::Advance]};
    clearBranches();
    size_t keep = 0;
    while (keep < mCached.size() && keep < prefix.size() && mCached[keep] == prefix[keep]) ++keep;
    keep = std::min(keep, prefix.size() - 1);  // re-evaluate last token for its logits
    for (size_t i = keep; i < mCachedCells.size(); ++i) mSession->freeCell(mCachedCells[i]);
    mCached.resize(keep);
    mCachedCells.resize(keep);

    std::vector<sblm::Session::BatchItem> batch;
    batch.reserve(prefix.size() - keep);
    int32_t parent = keep > 0 ? mCachedCells[keep - 1] : -1;
    for (size_t i = keep; i < prefix.size(); ++i) {
        const int32_t cell = mSession->allocCell(prefix[i], parent);
        if (cell < 0) {
            resetState();
            throw std::runtime_error("sblm-zh-lm: KV-tree arena full in advance()");
        }
        mCached.push_back(prefix[i]);
        mCachedCells.push_back(cell);
        batch.push_back({cell, i + 1 == prefix.size()});
        parent = cell;
    }
    std::vector<float> logits;
    profile.decodes++;
    profile.tokens += static_cast<int>(batch.size());
    if (mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), logits) != 1) {
        resetState();
        throw std::runtime_error("sblm-zh-lm: evalBatch failed in advance()");
    }
    return logits;
}

void Model::ensureLetters(const std::vector<int> &ctx, const std::string &typed) {
    Timer timer{profile.us[Profile::Advance]};
    if (mCached.size() < ctx.size() || !std::equal(ctx.begin(), ctx.end(), mCached.begin())) {
        advance(ctx);
    }
    std::vector<int> want = ctx;
    want.push_back(mT);
    for (char c : typed.substr(0, MAX_LETTERS))
        if (c >= 'a' && c <= 'z') want.push_back(mLetter[static_cast<size_t>(c - 'a')]);

    size_t keep = ctx.size();
    while (keep < mCached.size() && keep < want.size() && mCached[keep] == want[keep]) ++keep;
    if (keep == want.size() && mCached.size() == want.size()) return;
    clearBranches();
    if (mCached.size() > keep) {
        for (size_t i = keep; i < mCachedCells.size(); ++i) mSession->freeCell(mCachedCells[i]);
        mCached.resize(keep);
        mCachedCells.resize(keep);
    }
    if (keep == want.size()) return;

    // Batch all new letters into a single evalBatch(..., needLogits=false) call.
    std::vector<sblm::Session::BatchItem> batch;
    batch.reserve(want.size() - keep);
    int32_t parent = keep > 0 ? mCachedCells[keep - 1] : -1;
    for (size_t i = keep; i < want.size(); ++i) {
        const int32_t cell = mSession->allocCell(want[i], parent);
        if (cell < 0) {
            resetState();
            throw std::runtime_error("sblm-zh-lm: arena full in ensureLetters()");
        }
        mCached.push_back(want[i]);
        mCachedCells.push_back(cell);
        batch.push_back({cell, false});
        parent = cell;
    }
    std::vector<float> unused;
    profile.decodes++;
    profile.tokens += static_cast<int>(batch.size());
    if (mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), unused) < 0) {
        resetState();
        throw std::runtime_error("sblm-zh-lm: evalBatch failed in ensureLetters()");
    }
}

void Model::decodeExample(const std::vector<int> &prefix, const std::vector<std::vector<int>> &followers,
                          bool allowAside) {
    std::optional<Timer> timer{{profile.us[Profile::BranchCache]}};
    // Build deduplicated candidate trie (skip paths that would exceed max_ctx or TREE_MAX)
    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    const size_t maxFollowerLen = (maxCtx > prefix.size()) ? (maxCtx - prefix.size()) : 0;
    std::map<std::vector<int>, size_t> at;
    std::vector<std::vector<int>> paths;
    std::vector<int> parentIdx;
    for (const auto &f : followers) {
        if (f.empty() || f.size() > maxFollowerLen) continue;
        size_t added = 0;
        for (size_t n = 1; n <= f.size(); ++n) added += !at.count({f.begin(), f.begin() + static_cast<std::ptrdiff_t>(n)});
        if (paths.size() + added > TREE_MAX) continue;
        std::vector<int> path;
        int prev = -1;
        for (int t : f) {
            path.push_back(t);
            auto [it, inserted] = at.emplace(path, paths.size());
            if (inserted) {
                paths.push_back(path);
                parentIdx.push_back(prev);
            }
            prev = static_cast<int>(it->second);
        }
    }

    size_t keep = 0;
    while (keep < mCached.size() && keep < prefix.size() && mCached[keep] == prefix[keep]) ++keep;
    keep = std::min(keep, prefix.size() - 1);
    const bool aside = allowAside && !paths.empty() && keep + 1 == prefix.size() && mCached.size() > prefix.size();

    clearBranches();
    if (!aside) {
        for (size_t i = keep; i < mCachedCells.size(); ++i) mSession->freeCell(mCachedCells[i]);
        mCached.resize(keep);
        mCachedCells.resize(keep);
    }

    std::vector<sblm::Session::BatchItem> batch;
    batch.reserve((prefix.size() - keep) + paths.size());

    int32_t rootCell = keep > 0 ? mCachedCells[keep - 1] : -1;
    for (size_t i = keep; i < prefix.size(); ++i) {
        const int32_t c = mSession->allocCell(prefix[i], rootCell);
        if (c < 0) {
            resetState();
            throw std::runtime_error("sblm-zh-lm: arena full for prefix");
        }
        if (aside) {
            mBranchCells.push_back(c);
        } else {
            mCached.push_back(prefix[i]);
            mCachedCells.push_back(c);
        }
        batch.push_back({c, i + 1 == prefix.size()});
        rootCell = c;
    }

    std::vector<int32_t> treeCells(paths.size(), -1);
    for (size_t i = 0; i < paths.size(); ++i) {
        const int32_t parent = parentIdx[i] < 0 ? rootCell : treeCells[static_cast<size_t>(parentIdx[i])];
        const int32_t c = mSession->allocCell(paths[i].back(), parent);
        if (c < 0) {
            resetState();
            throw std::runtime_error("sblm-zh-lm: arena full for candidate tree");
        }
        mBranchCells.push_back(c);
        treeCells[i] = c;
        batch.push_back({c, true});
    }

    timer.emplace(profile.us[Profile::BranchDecode]);
    std::vector<float> logits;
    profile.decodes++;
    profile.tokens += static_cast<int>(batch.size());
    const int nLogits = mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), logits);
    if (nLogits != static_cast<int>(1 + paths.size())) {
        resetState();
        throw std::runtime_error("sblm-zh-lm: evalBatch failed in decodeExample()");
    }

    timer.emplace(profile.us[Profile::ScoreNorm]);
    auto makeNode = [&](const float *l, int32_t cell) {
        return Node{cell, logNorm(l), std::vector<float>(l, l + mVocabSize)};
    };
    mNodes.emplace(std::vector<int>{}, makeNode(logits.data(), rootCell));
    for (size_t i = 0; i < paths.size(); ++i) {
        const float *l = logits.data() + (i + 1) * static_cast<size_t>(mVocabSize);
        mNodes.emplace(paths[i], makeNode(l, treeCells[i]));
    }
    mExample = prefix;
}

float Model::logNorm(const float *logits) const {
    const int split = (mB >= 0 && mB < mVocabSize) ? mB : mVocabSize;
    float top = -INFINITY;
    for (int t = 0; t < split; ++t) top = std::max(top, logits[t]);
    for (int t = split + 1; t < mVocabSize; ++t) top = std::max(top, logits[t]);
    float sum = 0.0f;
    // exp(-18) ~= 1.5e-8 < float32 ULP for sum >= 1.0; skips ~95% of expf calls with negligible error (< 0.0002).
    const float cutoff = top - 18.0f;
    for (int t = 0; t < split; ++t) {
        if (logits[t] > cutoff) sum += std::exp(logits[t] - top);
    }
    for (int t = split + 1; t < mVocabSize; ++t) {
        if (logits[t] > cutoff) sum += std::exp(logits[t] - top);
    }
    return top + std::log(sum);
}

float Model::logEnd(const float *logits) const { return logSigmoid(logits[mB]); }

std::vector<float> Model::score(const std::string &context, const std::string &typed,
                                const std::vector<std::string> &texts) {
    std::optional<Timer> timer{{profile.us[Profile::Prefix]}};
    const auto ctx = contextTokens(context);
    std::vector<int> prefix = ctx;
    prefix.push_back(mT);
    for (char c : typed.substr(0, MAX_LETTERS))
        if (c >= 'a' && c <= 'z') prefix.push_back(mLetter[static_cast<size_t>(c - 'a')]);
    prefix.push_back(mS);
    ensureLetters(ctx, typed);
    std::vector<std::vector<int>> pieces, followers;
    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    const size_t maxCandLen = (maxCtx > prefix.size()) ? (maxCtx - prefix.size()) : 0;
    for (const auto &text : texts) {
        auto p = tokenize(text);
        if (p.size() + 1 <= maxCandLen) followers.push_back(p);
        p.push_back(mE);
        pieces.push_back(std::move(p));
    }
    const bool samePrefix = !mGuessesPrefix.empty() && prefix == mGuessesPrefix;
    const bool extendsPrev = mGuessesPrefix.size() >= 2 && prefix.size() > mGuessesPrefix.size() &&
                             std::equal(mGuessesPrefix.begin(), mGuessesPrefix.end() - 1, prefix.begin());
    if (!extendsPrev && !samePrefix) {
        mGuesses.clear();
        mGuessesPrefix.clear();
    }
    if (extendsPrev) {
        for (const auto &g : mGuesses)
            if (std::find(followers.begin(), followers.end(), g) == followers.end()) followers.push_back(g);
    }
    timer.reset();
    decodeExample(prefix, followers, false);
    return pathScores(pieces);
}

std::vector<float> Model::plain(const std::string &context, const std::vector<std::string> &texts) {
    if (texts.empty()) return {};
    std::optional<Timer> timer{{profile.us[Profile::Prefix]}};
    const std::vector<int> prefix = contextTokens(context);
    std::vector<std::vector<int>> pieces;
    pieces.reserve(texts.size());
    for (const auto &text : texts) pieces.push_back(tokenize(text));

    timer.emplace(profile.us[Profile::BranchCache]);
    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    const size_t maxFollowerLen = (maxCtx > prefix.size()) ? (maxCtx - prefix.size()) : 0;
    // Only evaluate strict prefixes p[0..len-2]: the final token's logits are never queried in plain().
    std::map<std::vector<int>, size_t> at;
    std::vector<std::vector<int>> paths;
    std::vector<int> parentIdx;
    std::vector<bool> omitted(pieces.size(), false);
    for (size_t ci = 0; ci < pieces.size(); ++ci) {
        const auto &p = pieces[ci];
        if (p.empty()) continue;
        if (p.size() > maxFollowerLen) {
            omitted[ci] = true;
            continue;
        }
        const size_t flen = p.size() - 1;
        if (flen == 0) continue;
        size_t added = 0;
        for (size_t n = 1; n <= flen; ++n) {
            added += !at.count({p.begin(), p.begin() + static_cast<std::ptrdiff_t>(n)});
        }
        if (paths.size() + added > TREE_MAX) {
            omitted[ci] = true;
            continue;
        }
        std::vector<int> path;
        int prev = -1;
        for (size_t n = 0; n < flen; ++n) {
            path.push_back(p[n]);
            auto [it, inserted] = at.emplace(path, paths.size());
            if (inserted) {
                paths.push_back(path);
                parentIdx.push_back(prev);
            }
            prev = static_cast<int>(it->second);
        }
    }

    const size_t rootIdx = paths.size();
    std::vector<std::vector<std::pair<size_t, int>>> queries(rootIdx + 1);
    std::vector<float> out(pieces.size(), 0.0f);
    for (size_t ci = 0; ci < pieces.size(); ++ci) {
        if (omitted[ci]) {
            out[ci] = -INFINITY;
            continue;
        }
        const auto &p = pieces[ci];
        size_t nodeIdx = rootIdx;
        std::vector<int> path;
        for (size_t j = 0; j < p.size(); ++j) {
            queries[nodeIdx].push_back({ci, p[j]});
            if (j + 1 < p.size()) {
                path.push_back(p[j]);
                auto it = at.find(path);
                if (it == at.end()) {
                    out[ci] = -INFINITY;
                    break;
                }
                nodeIdx = it->second;
            }
        }
    }

    size_t keep = 0;
    while (keep < mCached.size() && keep < prefix.size() && mCached[keep] == prefix[keep]) ++keep;
    keep = std::min(keep, prefix.size() - 1);
    const bool aside = keep + 1 == prefix.size() && mCached.size() > prefix.size();

    clearBranches();
    if (!aside) {
        for (size_t i = keep; i < mCachedCells.size(); ++i) mSession->freeCell(mCachedCells[i]);
        mCached.resize(keep);
        mCachedCells.resize(keep);
    }

    std::vector<sblm::Session::BatchItem> batch;
    batch.reserve((prefix.size() - keep) + paths.size());
    std::vector<size_t> logitNodeOrder;
    logitNodeOrder.reserve(1 + paths.size());

    int32_t rootCell = keep > 0 ? mCachedCells[keep - 1] : -1;
    for (size_t i = keep; i < prefix.size(); ++i) {
        const int32_t c = mSession->allocCell(prefix[i], rootCell);
        if (c < 0) {
            resetState();
            throw std::runtime_error("sblm-zh-lm: arena full in plain() prefix");
        }
        if (aside) {
            mBranchCells.push_back(c);
        } else {
            mCached.push_back(prefix[i]);
            mCachedCells.push_back(c);
        }
        const bool need = (i + 1 == prefix.size()) && !queries[rootIdx].empty();
        batch.push_back({c, need});
        if (need) logitNodeOrder.push_back(rootIdx);
        rootCell = c;
    }

    std::vector<int32_t> treeCells(paths.size(), -1);
    for (size_t i = 0; i < paths.size(); ++i) {
        const int32_t parent = parentIdx[i] < 0 ? rootCell : treeCells[static_cast<size_t>(parentIdx[i])];
        const int32_t c = mSession->allocCell(paths[i].back(), parent);
        if (c < 0) {
            resetState();
            throw std::runtime_error("sblm-zh-lm: arena full in plain() tree");
        }
        mBranchCells.push_back(c);
        treeCells[i] = c;
        const bool need = !queries[i].empty();
        batch.push_back({c, need});
        if (need) logitNodeOrder.push_back(i);
    }

    timer.emplace(profile.us[Profile::BranchDecode]);
    std::vector<float> logits;
    profile.decodes++;
    profile.tokens += static_cast<int>(batch.size());
    const int nLogits = mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), logits);
    if (nLogits != static_cast<int>(logitNodeOrder.size())) {
        resetState();
        throw std::runtime_error("sblm-zh-lm: evalBatch failed in plain()");
    }

    timer.emplace(profile.us[Profile::ScoreNorm]);
    for (size_t li = 0; li < logitNodeOrder.size(); ++li) {
        const size_t u = logitNodeOrder[li];
        const float *l = logits.data() + li * static_cast<size_t>(mVocabSize);
        const float norm = logNorm(l);
        for (const auto &[ci, tok] : queries[u]) {
            if (!std::isfinite(out[ci])) continue;
            out[ci] += l[tok] - norm;
            if (tok == mE) out[ci] += logEnd(l);
        }
    }
    clearBranches();
    return out;
}

std::vector<float> Model::pathScores(const std::vector<std::vector<int>> &paths) {
    Timer norms{profile.us[Profile::ScoreNorm]};
    std::vector<float> out;
    for (const auto &p : paths) {
        std::vector<int> path;
        out.push_back(0.0f);
        for (size_t j = 0; j < p.size(); ++j) {
            const auto n = mNodes.find(path);
            if (n == mNodes.end()) {
                out.back() = -INFINITY;
                break;
            }
            out.back() += n->second.logits[static_cast<size_t>(p[j])] - n->second.norm;
            if (p[j] == mE) out.back() += logEnd(n->second.logits.data());
            path.push_back(p[j]);
        }
    }
    return out;
}

void Model::prime(const std::string &context) {
    mGuesses.clear();
    mGuessesPrefix.clear();
    advance(contextTokens(context));
}

std::vector<Text> Model::generate(const std::string &context, const std::string &typed, int width, int maxChars) {
    if (width <= 0 || maxChars <= 0) return {};
    struct Beam {
        std::vector<int> tokens;
        float logProb;
        int32_t cell;
        const float *logits;
        float norm;
    };
    std::optional<Timer> timer{{profile.us[Profile::Prefix]}};
    const auto ctx = contextTokens(context);
    std::vector<int> prefix = ctx;
    prefix.push_back(mT);
    for (char c : typed.substr(0, MAX_LETTERS))
        if (c >= 'a' && c <= 'z') prefix.push_back(mLetter[static_cast<size_t>(c - 'a')]);
    prefix.push_back(mS);
    timer.reset();
    if (prefix != mExample) {
        ensureLetters(ctx, typed);
        decodeExample(prefix, {}, false);
    }

    const Node &root = mNodes.at({});
    std::vector<Beam> beams{{{}, 0.0f, root.cell, root.logits.data(), root.norm}};
    struct Done {
        std::vector<int> tokens;
        float logProb;
    };
    std::vector<Done> done;
    std::vector<std::vector<float>> stepLogits;
    std::vector<int32_t> tempCells;

    auto releaseTemp = [&] {
        mSession->freeCells(tempCells);
        tempCells.clear();
    };

    const size_t maxCtx = static_cast<size_t>(mModel.header().max_ctx);
    const int effMaxChars = std::min(maxChars, maxCtx > prefix.size() ? static_cast<int>(maxCtx - prefix.size()) : 0);
    for (int step = 0; step <= effMaxChars && !beams.empty(); ++step) {
        if (stale && stale()) {
            releaseTemp();
            mGuesses.clear();
            mGuessesPrefix.clear();
            return {};
        }
        struct Option {
            size_t beam;
            int token;
            float logProb;
        };
        timer.emplace(profile.us[Profile::BeamNorm]);
        std::vector<Option> options;
        for (size_t i = 0; i < beams.size(); ++i) {
            const float *l = beams[i].logits;
            const float norm = std::isnan(beams[i].norm) ? logNorm(l) : beams[i].norm;
            if (!beams[i].tokens.empty()) {
                done.push_back({beams[i].tokens, beams[i].logProb + l[mE] - norm + logEnd(l)});
            }
            if (step == effMaxChars) continue;
            const size_t k = std::min<size_t>(static_cast<size_t>(width), mHan.size());
            int stackTop[32];
            std::vector<int> heapTop;
            int *topBuf = stackTop;
            if (k > 32) {
                heapTop.resize(k);
                topBuf = heapTop.data();
            }
            const size_t got = selectTopK(mHan, l, k, topBuf);
            for (size_t j = 0; j < got; ++j) {
                options.push_back({i, topBuf[j], beams[i].logProb + l[topBuf[j]] - norm});
            }
        }
        std::stable_sort(options.begin(), options.end(),
                         [](const Option &a, const Option &b) { return a.logProb > b.logProb; });
        if (options.size() > static_cast<size_t>(width)) options.resize(static_cast<size_t>(width));
        std::stable_sort(done.begin(), done.end(),
                         [](const Done &a, const Done &b) { return a.logProb > b.logProb; });
        if (options.empty() ||
            (static_cast<int>(done.size()) >= width && done[static_cast<size_t>(width - 1)].logProb > options[0].logProb)) {
            break;
        }

        timer.emplace(profile.us[Profile::BeamCache]);
        std::vector<Beam> next;
        std::vector<size_t> decoded;
        std::vector<sblm::Session::BatchItem> batch;
        for (size_t j = 0; j < options.size(); ++j) {
            const Beam &parent = beams[options[j].beam];
            std::vector<int> tokens = parent.tokens;
            tokens.push_back(options[j].token);
            if (auto it = mNodes.find(tokens); it != mNodes.end()) {
                next.push_back({tokens, options[j].logProb, it->second.cell, it->second.logits.data(), it->second.norm});
                continue;
            }
            const int32_t c = mSession->allocCell(options[j].token, parent.cell);
            if (c < 0) {
                releaseTemp();
                throw std::runtime_error("sblm-zh-lm: arena full in generate()");
            }
            tempCells.push_back(c);
            next.push_back({tokens, options[j].logProb, c, nullptr, NAN});
            decoded.push_back(next.size() - 1);
            batch.push_back({c, true});
        }

        if (!batch.empty()) {
            timer.emplace(profile.us[Profile::BeamDecode]);
            profile.decodes++;
            profile.tokens += static_cast<int>(batch.size());
            stepLogits.emplace_back();
            if (mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), stepLogits.back()) !=
                static_cast<int>(batch.size())) {
                releaseTemp();
                throw std::runtime_error("sblm-zh-lm: evalBatch failed in generate()");
            }
            const float *base = stepLogits.back().data();
            for (size_t j = 0; j < decoded.size(); ++j) {
                next[decoded[j]].logits = base + j * static_cast<size_t>(mVocabSize);
            }
        }
        beams = std::move(next);
    }

    releaseTemp();
    timer.reset();
    if (done.size() > static_cast<size_t>(width)) done.resize(static_cast<size_t>(width));
    const auto &tok = mModel.tokenizer();
    std::vector<Text> out;
    mGuesses.clear();
    mGuessesPrefix = prefix;
    for (const Done &d : done) {
        std::string text;
        for (int t : d.tokens) text += tok.pieceText(t);
        out.push_back({text, d.logProb});
        mGuesses.push_back(d.tokens);
    }
    return out;
}

std::vector<Text> Model::nextWords(const std::string &context, size_t n) {
    if (n == 0) return {};
    struct Prefix {
        std::vector<int> tokens;
        float logProb;
        int32_t cell;
    };
    mGuesses.clear();
    mGuessesPrefix.clear();
    const auto ctx = contextTokens(context);
    const bool empty = ctx.size() == 1;
    if (empty && mEmptyWords.first == n) return mEmptyWords.second;

    std::vector<float> curLogits = advance(ctx);
    const int32_t rootCell = mCachedCells.back();
    std::vector<Prefix> live{{{}, 0.0f, rootCell}};
    std::vector<Text> words;
    std::vector<int32_t> tempCells;
    const auto &tok = mModel.tokenizer();

    for (int len = 1; len <= NEXT_MAX; ++len) {
        if (stale && stale()) {
            mSession->freeCells(tempCells);
            return {};
        }
        struct Option {
            size_t prefix;
            int token;
            float logProb;
        };
        std::vector<Option> options;
        for (size_t i = 0; i < live.size(); ++i) {
            const float *l = curLogits.data() + i * static_cast<size_t>(mVocabSize);
            const float goOn = live[i].tokens.empty() ? 0.0f : logSigmoid(-l[mB]);
            if (!live[i].tokens.empty()) {
                std::string text;
                for (int t : live[i].tokens) text += tok.pieceText(t);
                words.push_back({text, live[i].logProb + logEnd(l)});
            }
            const float norm = logNorm(l);
            const size_t k = std::min<size_t>(live[i].tokens.empty() ? NEXT_FIRST : 2, mHan.size());
            int topBuf[NEXT_FIRST];
            const size_t got = selectTopK(mHan, l, k, topBuf);
            for (size_t j = 0; j < got; ++j) {
                options.push_back({i, topBuf[j], live[i].logProb + goOn + l[topBuf[j]] - norm});
            }
        }
        std::stable_sort(options.begin(), options.end(),
                         [](const Option &a, const Option &b) { return a.logProb > b.logProb; });
        if (options.size() > static_cast<size_t>(NEXT_BEAM)) options.resize(static_cast<size_t>(NEXT_BEAM));
        std::stable_sort(words.begin(), words.end(),
                         [](const Text &a, const Text &b) { return a.logProb > b.logProb; });
        if (options.empty() || (words.size() >= n && words[n - 1].logProb > options[0].logProb)) break;

        std::vector<Prefix> next;
        std::vector<sblm::Session::BatchItem> batch;
        for (size_t j = 0; j < options.size(); ++j) {
            const Prefix &parent = live[options[j].prefix];
            const int32_t c = mSession->allocCell(options[j].token, parent.cell);
            if (c < 0) {
                mSession->freeCells(tempCells);
                throw std::runtime_error("sblm-zh-lm: arena full in nextWords()");
            }
            tempCells.push_back(c);
            next.push_back({parent.tokens, options[j].logProb, c});
            next.back().tokens.push_back(options[j].token);
            batch.push_back({c, true});
        }
        profile.decodes++;
        profile.tokens += static_cast<int>(batch.size());
        if (mSession->evalBatch(batch.data(), static_cast<int>(batch.size()), curLogits) !=
            static_cast<int>(batch.size())) {
            mSession->freeCells(tempCells);
            throw std::runtime_error("sblm-zh-lm: evalBatch failed in nextWords()");
        }
        live = std::move(next);
    }

    for (size_t i = 0; i < live.size(); ++i) {
        if (static_cast<int>(live[i].tokens.size()) == NEXT_MAX) {
            std::string text;
            for (int t : live[i].tokens) text += tok.pieceText(t);
            const float *l = curLogits.data() + i * static_cast<size_t>(mVocabSize);
            words.push_back({text, live[i].logProb + logEnd(l)});
        }
    }
    mSession->freeCells(tempCells);
    std::stable_sort(words.begin(), words.end(),
                     [](const Text &a, const Text &b) { return a.logProb > b.logProb; });
    if (words.size() > n) words.resize(n);
    if (empty) mEmptyWords = {n, words};
    return words;
}

}  // namespace zh_lm
