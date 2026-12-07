// The Japanese harness (#565): types each item of a set into core/'s Mozc engine (core/src/mozc.cpp)
// in PC mode (mode=pc: type ASCII romaji keys + Space, reading preedit().text() as rank 0 plus page()
// candidates) or touch mode (mode=touch: MozcPaths::touch = true, reading candidates(10) directly after
// keys or after preceding-context commit for zero-query next-word prediction).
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
    std::string engine = "mozc";  // mozc | ja-dict | ja-core
    std::string dict;             // path to ja.dict when engine=ja-dict or ja-core
    std::string model;            // path to japanese.gguf when engine=ja-core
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
    } else if (opt.engine == "mozc") {
#ifdef SEBTYPE_HARNESS_MOZC
        sebtype::MozcPaths paths;
        paths.profileDir = argv[1];
        paths.touch = touch;
        engine = sebtype::makeMozc(paths);
#else
        std::cerr << "jabench: built without Mozc support (SEBTYPE_HARNESS_MOZC=OFF)\n";
        return 2;
#endif
    } else {
        std::cerr << "jabench: unknown engine (expected mozc or ja-dict): " << opt.engine << "\n";
        return 2;
    }
    if (!engine || !engine->available()) {
        std::cerr << "jabench: " << opt.engine << " engine failed to open (profile=" << argv[1] << ")\n";
        return 1;
    }
    // Disable history learning so evaluating earlier items never contaminates later items.
    engine->applySettings(sebtype::Settings{}, /*learning=*/false);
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
    int nextHistoryMismatches = 0;
    while (std::getline(in, line)) {
        const auto f = split(line, '\t');
        if (f.size() < 3) continue;
        const std::string &context = f[0], &keys = f[1], &target = f[2];
        const std::string note = f.size() > 3 ? f[3] : std::string{};

        engine->clear();
        (void)engine->takeCommit();
        engine->setContext(context, "", false);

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
                engine->key(k);
            }
            const auto prevCands = engine->candidates(20);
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
            engine->selectAt(pick);
            const std::string committed = engine->takeCommit();
            list = collectTouchCandidates(*engine, opt.top);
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
                engine->key(k);
                if (touch) {
                    (void)engine->candidates(opt.top);
                } else {
                    (void)engine->page();
                }
                const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
                keysOut << "key " << us << "\n";
            }
            if (touch) {
                list = collectTouchCandidates(*engine, opt.top);
            } else if (doConvert) {
                const auto t0 = clock::now();
                sebtype::Key sp;
                sp.sym = 0x20;  // Space
                engine->key(sp);
                (void)engine->preedit();
                (void)engine->page();
                const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
                keysOut << "convert " << us << "\n";
                list = collectPcCandidates(*engine, true, opt.top);
            } else {
                list = collectPcCandidates(*engine, false, opt.top);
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
        out << rank << "\t" << keys << "\t" << target << "\t" << top3 << "\n";
    }

    if (nextHistoryMismatches > 0) {
        std::cerr << "jabench: note: " << nextHistoryMismatches
                  << " next-word items skipped (rank=-2: intended preceding morpheme could not be committed)\n";
    }
    keysOut << "rss_kb " << peakRssKb() << "\n";
    return 0;
}
