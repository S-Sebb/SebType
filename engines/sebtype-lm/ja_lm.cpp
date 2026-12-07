// SebType's Japanese model on llama.cpp's public API (llama.h). Mirrors zh_lm.cpp with Japanese
// script filters (Kanji + Hiragana + Katakana + ー + 々) and canonical hiragana (+ optional
// trailing ASCII romaji) <T> inputs from tools/japanese-lm/pack.py (#565).
// Apache-2.0, SebType.
#include "ja_lm.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <map>
#include <mutex>
#include <optional>
#include <stdexcept>

#include "ggml-backend.h"
#include "ggml-cpu.h"
#include "llama.h"

namespace ja_lm {
namespace {

constexpr size_t CONTEXT_CHARS = 64;  // max field context chars before cursor (and max context tokens)
// Unified KV-cache cells shared across all sequences: the example prefix (<=64 context + <=64 typed),
// candidate tree (<=240), and beam steps stay well under 512. BATCH=256 caps logits & compute buffers
// (#264: 1,024 cells and 512 batch cost ~20 MB extra RAM).
constexpr int CELLS = 512, BATCH = 256;
constexpr size_t TREE_MAX = 240;  // candidates exceeding TREE_MAX are omitted and score -inf
constexpr int MAX_BRANCHES = 48;  // score() candidate sequences + 2*width temporary beam sequences
constexpr int NEXT_FIRST = 8;
constexpr int NEXT_BEAM = 6;
constexpr int NEXT_MAX = 6;  // covers >99.6 % of Japanese next-word targets

// Decodes one UTF-8 codepoint starting at S[POS], advancing POS; returns 0 on invalid sequence.
char32_t nextCodepoint(const std::string &s, size_t &pos) {
    if (pos >= s.size()) return 0;
    const unsigned char c = static_cast<unsigned char>(s[pos]);
    if (c < 0x80) {
        pos += 1;
        return c;
    }
    if ((c >> 5) == 0x6 && pos + 1 < s.size()) {
        const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
        if ((c1 & 0xc0) == 0x80) {
            pos += 2;
            return ((c & 0x1f) << 6) | (c1 & 0x3f);
        }
    }
    if ((c >> 4) == 0xe && pos + 2 < s.size()) {
        const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
        const unsigned char c2 = static_cast<unsigned char>(s[pos + 2]);
        if ((c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80) {
            pos += 3;
            return ((c & 0x0f) << 12) | ((c1 & 0x3f) << 6) | (c2 & 0x3f);
        }
    }
    if ((c >> 3) == 0x1e && pos + 3 < s.size()) {
        const unsigned char c1 = static_cast<unsigned char>(s[pos + 1]);
        const unsigned char c2 = static_cast<unsigned char>(s[pos + 2]);
        const unsigned char c3 = static_cast<unsigned char>(s[pos + 3]);
        if ((c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80 && (c3 & 0xc0) == 0x80) {
            pos += 4;
            return ((c & 0x07) << 18) | ((c1 & 0x3f) << 12) | ((c2 & 0x3f) << 6) | (c3 & 0x3f);
        }
    }
    pos += 1;
    return 0;
}

bool isJapanese(char32_t c) {
    return (c >= 0x3400 && c <= 0x4dbf) ||  // CJK Extension A
           (c >= 0x4e00 && c <= 0x9fff) ||  // CJK Unified Ideographs (Kanji)
           (c >= 0x3041 && c <= 0x3096) ||  // Hiragana (ぁ..ゖ)
           (c >= 0x30a1 && c <= 0x30f6) ||  // Katakana (ァ..ヶ)
           c == 0x30fc ||                   // Prolongation mark ー
           c == 0x3005;                     // Kanji iteration mark 々
}

bool isSingleJapanesePiece(const std::string &s) {
    size_t pos = 0;
    const char32_t cp = nextCodepoint(s, pos);
    return pos == s.size() && cp != 0 && isJapanese(cp);
}

bool isTypedChar(char32_t c) {
    return (c >= 0x3041 && c <= 0x3096) ||  // Hiragana
           c == 0x30fc ||                   // ー
           (c >= 'a' && c <= 'z') ||        // ASCII romaji
           c == '\'' || c == '-';           // n' / ー
}

std::string lastChars(const std::string &s, size_t n) {
    size_t i = s.size(), count = 0;
    while (i > 0 && count < n) {
        --i;
        if ((static_cast<unsigned char>(s[i]) & 0xc0) != 0x80) count++;
    }
    return s.substr(i);
}

struct Timer {
    Timer(double &slot) : slot(slot) {}
    double &slot;
    std::chrono::steady_clock::time_point start = std::chrono::steady_clock::now();
    ~Timer() { slot += std::chrono::duration<double, std::micro>(std::chrono::steady_clock::now() - start).count(); }
};

float logSigmoid(float x) { return x >= 0 ? -std::log1p(std::exp(-x)) : x - std::log1p(std::exp(x)); }

}  // namespace

Model::Model(const std::string &path, int threads, bool polling) {
    static std::once_flag backend;
    std::call_once(backend, [] {
        llama_log_set([](ggml_log_level level, const char *text, void *) {
            if (level >= GGML_LOG_LEVEL_ERROR) fputs(text, stderr);
        }, nullptr);
        llama_backend_init();
    });
    try {
        auto mp = llama_model_default_params();
        mp.n_gpu_layers = 0;
        // Read rather than mmap so ggml's repacked CPU weights do not double-count resident pages (#406).
        mp.load_mode = LLAMA_LOAD_MODE_NONE;
        mp.progress_callback = [](float, void *) { return true; };
        mModel = llama_model_load_from_file(path.c_str(), mp);
        if (!mModel) throw std::runtime_error("ja-lm: can't load " + path);
        auto cp = llama_context_default_params();
        cp.n_ctx = CELLS;
        cp.n_batch = cp.n_ubatch = BATCH;
        cp.n_seq_max = MAX_BRANCHES + 1;
        cp.n_threads = cp.n_threads_batch = threads;
        cp.kv_unified = true;
        cp.no_perf = true;
        mCtx = llama_init_from_model(mModel, cp);
        if (!mCtx) throw std::runtime_error("ja-lm: can't make a context for " + path);
        if (threads > 1) {
            ggml_backend_reg_t cpu = ggml_backend_reg_by_name("CPU");
            auto make = reinterpret_cast<decltype(&ggml_threadpool_new)>(
                ggml_backend_reg_get_proc_address(cpu, "ggml_threadpool_new"));
            mFreePool = reinterpret_cast<void (*)(ggml_threadpool *)>(
                ggml_backend_reg_get_proc_address(cpu, "ggml_threadpool_free"));
            auto params = ggml_threadpool_params_default(threads);
            if (!polling) params.poll = 0;
            mPool = make && mFreePool ? make(&params) : nullptr;
            if (mPool) llama_attach_threadpool(mCtx, mPool, nullptr);
        }
        mVocab = llama_model_get_vocab(mModel);
        mVocabSize = llama_vocab_n_tokens(mVocab);
        mBos = llama_vocab_bos(mVocab);

        static const std::vector<std::string> kStandaloneParticles = {
            "は", "が", "の", "を", "に", "で", "と", "も", "へ", "や", "か", "ね", "よ", "わ",
        };
        mText.resize(mVocabSize);
        for (int t = 0; t < mVocabSize; t++) {
            const std::string raw = llama_vocab_get_text(mVocab, t);
            mPiece.emplace(raw, t);
            char buf[64];
            const int n = llama_token_to_piece(mVocab, t, buf, sizeof buf, 0, true);
            mText[t] = n > 0 ? std::string(buf, n) : "";
            const bool control = llama_vocab_is_control(mVocab, t) || llama_vocab_is_eog(mVocab, t);
            if (!control && isSingleJapanesePiece(mText[t])) {
                mJa.push_back(t);
                if (std::find(kStandaloneParticles.begin(), kStandaloneParticles.end(), mText[t]) !=
                    kStandaloneParticles.end()) {
                    mStandaloneJa.push_back(t);
                }
            }
        }
        auto id = [&](const std::string &s) {
            auto it = mPiece.find(s);
            if (it == mPiece.end()) throw std::runtime_error("ja-lm: no piece " + s + ": not SebType's Japanese model");
            return it->second;
        };
        mT = id("<T>"), mS = id("<S>"), mE = id("<E>"), mB = id("<B>");
        if (mJa.empty()) throw std::runtime_error("ja-lm: no Japanese pieces in vocabulary");
    } catch (...) {
        release();
        throw;
    }
}

Model::~Model() { release(); }

void Model::release() {
    if (mCtx) llama_free(mCtx);
    if (mPool) mFreePool(mPool);
    if (mModel) llama_model_free(mModel);
    mCtx = nullptr;
    mPool = nullptr;
    mModel = nullptr;
}

// Character-level tokenization matching tools/japanese-lm/pack.py (one piece per character, or
// byte fallback <0xXX>, without SentencePiece's dummy space prefix).
std::vector<int> Model::tokenize(const std::string &text) const {
    std::vector<int> out;
    for (size_t i = 0; i < text.size();) {
        const unsigned char c = static_cast<unsigned char>(text[i]);
        const size_t n = c < 0x80 ? 1 : (c >> 5) == 6 ? 2 : (c >> 4) == 14 ? 3 : (c >> 3) == 30 ? 4 : 1;
        const std::string ch = text.substr(i, n);
        i += ch.size();
        if (auto it = mPiece.find(ch == " " ? "\u2581" : ch); it != mPiece.end()) {
            out.push_back(it->second);
            continue;
        }
        for (unsigned char b : ch) {
            char hex[8];
            snprintf(hex, sizeof hex, "<0x%02X>", b);
            auto it = mPiece.find(hex);
            if (it == mPiece.end()) throw std::runtime_error(std::string("ja-lm: missing byte fallback piece ") + hex);
            out.push_back(it->second);
        }
    }
    return out;
}

std::vector<int> Model::contextTokens(const std::string &context) const {
    const auto nl = context.rfind('\n');
    std::vector<int> out{mBos};
    const auto text = tokenize(lastChars(nl == std::string::npos ? context : context.substr(nl + 1), CONTEXT_CHARS));
    out.insert(out.end(), text.end() - std::min(text.size(), CONTEXT_CHARS), text.end());
    return out;
}

std::vector<int> Model::typedTokens(const std::string &typed) const {
    std::string filtered;
    filtered.reserve(typed.size());
    for (size_t pos = 0; pos < typed.size();) {
        const size_t start = pos;
        char32_t cp = nextCodepoint(typed, pos);
        if (cp >= 'A' && cp <= 'Z') {
            filtered.push_back(static_cast<char>(cp - 'A' + 'a'));
        } else if (isTypedChar(cp)) {
            filtered.append(typed, start, pos - start);
        }
    }
    auto toks = tokenize(filtered);
    if (toks.size() > kMaxInput) toks.resize(kMaxInput);
    return toks;
}

std::vector<int> Model::examplePrefix(const std::string &context, const std::string &typed) const {
    std::vector<int> prefix = contextTokens(context);
    prefix.push_back(mT);
    const auto typ = typedTokens(typed);
    prefix.insert(prefix.end(), typ.begin(), typ.end());
    prefix.push_back(mS);
    return prefix;
}

void Model::clearBranches() {
    llama_memory_t mem = llama_get_memory(mCtx);
    for (int s = 1; s <= mBranches; s++) llama_memory_seq_rm(mem, s, -1, -1);
    mBranches = 0;
    mExample.clear();
    mNodes.clear();
}

const float *Model::advance(const std::vector<int> &prefix) {
    Timer timer{profile.us[Profile::Advance]};
    clearBranches();
    llama_memory_t mem = llama_get_memory(mCtx);
    size_t keep = 0;
    while (keep < mCached.size() && keep < prefix.size() && mCached[keep] == prefix[keep]) keep++;
    keep = std::min(keep, prefix.size() - 1);
    llama_memory_seq_rm(mem, 0, keep, -1);
    const int nBatch = llama_n_batch(mCtx);
    llama_batch batch = llama_batch_init(nBatch, 0, 1);
    for (size_t start = keep; start < prefix.size(); start += nBatch) {
        batch.n_tokens = 0;
        for (size_t i = start; i < prefix.size() && i < start + nBatch; i++) {
            const int k = batch.n_tokens++;
            batch.token[k] = prefix[i];
            batch.pos[k] = i;
            batch.n_seq_id[k] = 1;
            batch.seq_id[k][0] = 0;
            batch.logits[k] = i + 1 == prefix.size();
        }
        profile.decodes++, profile.tokens += batch.n_tokens;
        if (llama_decode(mCtx, batch) != 0) {
            llama_batch_free(batch);
            mCached.clear();
            llama_memory_seq_rm(mem, 0, -1, -1);
            throw std::runtime_error("ja-lm: decoding failed");
        }
    }
    llama_batch_free(batch);
    mCached = prefix;
    return llama_get_logits_ith(mCtx, -1);
}

void Model::decodeExample(const std::vector<int> &prefix, const std::vector<std::vector<int>> &followers) {
    std::optional<Timer> timer{{profile.us[Profile::BranchCache]}};
    std::map<std::vector<int>, size_t> at;
    std::vector<std::vector<int>> paths, seqs;
    int nSeqs = 0;
    for (const auto &f : followers) {
        if (f.empty()) continue;
        size_t added = 0;
        for (size_t n = 1; n <= f.size(); n++) added += !at.count({f.begin(), f.begin() + n});
        if (paths.size() + added > TREE_MAX) continue;
        if (++nSeqs > MAX_BRANCHES) throw std::runtime_error("ja-lm: too many branches");
        std::vector<int> path;
        for (int t : f) {
            path.push_back(t);
            auto [it, inserted] = at.emplace(path, paths.size());
            if (inserted) paths.push_back(path), seqs.emplace_back();
            seqs[it->second].push_back(nSeqs);
        }
    }
    size_t keep = 0;
    while (keep < mCached.size() && keep < prefix.size() && mCached[keep] == prefix[keep]) keep++;
    keep = std::min(keep, prefix.size() - 1);
    // When decoding a strict prefix of what seq 0 already holds (e.g. plain() right after score(), or
    // backspace), decode "aside" on branch sequences 1..nSeqs only so seq 0 keeps the longer cached prefix.
    const bool aside = nSeqs > 0 && keep + 1 == prefix.size() && mCached.size() > prefix.size();
    const int from = aside ? 1 : 0;
    clearBranches();
    llama_memory_t mem = llama_get_memory(mCtx);
    if (!aside) llama_memory_seq_rm(mem, 0, keep, -1);
    for (int s = 1; s <= nSeqs; s++) llama_memory_seq_cp(mem, 0, s, -1, aside ? keep : -1);
    mBranches = nSeqs;
    const size_t tail = prefix.size() - keep, total = tail + paths.size();
    const size_t nBatch = llama_n_batch(mCtx);
    llama_batch batch = llama_batch_init(std::min(total, nBatch), 0, nSeqs + 1);
    auto node = [&](const float *l, int seq) { return Node{seq, logNorm(l), std::vector<float>(l, l + mVocabSize)}; };
    for (size_t first = 0; first < total; first += nBatch) {
        const size_t last = std::min(total, first + nBatch);
        batch.n_tokens = 0;
        for (size_t i = first; i < last; i++) {
            const int k = batch.n_tokens++;
            if (i < tail) {
                batch.token[k] = prefix[keep + i];
                batch.pos[k] = keep + i;
                batch.n_seq_id[k] = nSeqs + 1 - from;
                for (int s = from; s <= nSeqs; s++) batch.seq_id[k][s - from] = s;
                batch.logits[k] = i + 1 == tail;
            } else {
                const auto &path = paths[i - tail];
                const auto &on = seqs[i - tail];
                batch.token[k] = path.back();
                batch.pos[k] = prefix.size() + path.size() - 1;
                batch.n_seq_id[k] = on.size();
                for (size_t s = 0; s < on.size(); s++) batch.seq_id[k][s] = on[s];
                batch.logits[k] = true;
            }
        }
        timer.emplace(profile.us[Profile::BranchDecode]);
        profile.decodes++, profile.tokens += batch.n_tokens;
        if (llama_decode(mCtx, batch) != 0) {
            llama_batch_free(batch);
            mCached.clear();
            llama_memory_seq_rm(mem, 0, -1, -1);
            clearBranches();
            throw std::runtime_error("ja-lm: decoding failed");
        }
        timer.emplace(profile.us[Profile::ScoreNorm]);
        for (size_t i = std::max(first, tail - 1); i < last; i++) {
            const float *l = llama_get_logits_ith(mCtx, i - first);
            if (i < tail) mNodes.emplace(std::vector<int>{}, node(l, from));
            else mNodes.emplace(paths[i - tail], node(l, seqs[i - tail][0]));
        }
    }
    llama_batch_free(batch);
    mExample = prefix;
    if (!aside) mCached = prefix;
}

float Model::logNorm(const float *logits) const {
    const int split = (mB >= 0 && mB < mVocabSize) ? mB : mVocabSize;
    float top = -INFINITY;
    for (int t = 0; t < split; t++) top = std::max(top, logits[t]);
    for (int t = split + 1; t < mVocabSize; t++) top = std::max(top, logits[t]);
    float sum = 0.0f;
    // Skip logits < top - 16 (each contributes < 1.1e-7 to sum >= 1.0; avoids >95% of expf calls).
    const float cutoff = top - 16.0f;
    for (int t = 0; t < split; t++) {
        if (logits[t] > cutoff) sum += std::exp(logits[t] - top);
    }
    for (int t = split + 1; t < mVocabSize; t++) {
        if (logits[t] > cutoff) sum += std::exp(logits[t] - top);
    }
    return top + std::log(sum);
}

float Model::logEnd(const float *logits) const { return logSigmoid(logits[mB]); }

std::vector<float> Model::score(const std::string &context, const std::string &typed,
                                const std::vector<std::string> &texts) {
    std::optional<Timer> timer{{profile.us[Profile::Prefix]}};
    const auto prefix = examplePrefix(context, typed);
    std::vector<std::vector<int>> pieces, followers;
    for (const auto &text : texts) {
        pieces.push_back(tokenize(text));
        followers.push_back(pieces.back());
        pieces.back().push_back(mE);
    }
    for (const auto &g : mGuesses)
        if (std::find(followers.begin(), followers.end(), g) == followers.end()) followers.push_back(g);
    timer.reset();
    decodeExample(prefix, followers);
    return pathScores(pieces);
}

std::vector<float> Model::scoreFast(const std::string &context, const std::string &typed,
                                    const std::vector<std::string> &texts) {
    if (texts.empty()) return {};
    std::optional<Timer> timer{{profile.us[Profile::Prefix]}};
    const auto prefix = examplePrefix(context, typed);
    std::vector<std::vector<int>> pieces;
    pieces.reserve(texts.size());
    for (const auto &text : texts) {
        pieces.push_back(tokenize(text));
        pieces.back().push_back(mE);
    }
    timer.emplace(profile.us[Profile::BranchCache]);
    std::map<std::vector<int>, size_t> at;
    std::vector<std::vector<int>> paths, seqs;
    std::vector<bool> omitted(pieces.size(), false);
    int nSeqs = 0;
    for (size_t ci = 0; ci < pieces.size(); ++ci) {
        const auto &p = pieces[ci];
        if (p.size() <= 1) continue;  // empty text -> only mE at root
        const size_t flen = p.size() - 1;
        size_t added = 0;
        for (size_t n = 1; n <= flen; ++n) added += !at.count({p.begin(), p.begin() + n});
        if (paths.size() + added > TREE_MAX) {
            omitted[ci] = true;
            continue;
        }
        if (++nSeqs > MAX_BRANCHES) throw std::runtime_error("ja-lm: too many branches");
        std::vector<int> path;
        path.reserve(flen);
        for (size_t n = 0; n < flen; ++n) {
            path.push_back(p[n]);
            auto [it, inserted] = at.emplace(path, paths.size());
            if (inserted) paths.push_back(path), seqs.emplace_back();
            seqs[it->second].push_back(nSeqs);
        }
    }

    const size_t rootIdx = paths.size();
    std::vector<std::vector<std::pair<size_t, int>>> queries(rootIdx + 1);
    std::vector<float> out(pieces.size(), 0.0f);
    size_t validCount = 0;
    for (size_t ci = 0; ci < pieces.size(); ++ci) {
        if (omitted[ci]) {
            out[ci] = -INFINITY;
            continue;
        }
        ++validCount;
        const auto &p = pieces[ci];
        size_t nodeIdx = rootIdx;
        std::vector<int> path;
        path.reserve(p.size());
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

    // Any node where ALL valid candidates take the exact same next token (not mE) adds an identical
    // additive constant to every candidate's log-probability; skip output projection + logNorm there.
    std::vector<bool> needLogits(rootIdx + 1, false);
    for (size_t u = 0; u <= rootIdx; ++u) {
        const auto &qs = queries[u];
        if (qs.empty()) continue;
        if (validCount >= 2 && qs.size() == validCount) {
            const int tok0 = qs[0].second;
            if (tok0 != mE) {
                bool allSame = true;
                for (size_t qi = 1; qi < qs.size(); ++qi) {
                    if (qs[qi].second != tok0) {
                        allSame = false;
                        break;
                    }
                }
                if (allSame) continue;
            }
        }
        needLogits[u] = true;
    }

    size_t keep = 0;
    while (keep < mCached.size() && keep < prefix.size() && mCached[keep] == prefix[keep]) keep++;
    keep = std::min(keep, prefix.size() - 1);
    const bool aside = nSeqs > 0 && keep + 1 == prefix.size() && mCached.size() > prefix.size();
    const int from = aside ? 1 : 0;
    clearBranches();
    llama_memory_t mem = llama_get_memory(mCtx);
    if (!aside) llama_memory_seq_rm(mem, 0, keep, -1);
    for (int s = 1; s <= nSeqs; s++) llama_memory_seq_cp(mem, 0, s, -1, aside ? keep : -1);
    mBranches = nSeqs;
    const size_t tail = prefix.size() - keep, total = tail + paths.size();
    const size_t nBatch = llama_n_batch(mCtx);
    llama_batch batch = llama_batch_init(std::min(total, nBatch), 0, nSeqs + 1);
    for (size_t first = 0; first < total; first += nBatch) {
        const size_t last = std::min(total, first + nBatch);
        batch.n_tokens = 0;
        for (size_t i = first; i < last; i++) {
            const int k = batch.n_tokens++;
            if (i < tail) {
                batch.token[k] = prefix[keep + i];
                batch.pos[k] = keep + i;
                batch.n_seq_id[k] = nSeqs + 1 - from;
                for (int s = from; s <= nSeqs; s++) batch.seq_id[k][s - from] = s;
                batch.logits[k] = (i + 1 == tail) && needLogits[rootIdx];
            } else {
                const auto &path = paths[i - tail];
                const auto &on = seqs[i - tail];
                batch.token[k] = path.back();
                batch.pos[k] = prefix.size() + path.size() - 1;
                batch.n_seq_id[k] = on.size();
                for (size_t s = 0; s < on.size(); s++) batch.seq_id[k][s] = on[s];
                batch.logits[k] = needLogits[i - tail];
            }
        }
        timer.emplace(profile.us[Profile::BranchDecode]);
        profile.decodes++, profile.tokens += batch.n_tokens;
        if (llama_decode(mCtx, batch) != 0) {
            llama_batch_free(batch);
            mCached.clear();
            llama_memory_seq_rm(mem, 0, -1, -1);
            clearBranches();
            throw std::runtime_error("ja-lm: decoding failed");
        }
        timer.emplace(profile.us[Profile::ScoreNorm]);
        for (size_t i = std::max(first, tail - 1); i < last; i++) {
            const size_t u = (i < tail) ? rootIdx : (i - tail);
            if (!needLogits[u]) continue;
            const float *l = llama_get_logits_ith(mCtx, i - first);
            const float norm = logNorm(l);
            for (const auto &[ci, tok] : queries[u]) {
                out[ci] += l[tok] - norm;
                if (tok == mE) out[ci] += logEnd(l);
            }
        }
    }
    llama_batch_free(batch);
    if (!aside) mCached = prefix;
    return out;
}

std::vector<float> Model::plain(const std::string &context, const std::vector<std::string> &texts) {
    if (texts.empty()) return {};
    std::vector<std::vector<int>> pieces;
    for (const auto &text : texts) pieces.push_back(tokenize(text));
    decodeExample(contextTokens(context), pieces);
    return pathScores(pieces);
}

std::vector<float> Model::pathScores(const std::vector<std::vector<int>> &paths) {
    Timer norms{profile.us[Profile::ScoreNorm]};
    std::vector<float> out;
    for (const auto &p : paths) {
        std::vector<int> path;
        out.push_back(0);
        for (size_t j = 0; j < p.size(); j++) {
            const auto n = mNodes.find(path);
            if (n == mNodes.end()) {
                out.back() = -INFINITY;
                break;
            }
            out.back() += n->second.logits[p[j]] - n->second.norm;
            if (p[j] == mE) out.back() += logEnd(n->second.logits.data());
            path.push_back(p[j]);
        }
    }
    return out;
}

void Model::prime(const std::string &context) {
    mGuesses.clear();
    advance(contextTokens(context));
}

std::vector<Text> Model::generate(const std::string &context, const std::string &typed, int width, int maxChars) {
    if (width <= 0 || maxChars <= 0) return {};
    // Beam search uses two ping-pong bands of WIDTH temporary sequences (first..first+2*width-1)
    // right after score()'s tree sequences (1..savedBranches). Steps that hit mNodes reuse score()'s
    // cached KV states at zero decode cost. On return/cancellation/throw, temporary beam sequences
    // are released and mBranches is restored so repeated generate() calls never exhaust MAX_BRANCHES.
    struct Beam {
        std::vector<int> tokens;
        float logProb;
        int seq;
        const float *logits;
        float norm;
    };
    std::optional<Timer> timer{{profile.us[Profile::Prefix]}};
    const auto prefix = examplePrefix(context, typed);
    timer.reset();
    if (prefix != mExample) decodeExample(prefix, {});
    const int savedBranches = mBranches;
    const int first = savedBranches + 1;
    if (savedBranches + 2 * width > MAX_BRANCHES) throw std::runtime_error("ja-lm: too many branches");
    mBranches = savedBranches + 2 * width;
    llama_memory_t mem = llama_get_memory(mCtx);
    struct BeamGuard {
        llama_memory_t mem;
        int first, count, saved;
        int &branches;
        bool active = true;
        ~BeamGuard() {
            if (!active) return;
            for (int s = first; s < first + count; s++) llama_memory_seq_rm(mem, s, -1, -1);
            branches = saved;
        }
    } guard{mem, first, 2 * width, savedBranches, mBranches};
    const Node &root = mNodes.at({});
    std::vector<Beam> beams{{{}, 0, root.seq, root.logits.data(), root.norm}};
    struct Done {
        std::vector<int> tokens;
        float logProb;
    };
    std::vector<Done> done;
    llama_batch batch = llama_batch_init(width, 0, 1);
    for (int step = 0; step <= maxChars && !beams.empty(); step++) {
        if (stale && stale()) {
            llama_batch_free(batch);
            mGuesses.clear();
            return {};
        }
        struct Option {
            size_t beam;
            int token;
            float logProb;
        };
        timer.emplace(profile.us[Profile::BeamNorm]);
        std::vector<Option> options;
        for (size_t i = 0; i < beams.size(); i++) {
            const float *l = beams[i].logits;
            const float norm = std::isnan(beams[i].norm) ? logNorm(l) : beams[i].norm;
            if (!beams[i].tokens.empty())
                done.push_back({beams[i].tokens, beams[i].logProb + l[mE] - norm + logEnd(l)});
            if (step == maxChars) continue;
            std::vector<int> top = mJa;
            const size_t k = std::min<size_t>(width, top.size());
            std::partial_sort(top.begin(), top.begin() + k, top.end(), [&](int a, int b) { return l[a] > l[b]; });
            for (size_t j = 0; j < k; j++) options.push_back({i, top[j], beams[i].logProb + l[top[j]] - norm});
        }
        std::sort(options.begin(), options.end(), [](const Option &a, const Option &b) { return a.logProb > b.logProb; });
        if (options.size() > static_cast<size_t>(width)) options.resize(width);
        std::sort(done.begin(), done.end(), [](const Done &a, const Done &b) { return a.logProb > b.logProb; });
        if (options.empty() || (static_cast<int>(done.size()) >= width && done[width - 1].logProb > options[0].logProb)) break;
        timer.emplace(profile.us[Profile::BeamCache]);
        const int base = step % 2 ? first + width : first;
        std::vector<Beam> next;
        std::vector<size_t> decoded;
        batch.n_tokens = 0;
        for (size_t j = 0; j < options.size(); j++) {
            const Beam &parent = beams[options[j].beam];
            std::vector<int> tokens = parent.tokens;
            tokens.push_back(options[j].token);
            if (auto it = mNodes.find(tokens); it != mNodes.end()) {
                next.push_back({tokens, options[j].logProb, it->second.seq, it->second.logits.data(), it->second.norm});
                continue;
            }
            const int seq = base + static_cast<int>(j);
            const int pos = prefix.size() + parent.tokens.size();
            llama_memory_seq_rm(mem, seq, -1, -1);
            llama_memory_seq_cp(mem, parent.seq, seq, -1, -1);
            llama_memory_seq_rm(mem, seq, pos, -1);
            next.push_back({tokens, options[j].logProb, seq, nullptr, NAN});
            decoded.push_back(next.size() - 1);
            const int k = batch.n_tokens++;
            batch.token[k] = options[j].token;
            batch.pos[k] = pos;
            batch.n_seq_id[k] = 1;
            batch.seq_id[k][0] = seq;
            batch.logits[k] = true;
        }
        for (const Beam &b : beams)
            if (b.seq >= first) llama_memory_seq_rm(mem, b.seq, -1, -1);
        if (batch.n_tokens > 0) {
            timer.emplace(profile.us[Profile::BeamDecode]);
            profile.decodes++, profile.tokens += batch.n_tokens;
            if (llama_decode(mCtx, batch) != 0) {
                llama_batch_free(batch);
                guard.active = false;
                mCached.clear();
                llama_memory_seq_rm(mem, 0, -1, -1);
                clearBranches();
                throw std::runtime_error("ja-lm: decoding failed");
            }
            for (size_t j = 0; j < decoded.size(); j++) next[decoded[j]].logits = llama_get_logits_ith(mCtx, j);
        }
        beams = std::move(next);
    }
    timer.reset();
    llama_batch_free(batch);
    if (done.size() > static_cast<size_t>(width)) done.resize(width);
    std::vector<Text> out;
    mGuesses.clear();
    for (const Done &d : done) {
        std::string text;
        for (int t : d.tokens) text += mText[t];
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
        int seq;
    };
    const auto ctx = contextTokens(context);
    const bool empty = ctx.size() == 1;
    if (empty && mEmptyWords.first == n) return mEmptyWords.second;
    const float *first = advance(ctx);
    llama_memory_t mem = llama_get_memory(mCtx);
    mBranches = 2 * NEXT_BEAM;
    std::vector<Prefix> live{{{}, 0, 0}};
    std::vector<const float *> logits{first};
    std::vector<Text> words;
    llama_batch batch = llama_batch_init(NEXT_BEAM, 0, 1);
    for (int len = 1; len <= NEXT_MAX; len++) {
        struct Option {
            size_t prefix;
            int token;
            float logProb;
        };
        std::vector<Option> options;
        for (size_t i = 0; i < live.size(); i++) {
            const float *l = logits[i];
            const float goOn = live[i].tokens.empty() ? 0 : logSigmoid(-l[mB]);
            if (!live[i].tokens.empty()) {
                std::string text;
                for (int t : live[i].tokens) text += mText[t];
                words.push_back({text, live[i].logProb + logEnd(l)});
            }
            const float norm = logNorm(l);
            std::vector<int> top = mJa;
            const size_t k = std::min<size_t>(live[i].tokens.empty() ? NEXT_FIRST : 2, top.size());
            std::partial_sort(top.begin(), top.begin() + k, top.end(), [&](int a, int b) { return l[a] > l[b]; });
            for (size_t j = 0; j < k; j++) options.push_back({i, top[j], live[i].logProb + goOn + l[top[j]] - norm});
        }
        std::sort(options.begin(), options.end(), [](const Option &a, const Option &b) { return a.logProb > b.logProb; });
        if (options.size() > static_cast<size_t>(NEXT_BEAM)) options.resize(NEXT_BEAM);
        std::stable_sort(words.begin(), words.end(), [](const Text &a, const Text &b) { return a.logProb > b.logProb; });
        if (options.empty() || (words.size() >= n && words[n - 1].logProb > options[0].logProb)) break;
        const int base = len % 2 ? 1 : NEXT_BEAM + 1;
        std::vector<Prefix> next;
        batch.n_tokens = 0;
        for (size_t j = 0; j < options.size(); j++) {
            const Prefix &parent = live[options[j].prefix];
            const int seq = base + static_cast<int>(j);
            llama_memory_seq_rm(mem, seq, -1, -1);
            llama_memory_seq_cp(mem, parent.seq, seq, -1, -1);
            next.push_back({parent.tokens, options[j].logProb, seq});
            next.back().tokens.push_back(options[j].token);
            const int k = batch.n_tokens++;
            batch.token[k] = options[j].token;
            batch.pos[k] = ctx.size() + parent.tokens.size();
            batch.n_seq_id[k] = 1;
            batch.seq_id[k][0] = seq;
            batch.logits[k] = true;
        }
        for (const Prefix &p : live)
            if (p.seq != 0) llama_memory_seq_rm(mem, p.seq, -1, -1);
        if (llama_decode(mCtx, batch) != 0) {
            llama_batch_free(batch);
            mCached.clear();
            llama_memory_seq_rm(mem, 0, -1, -1);
            clearBranches();
            throw std::runtime_error("ja-lm: decoding failed");
        }
        live = std::move(next);
        logits.clear();
        for (size_t j = 0; j < live.size(); j++) logits.push_back(llama_get_logits_ith(mCtx, j));
    }
    llama_batch_free(batch);
    for (size_t i = 0; i < live.size(); i++)
        if (static_cast<int>(live[i].tokens.size()) == NEXT_MAX) {
            std::string text;
            for (int t : live[i].tokens) text += mText[t];
            words.push_back({text, live[i].logProb + logEnd(logits[i])});
        }
    std::stable_sort(words.begin(), words.end(), [](const Text &a, const Text &b) { return a.logProb > b.logProb; });
    if (words.size() > n) words.resize(n);
    if (empty) mEmptyWords = {n, words};
    return words;
}

std::vector<Text> Model::nextWordsFast(const std::string &context, const std::vector<std::string> &candidates,
                                       size_t n) {
    if (n == 0) return {};
    const auto ctx = contextTokens(context);
    const float *l = advance(ctx);

    std::vector<Text> out;
    out.reserve(candidates.size() + n);

    // Score provided dictionary/bigram candidates by their exact first-token neural logit
    // (constant logNorm shift cancels identically across all items on the same logits vector).
    for (size_t i = 0; i < candidates.size(); ++i) {
        const auto toks = tokenize(candidates[i]);
        if (toks.empty()) continue;
        const float lp = l[toks[0]] - 0.15f * std::log1p(static_cast<float>(i));
        if (std::isfinite(lp)) out.push_back({candidates[i], lp});
    }

    // Scan only valid standalone 1-char Japanese particles (avoids emitting dangling fragments like ど/忘).
    const size_t k = std::min<size_t>(n, mStandaloneJa.size());
    std::vector<int> top;
    top.reserve(k);
    for (int t : mStandaloneJa) {
        const float v = l[t];
        if (top.size() < k) {
            top.push_back(t);
            size_t j = top.size() - 1;
            while (j > 0 && l[top[j]] > l[top[j - 1]]) {
                std::swap(top[j], top[j - 1]);
                --j;
            }
        } else if (v > l[top.back()]) {
            top.back() = t;
            size_t j = k - 1;
            while (j > 0 && l[top[j]] > l[top[j - 1]]) {
                std::swap(top[j], top[j - 1]);
                --j;
            }
        }
    }
    for (int t : top) {
        const std::string &txt = mText[t];
        const float lp = l[t] - 0.35f;
        const bool dup = std::any_of(out.begin(), out.end(), [&](const Text &w) { return w.text == txt; });
        if (!dup && std::isfinite(lp)) out.push_back({txt, lp});
    }

    std::stable_sort(out.begin(), out.end(), [](const Text &a, const Text &b) { return a.logProb > b.logProb; });
    if (out.size() > n) out.resize(n);
    return out;
}

}  // namespace ja_lm
