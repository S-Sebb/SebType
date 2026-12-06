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
    std::string mode = "pc";
    int convert = -1;  // -1 = auto (1 for pc, 0 for touch)
    int top = 10;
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

// Decode UTF-8 string into Unicode code points.
std::vector<uint32_t> decodeUtf8(std::string_view s) {
    std::vector<uint32_t> cps;
    size_t i = 0;
    while (i < s.size()) {
        const unsigned char c = static_cast<unsigned char>(s[i]);
        uint32_t cp = 0;
        size_t len = 1;
        if (c < 0x80) {
            cp = c;
            len = 1;
        } else if ((c >> 5) == 0x6 && i + 1 < s.size()) {
            cp = ((c & 0x1f) << 6) | (static_cast<unsigned char>(s[i + 1]) & 0x3f);
            len = 2;
        } else if ((c >> 4) == 0xe && i + 2 < s.size()) {
            cp = ((c & 0xf) << 12) | ((static_cast<unsigned char>(s[i + 1]) & 0x3f) << 6) |
                 (static_cast<unsigned char>(s[i + 2]) & 0x3f);
            len = 3;
        } else if ((c >> 3) == 0x1e && i + 3 < s.size()) {
            cp = ((c & 0x7) << 18) | ((static_cast<unsigned char>(s[i + 1]) & 0x3f) << 12) |
                 ((static_cast<unsigned char>(s[i + 2]) & 0x3f) << 6) |
                 (static_cast<unsigned char>(s[i + 3]) & 0x3f);
            len = 4;
        } else {
            i++;
            continue;
        }
        cps.push_back(cp);
        i += len;
    }
    return cps;
}

// Trailing Japanese suffix of context (up to maxCps codepoints) to commit into Mozc's session history
// for zero-query prediction in mode=touch.
std::vector<uint32_t> tailJapaneseContext(std::string_view context, size_t maxCps = 12) {
    const auto cps = decodeUtf8(context);
    if (cps.empty()) return {};
    const size_t start = cps.size() > maxCps ? cps.size() - maxCps : 0;
    return {cps.begin() + static_cast<std::ptrdiff_t>(start), cps.end()};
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
        if (kv[0] == "mode") opt.mode = kv[1];
        else if (kv[0] == "convert") opt.convert = std::stoi(kv[1]);
        else if (kv[0] == "top") opt.top = std::stoi(kv[1]);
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

    sebtype::MozcPaths paths;
    paths.profileDir = argv[1];
    paths.touch = touch;

    auto engine = sebtype::makeMozc(paths);
    if (!engine || !engine->available()) {
        std::cerr << "jabench: Mozc engine failed to open (profile=" << paths.profileDir << ")\n";
        return 1;
    }
    // Disable history learning so evaluating earlier items never contaminates later items.
    engine->applySettings(sebtype::Settings{}, /*learning=*/false);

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

    using clock = std::chrono::steady_clock;
    std::string line;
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
            if (touch) {
                // Prime Mozc's session history as a real mobile user does: type the preceding word's
                // romaji (from note="romaji|surface"), then commit the matching candidate via selectAt()
                // (timed) so Mozc's zero-query bigram predictor gets a valid (history_key, history_value).
                const auto sep = note.find('|');
                if (sep != std::string::npos && sep > 0 && sep + 1 < note.size()) {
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
                    const auto t0 = clock::now();
                    if (pick >= 0) {
                        engine->selectAt(pick);
                    } else if (!prevCands.empty()) {
                        engine->selectAt(0);
                    } else {
                        engine->flush();
                    }
                    (void)engine->takeCommit();
                    list = collectTouchCandidates(*engine, opt.top);
                    const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
                    keysOut << "next " << us << "\n";
                } else {
                    const auto cps = tailJapaneseContext(context);
                    for (uint32_t cp : cps) {
                        sebtype::Key k;
                        k.sym = (cp > 0x20 && cp < 0x7f) || (cp >= 0xa0 && cp < 0x100) ? cp : (0x1000000u + cp);
                        engine->key(k);
                    }
                    const auto t0 = clock::now();
                    engine->flush();
                    (void)engine->takeCommit();
                    list = collectTouchCandidates(*engine, opt.top);
                    const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
                    keysOut << "next " << us << "\n";
                }
            } else {
                const auto t0 = clock::now();
                list = collectPcCandidates(*engine, false, opt.top);
                const double us = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
                keysOut << "next " << us << "\n";
            }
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

    keysOut << "rss_kb " << peakRssKb() << "\n";
    return 0;
}
