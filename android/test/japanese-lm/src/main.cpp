// The Japanese harness (#565): types each item of a set into core/'s KanaKanjiEngine (ja-dict) or
// KanaKanjiEngine + withJapaneseModel (ja-core) in PC mode (mode=pc: type ASCII romaji keys + Space,
// reading preedit().text() as rank 0 plus page() candidates) or touch mode (mode=touch:
// JapanesePaths::touch = true, reading candidates(10) directly after keys or after preceding-context
// commit for zero-query next-word prediction).
// Apache-2.0, SebType.
//
//   jabench PROFILE_DIR SET OUT [NAME=VALUE...]
//
// Options:
//   mode=pc|touch       input protocol (default: pc)
//   convert=0|1         press Space after typing keys in mode=pc (default: 1 for pc, 0 for touch)
//   top=N               candidate list depth to inspect for rank (default: 10)
//
// SET: lines of context<TAB>keys<TAB>target<TAB>note (make_sets.py).
// OUT: one line per item: rank<TAB>keys<TAB>target<TAB>first three candidates joined by |
//      (rank 0 = first, -1 = not in top N).
// OUT.keys: tagged timings in microseconds ("key <us>", "convert <us>", "next <us>"),
//           ending with "rss_kb <VmHWM>".
#include <sebtype/core.h>
#include <sebtype/hosts.h>
#include <sebtype/settings.h>

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <fstream>
#include <iostream>
#include <memory>
#include <sstream>
#include <string>
#include <string_view>
#include <vector>

namespace {

struct Options {
    std::string engine = "ja-dict";  // ja-dict | ja-core
    std::string dict;             // path to ja.dict when engine=ja-dict or ja-core
    std::string model;            // path to japanese.sblm when engine=ja-core
    std::string mode = "pc";
    int convert = -1;  // -1 = auto (1 for pc, 0 for touch)
    int top = 10;
    int threads = 1;
    int beam = 0;
    int scoreCount = 0;
    int nextWords = -1;  // -1 = auto (1 for touch, 0 for pc)
    float rankWeight = -1.0f;
    float aloneRankWeight = -1.0f;
    float ownPenalty = -1.0f;
    float aloneOwnPenalty = -1.0f;
    float plainWeight = -1.0f;
    float ownPlainWeight = -1.0f;
    int plainCount = -1;
    int confidenceMargin = -1;
    int session = 0;  // 1: stateful sebtype::Core session mode (s=<id>;action=turn_commit|verify_turn|verify_entity|forget)
};

std::vector<std::string> split(const std::string &s, char sep) {
    std::vector<std::string> out;
    std::stringstream in(s);
    std::string part;
    while (std::getline(in, part, sep)) out.push_back(part);
    if (!s.empty() && s.back() == sep) out.emplace_back();
    return out;
}

// Strip usage notes that Mozc::parseCandidates appends after '\n' on the focused candidate,
// and sanitize any stray tabs/newlines so output TSV stays strictly 4 columns per line.
std::string cleanCandidate(std::string_view s) {
    if (const auto nl = s.find('\n'); nl != std::string_view::npos) s = s.substr(0, nl);
    std::string out;
    out.reserve(s.size());
    for (char c : s) {
        if (c == '\r' || c == '\t') continue;
        out.push_back(c);
    }
    return out;
}

void pushUnique(std::vector<std::string> &list, std::string text, size_t limit) {
    if (text.empty() || list.size() >= limit) return;
    if (std::find(list.begin(), list.end(), text) == list.end()) {
        list.push_back(std::move(text));
    }
}

// Collect top-N candidates in PC mode after Space conversion (or during pre-Space suggestion).
// Rank 0 is always preedit().text() (essential for multi-segment Mozc parity, since page() only lists
// focused first-segment candidates). For single-segment inputs we paginate up to top candidates; for
// multi-segment inputs we append the remaining preedit segments to each first-segment candidate.
std::vector<std::string> collectPcCandidates(sebtype::Engine &engine, bool converted, int top) {
    std::vector<std::string> list;
    const size_t limit = static_cast<size_t>(std::max(top, 1));
    const sebtype::Preedit pre = engine.preedit();

    // On PC Mozc, the first Space converts the preedit without opening the candidate window.
    // Pressing Space a second time (untimed, after convert_ms is recorded) opens page() so we can
    // inspect top-3 / page-1 / top-10 candidates cleanly.
    if (converted && engine.page().items.empty()) {
        sebtype::Key sp;
        sp.sym = 0x20;
        engine.key(sp);
    }

    std::string tail;
    if (converted && pre.segments.size() > 1) {
        // Find highlighted segment (typically segment 0 right after Space).
        size_t hi = 0;
        for (size_t i = 0; i < pre.segments.size(); ++i) {
            if (pre.segments[i].highlight) {
                hi = i;
                break;
            }
        }
        std::string head;
        for (size_t i = 0; i < hi; ++i) head += pre.segments[i].text;
        for (size_t i = hi + 1; i < pre.segments.size(); ++i) tail += pre.segments[i].text;
        pushUnique(list, cleanCandidate(pre.text()), limit);
        const sebtype::Page p = engine.page();
        for (const auto &c : p.items) {
            pushUnique(list, head + cleanCandidate(c.text) + tail, limit);
        }
        return list;
    }

    if (converted) {
        pushUnique(list, cleanCandidate(pre.text()), limit);
    }

    // Collect page 1 (and page 2 if single-segment and we still need more candidates up to top).
    sebtype::Page p = engine.page();
    for (const auto &c : p.items) {
        pushUnique(list, cleanCandidate(c.text), limit);
    }
    if (converted && list.size() < limit && p.hasNext) {
        engine.changePage(true);
        const sebtype::Page p2 = engine.page();
        for (const auto &c : p2.items) {
            pushUnique(list, cleanCandidate(c.text), limit);
        }
    }
    if (list.empty() && !pre.empty()) {
        pushUnique(list, cleanCandidate(pre.text()), limit);
    }
    return list;
}

std::vector<std::string> collectTouchCandidates(sebtype::Engine &engine, int top) {
    std::vector<std::string> list;
    const size_t limit = static_cast<size_t>(std::max(top, 1));
    for (const auto &c : engine.candidates(top)) {
        pushUnique(list, cleanCandidate(c.text), limit);
    }
    return list;
}

std::string unescapeNewlines(std::string_view s) {
    std::string out;
    out.reserve(s.size());
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] == '\\' && i + 1 < s.size() && s[i + 1] == 'n') {
            out.push_back('\n');
            ++i;
        } else {
            out.push_back(s[i]);
        }
    }
    return out;
}

struct SessionNote {
    std::string sessionId;
    std::string action = "verify";
    bool send = true;
};

SessionNote parseSessionNote(std::string_view note) {
    SessionNote sn;
    size_t pos = 0;
    while (pos <= note.size()) {
        const size_t sep = note.find(';', pos);
        const std::string_view tok = sep == std::string_view::npos ? note.substr(pos) : note.substr(pos, sep - pos);
        if (tok.starts_with("s=")) sn.sessionId = std::string(tok.substr(2));
        else if (tok.starts_with("send=")) sn.send = (tok.substr(5) != "0");
        else if (tok.starts_with("action=")) sn.action = std::string(tok.substr(7));
        if (sep == std::string_view::npos) break;
        pos = sep + 1;
    }
    return sn;
}

std::string commitTargetCoreJa(sebtype::Core &coreSession, const std::string &target, bool touch) {
    sebtype::Engine *eng = coreSession.engine(sebtype::Lang::Japanese);
    if (!eng || !eng->composing() || target.empty()) {
        if (eng && eng->composing()) eng->clear();
        return {};
    }
    std::string committed;
    if (!touch) {
        // PC conversion mode: step across bunsetsu segments, selecting the matching candidate for any
        // non-matching focused segment (adjusting segment boundary with Shift+Left/Right if needed),
        // and commit with Return only once preedit().text() == target verbatim.
        for (int step = 0; step < 64 && eng->composing(); ++step) {
            const sebtype::Preedit pre = coreSession.preedit();
            if (cleanCandidate(pre.text()) == target) {
                sebtype::Key ret;
                ret.sym = 0xff0d;
                coreSession.key(ret);
                committed += coreSession.takeCommit();
                if (eng->composing()) eng->clear();
                return committed;
            }
            if (pre.segments.empty()) break;
            size_t focusIdx = pre.segments.size();
            std::string before;
            for (size_t i = 0; i < pre.segments.size(); ++i) {
                if (pre.segments[i].highlight) {
                    focusIdx = i;
                    break;
                }
                before += cleanCandidate(pre.segments[i].text);
            }
            if (focusIdx >= pre.segments.size() || !target.starts_with(before)) break;
            const std::string tail = target.substr(before.size());
            auto findBest = [&]() -> int {
                auto cands = coreSession.candidates(200);
                int bestIdx = -1;
                size_t bestLen = 0;
                for (size_t i = 0; i < cands.size(); ++i) {
                    const std::string t = cleanCandidate(cands[i].text);
                    if (!t.empty() && t.size() > bestLen && tail.starts_with(t)) {
                        bestIdx = static_cast<int>(i);
                        bestLen = t.size();
                    }
                }
                return bestIdx;
            };
            int bestIdx = findBest();
            if (bestIdx < 0) {
                // Try shrinking or expanding focused segment boundary (Shift+Left / Shift+Right)
                for (int dir = 0; dir < 2 && bestIdx < 0; ++dir) {
                    const uint32_t arrow = dir == 0 ? 0xff51 : 0xff53;
                    for (int k = 0; k < 4 && bestIdx < 0; ++k) {
                        sebtype::Key rs;
                        rs.sym = arrow;
                        rs.mods = 1;  // Shift
                        coreSession.key(rs);
                        bestIdx = findBest();
                    }
                }
            }
            if (bestIdx < 0) break;
            coreSession.selectCandidate(bestIdx);
            const sebtype::Preedit after = coreSession.preedit();
            if (cleanCandidate(after.text()) == target) {
                sebtype::Key ret;
                ret.sym = 0xff0d;
                coreSession.key(ret);
                committed += coreSession.takeCommit();
                if (eng->composing()) eng->clear();
                return committed;
            }
            if (focusIdx + 1 >= after.segments.size()) break;
            sebtype::Key right;
            right.sym = 0xff53;
            coreSession.key(right);
        }
        if (eng->composing() && cleanCandidate(coreSession.preedit().text()) == target) {
            sebtype::Key ret;
            ret.sym = 0xff0d;
            coreSession.key(ret);
            committed += coreSession.takeCommit();
        }
        if (eng->composing()) eng->clear();
        committed += coreSession.takeCommit();
        return committed;
    }
    // Touch mode: select exact candidate or greedily select matching prefixes (falling back to Space
    // bunsetsu conversion if a multi-clause sentence prefix isn't in touchList_).
    auto cands = coreSession.candidates(120);
    for (size_t i = 0; i < cands.size(); ++i) {
        if (cleanCandidate(cands[i].text) == target) {
            coreSession.selectCandidate(static_cast<int>(i));
            committed += coreSession.takeCommit();
            if (eng->composing()) eng->clear();
            return committed;
        }
    }
    std::string rem = target;
    bool triedConvert = false;
    for (int step = 0; step < 64 && eng->composing() && !rem.empty(); ++step) {
        cands = coreSession.candidates(200);
        int bestIdx = -1;
        size_t bestLen = 0;
        for (size_t i = 0; i < cands.size(); ++i) {
            const std::string t = cleanCandidate(cands[i].text);
            if (!t.empty() && t.size() > bestLen && rem.starts_with(t)) {
                bestIdx = static_cast<int>(i);
                bestLen = t.size();
            }
        }
        if (bestIdx < 0 && !triedConvert) {
            triedConvert = true;
            sebtype::Key sp;
            sp.sym = 0x20;
            coreSession.key(sp);
            continue;
        }
        if (bestIdx < 0) break;
        coreSession.selectCandidate(bestIdx);
        const std::string piece = coreSession.takeCommit();
        committed += piece;
        if (!piece.empty() && rem.starts_with(piece)) {
            rem.erase(0, piece.size());
        } else {
            rem.erase(0, bestLen);
        }
    }
    if (eng->composing()) {
        // Do NOT silently commit an unverified preedit; clear so caller detects committed != target.
        eng->clear();
    }
    committed += coreSession.takeCommit();
    return committed;
}

long peakRssKb() {
    std::ifstream st("/proc/self/status");
    std::string line;
    while (std::getline(st, line))
        if (line.rfind("VmHWM:", 0) == 0) return std::stol(line.substr(6));
    return 0;
}

}  // namespace

int main(int argc, char **argv) {
    if (argc < 4) {
        std::cerr << "usage: jabench PROFILE_DIR SET OUT [NAME=VALUE...]\n";
        return 2;
    }
    Options opt;
    for (int i = 4; i < argc; ++i) {
        const auto kv = split(argv[i], '=');
        if (kv.size() != 2) {
            std::cerr << "bad option: " << argv[i] << "\n";
            return 2;
        }
        if (kv[0] == "engine") opt.engine = kv[1];
        else if (kv[0] == "dict") opt.dict = kv[1];
        else if (kv[0] == "model") opt.model = kv[1];
        else if (kv[0] == "mode") opt.mode = kv[1];
        else if (kv[0] == "convert") opt.convert = std::stoi(kv[1]);
        else if (kv[0] == "top") opt.top = std::stoi(kv[1]);
        else if (kv[0] == "threads") opt.threads = std::stoi(kv[1]);
        else if (kv[0] == "beam") opt.beam = std::stoi(kv[1]);
        else if (kv[0] == "scoreCount") opt.scoreCount = std::stoi(kv[1]);
        else if (kv[0] == "nextWords") opt.nextWords = std::stoi(kv[1]);
        else if (kv[0] == "rankWeight") opt.rankWeight = std::stof(kv[1]);
        else if (kv[0] == "aloneRankWeight") opt.aloneRankWeight = std::stof(kv[1]);
        else if (kv[0] == "ownPenalty") opt.ownPenalty = std::stof(kv[1]);
        else if (kv[0] == "aloneOwnPenalty") opt.aloneOwnPenalty = std::stof(kv[1]);
        else if (kv[0] == "plainWeight") opt.plainWeight = std::stof(kv[1]);
        else if (kv[0] == "ownPlainWeight") opt.ownPlainWeight = std::stof(kv[1]);
        else if (kv[0] == "plainCount") opt.plainCount = std::stoi(kv[1]);
        else if (kv[0] == "confidenceMargin") opt.confidenceMargin = std::stoi(kv[1]);
        else if (kv[0] == "session") opt.session = std::stoi(kv[1]);
        else {
            std::cerr << "unknown option: " << kv[0] << "\n";
            return 2;
        }
    }
    if (opt.mode != "pc" && opt.mode != "touch") {
        std::cerr << "invalid mode (expected pc or touch): " << opt.mode << "\n";
        return 2;
    }
    const bool touch = (opt.mode == "touch");
    const bool doConvert = (opt.convert >= 0) ? (opt.convert != 0) : !touch;

    using clock = std::chrono::steady_clock;
    const auto tStart = clock::now();
    std::unique_ptr<sebtype::Engine> engine;
    if (opt.engine == "ja-dict") {
        if (opt.dict.empty()) {
            std::cerr << "jabench: engine=ja-dict requires dict=PATH\n";
            return 2;
        }
        sebtype::JapanesePaths paths;
        paths.dictFile = opt.dict;
        paths.userDir = argv[1];
        paths.touch = touch;
        engine = sebtype::makeJapanese(paths);
    } else if (opt.engine == "ja-core") {
#ifdef SEBTYPE_HARNESS_JA_LM
        if (opt.dict.empty() || opt.model.empty()) {
            std::cerr << "jabench: engine=ja-core requires dict=PATH and model=PATH\n";
            return 2;
        }
        sebtype::JapanesePaths jpaths;
        jpaths.dictFile = opt.dict;
        jpaths.userDir = argv[1];
        jpaths.touch = touch;
        auto base = sebtype::makeJapanese(jpaths);
        sebtype::JapaneseModelPaths mpaths;
        mpaths.model = opt.model;
        mpaths.threads = opt.threads;
        mpaths.synchronous = true;
        mpaths.nextWords = (opt.nextWords >= 0) ? (opt.nextWords != 0) : touch;
        mpaths.fieldText = true;
        mpaths.polling = true;
        mpaths.requireModel = true;
        mpaths.beam = opt.beam;
        mpaths.scoreCount = opt.scoreCount;
        mpaths.rankWeight = opt.rankWeight;
        mpaths.aloneRankWeight = opt.aloneRankWeight;
        mpaths.ownPenalty = opt.ownPenalty;
        mpaths.aloneOwnPenalty = opt.aloneOwnPenalty;
        mpaths.plainWeight = opt.plainWeight;
        mpaths.ownPlainWeight = opt.ownPlainWeight;
        mpaths.plainCount = opt.plainCount;
        mpaths.confidenceMargin = opt.confidenceMargin;
        engine = sebtype::withJapaneseModel(std::move(base), mpaths, nullptr);
#else
        std::cerr << "jabench: built without Japanese LM support (SEBTYPE_HARNESS_JA_LM=OFF)\n";
        return 2;
#endif
    } else {
        std::cerr << "jabench: unknown engine (expected ja-dict or ja-core): " << opt.engine << "\n";
        return 2;
    }
    if (!engine || !engine->available()) {
        std::cerr << "jabench: " << opt.engine << " engine failed to open (profile=" << argv[1] << ")\n";
        return 1;
    }
    std::unique_ptr<sebtype::Core> coreSession;
    sebtype::Engine *eng = engine.get();
    if (opt.session) {
        sebtype::Settings cs;
        cs.languages = {sebtype::Lang::Japanese};
        cs.learning = true;
        coreSession = std::make_unique<sebtype::Core>(
            [&](sebtype::Lang l) -> std::unique_ptr<sebtype::Engine> {
                return l == sebtype::Lang::Japanese ? std::move(engine) : nullptr;
            },
            cs);
        coreSession->setField(sebtype::Field::Text, true);
        coreSession->setScope("test.app", true);
        eng = coreSession->engine(sebtype::Lang::Japanese);
        if (!eng || !eng->available()) {
            std::cerr << "jabench: failed to initialize Core Japanese session\n";
            return 1;
        }
    } else {
        // Disable history learning so evaluating earlier items never contaminates later items.
        eng->applySettings(sebtype::Settings{}, /*learning=*/false);
    }
    const double startupUs = std::chrono::duration<double, std::micro>(clock::now() - tStart).count();

    std::ifstream in(argv[2]);
    if (!in) {
        std::cerr << "jabench: cannot open input set: " << argv[2] << "\n";
        return 1;
    }
    std::ofstream out(argv[3]);
    std::ofstream keysOut(std::string(argv[3]) + ".keys");
    if (!out || !keysOut) {
        std::cerr << "jabench: cannot open output: " << argv[3] << "\n";
        return 1;
    }
    keysOut << "startup " << startupUs << "\n";

    std::string line;
    std::string prevSession;
    bool sessionFailed = false;
    int setupFailures = 0;
    int nextHistoryMismatches = 0;
    while (std::getline(in, line)) {
        const auto f = split(line, '\t');
        if (f.size() < 3) continue;
        const std::string context = unescapeNewlines(f[0]);
        const std::string &keys = f[1], &target = f[2];
        const std::string note = f.size() > 3 ? f[3] : std::string{};

        SessionNote sn;
        if (opt.session) {
            sn = parseSessionNote(note);
            if (!sn.sessionId.empty() && sn.sessionId != prevSession) {
                coreSession->forget();
                prevSession = sn.sessionId;
                sessionFailed = false;
            }
            if (sessionFailed && (sn.action == "verify_turn" || sn.action == "verify_entity" ||
                                  sn.action == "forget" || sn.action == "turn_commit")) {
                out << "-2\t" << keys << "\t" << target << "\t\n";
                continue;
            }
            if (sn.action == "forget") {
                coreSession->forget();
                if (keys.empty()) {
                    out << "-1\t" << keys << "\t" << target << "\t\n";
                    continue;
                }
            }
            if (eng->composing()) eng->clear();
            (void)coreSession->takeCommit();
            coreSession->setContext(context, "", false);
        } else {
            eng->clear();
            (void)eng->takeCommit();
            eng->setContext(context, "", false);
        }

        std::vector<std::string> list;
        if (keys.empty()) {
            if (!touch) {
                std::cerr << "jabench: empty keys (next-word) require mode=touch\n";
                return 2;
            }
            // Prime Mozc's session history as a real mobile user does: type the preceding word's
            // romaji (from note="romaji|surface"), then commit the matching candidate via selectAt()
            // (timed) so Mozc's zero-query bigram predictor gets a valid (history_key, history_value).
            const auto sep = note.find('|');
            if (sep == std::string::npos || sep == 0 || sep + 1 >= note.size()) {
                std::cerr << "jabench: next-word item missing romaji|surface note: " << note << "\n";
                return 2;
            }
            const std::string prevRomaji = note.substr(0, sep);
            const std::string prevSurface = note.substr(sep + 1);
            for (char c : prevRomaji) {
                sebtype::Key k;
                k.sym = static_cast<unsigned char>(c);
                if (opt.session) coreSession->key(k);
                else eng->key(k);
            }
            const auto prevCands = opt.session ? coreSession->candidates(20) : eng->candidates(20);
            int pick = -1;
            for (int idx = 0; idx < static_cast<int>(prevCands.size()); ++idx) {
                if (cleanCandidate(prevCands[idx].text) == prevSurface) {
                    pick = idx;
                    break;
                }
            }
            if (pick < 0) {
                ++nextHistoryMismatches;
                out << "-2\t" << keys << "\t" << target << "\t\n";
                continue;
            }
            const auto t0 = clock::now();
            std::string committed;
            if (opt.session) {
                coreSession->selectCandidate(pick);
                committed = coreSession->takeCommit();
            } else {
                eng->selectAt(pick);
                committed = eng->takeCommit();
            }
            list = collectTouchCandidates(*eng, opt.top);
            const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
            if (committed != prevSurface) {
                ++nextHistoryMismatches;
                out << "-2\t" << keys << "\t" << target << "\t\n";
                continue;
            }
            keysOut << "next " << us << "\n";
        } else {
            for (size_t i = 0; i < keys.size(); ++i) {
                const auto t0 = clock::now();
                sebtype::Key k;
                k.sym = static_cast<unsigned char>(keys[i]);
                if (opt.session) coreSession->key(k);
                else eng->key(k);
                if (touch) {
                    (void)(opt.session ? coreSession->candidates(opt.top) : eng->candidates(opt.top));
                } else {
                    (void)(opt.session ? coreSession->page() : eng->page());
                }
                const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
                keysOut << "key " << us << "\n";
            }
            const bool rowConvert = doConvert && note.find("tag=prefix") == std::string::npos;
            if (touch) {
                list = collectTouchCandidates(*eng, opt.top);
            } else if (rowConvert) {
                const auto t0 = clock::now();
                sebtype::Key sp;
                sp.sym = 0x20;  // Space
                if (opt.session) {
                    coreSession->key(sp);
                    (void)coreSession->preedit();
                    (void)coreSession->page();
                } else {
                    eng->key(sp);
                    (void)eng->preedit();
                    (void)eng->page();
                }
                const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
                keysOut << "convert " << us << "\n";
                list = collectPcCandidates(*eng, true, opt.top);
            } else {
                list = collectPcCandidates(*eng, false, opt.top);
            }
        }

        int rank = -1;
        for (size_t i = 0; i < list.size() && i < static_cast<size_t>(opt.top); ++i) {
            if (list[i] == target) {
                rank = static_cast<int>(i);
                break;
            }
        }
        std::string top3;
        for (size_t i = 0; i < list.size() && i < 3; ++i) {
            if (i) top3 += '|';
            top3 += list[i];
        }
        int outRank = rank;
        if (opt.session) {
            if (sn.action == "turn_commit") {
                const std::string committed = commitTargetCoreJa(*coreSession, target, touch);
                if (committed != target) {
                    std::cerr << "jabench: turn_commit mismatch in s=" << sn.sessionId
                              << " wanted=\"" << target << "\" got=\"" << committed << "\"\n";
                    sessionFailed = true;
                    ++setupFailures;
                    coreSession->forget();
                    outRank = -2;
                } else if (sn.send) {
                    sebtype::Key ret;
                    ret.sym = 0xff0d;
                    coreSession->key(ret);
                    (void)coreSession->takeCommit();
                    coreSession->setContext("", "", false);
                }
            } else {
                if (eng->composing()) eng->clear();
                (void)coreSession->takeCommit();
            }
        }
        out << outRank << "\t" << keys << "\t" << target << "\t" << top3 << "\n";
    }

    if (setupFailures > 0) {
        std::cerr << "jabench: ERROR: " << setupFailures << " turn_commit setup failure(s)\n";
    }

    if (nextHistoryMismatches > 0) {
        std::cerr << "jabench: note: " << nextHistoryMismatches
                  << " next-word items skipped (rank=-2: intended preceding morpheme could not be committed)\n";
    }
    keysOut << "rss_kb " << peakRssKb() << "\n";
    return 0;
}
