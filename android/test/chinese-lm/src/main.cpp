// The Chinese harness (#259): types each item of a set into today's 中文, core/'s Rime engine (src/rime.cpp) on
// SebType's data, one key at a time as a keyboard does, reading the candidates after every key, and with a
// model (tools/chinese-lm) re-ranks them on every key and, with nothing typed, predicts the next words.
// Apache-2.0, SebType.
//
//   zhbench SHARED USER SET OUT [MODEL.gguf] [NAME=VALUE...]
//
// SET: lines of context<TAB>keys<TAB>target<TAB>note (make_sets.py). OUT gets a line per item:
// rank<TAB>keys<TAB>target<TAB>first three candidates joined by |, rank being the target's place in the list
// (0 first, -1 not in the first 10). OUT.keys gets each key's time in microseconds: the key, the candidates
// read and, with a model, its work. Its last line is the process's peak RSS in kB.
// NAME=VALUE sets a ranking weight (Options below), tuned on the dev sets (tune.py); dump=1 writes, after each
// item's last key, every candidate the model scored to OUT.dump: item, Rime's rank (-1: the model's own, even
// when Rime has it too, so tune.py can try fewer of Rime's), the model's log probability, the text. profile=1 writes each key's time per step (zh_lm::Profile) to OUT.prof.
// core=1 runs the keyboard's own code instead (#264): core/'s Chinese engine, the model around Rime or
// PinyinEngine (src/chinese.cpp, withChineseModel), each key timed until the model's list for it has come;
// the weights are its own then, and of the options engine (rime|pinyin), dict (path to zh.dict), touch (0|1),
// enginePageSize, threads, polling, generate (beam width; 0 disables generation), scoreCount, maxGenSyllables,
// and coreDump (writes one JSON object per typed item to OUT.dump with all features rank()/fix()/list()
// consume, plus plain scores and base candidates up to dumpRerank; kept separate from dump=1 so select.sh's
// model-parity dump leaves core untouched and untimed-overhead-free) count.
#include <sebtype/hosts.h>
#include <unistd.h>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <ctime>
#include <fstream>
#include <iostream>
#include <map>
#include <memory>
#include <sstream>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

#include "zh_lm.h"

namespace {

struct Options {
    int rerank = 4;        // Rime's first candidates the model scores
    float rankWeight = 1;  // of -log(1 + Rime's rank): how much Rime's order counts against the model's
    int generate = 0;      // the model's own candidates (beam width), 0 for none
    float generatedRank = 8;  // the Rime rank a generated candidate counts as
    float plain = 0;          // of the plain-text log probability (zh_lm plain(), #502), for Rime's candidates
    float ownPlain = 0;       // the same for generated ones
    int plainTop = 3;         // the first candidates the plain-text term re-orders
    int pageSize = 6;      // what the keyboard reads after each key
    int dump = 0;
    int profile = 0;
    int threads = 1;       // the model's
    int polling = 1;       // core=1: llama.cpp's polling (ChineseModelPaths::polling, #676)
    int core = 0;
    int fix = 0;           // Rime's corrections (sebtype_corr, #478) the model scores after the last key, dumped as -2
    int scoreCount = 0;       // core=1: override ChineseModelPaths::scoreCount (0: core's default)
    int maxGenSyllables = 0;  // core=1: override ChineseModelPaths::maxGenSyllables (0: unlimited)
    int coreDump = 0;         // core=1: dump rank()/fix()/list() features as JSONL to OUT.dump (separate from dump=1)
    int dumpRerank = 10;      // core=1 coreDump=1: score base candidates up to this rank for tune.py
    std::string engine = "rime";  // rime | pinyin (#564)
    std::string dict;             // engine=pinyin: path to zh.dict
    int touch = 1;                // engine=pinyin: phone Gaussian (1, default matching sebtype_typo) vs PC ANSI (0)
    int enginePageSize = 5;       // engine=pinyin: pageSize matching rime-ice's menu/page_size: 5
    bool generateSet = false;     // true if generate=N was explicitly passed on the command line
};

std::string jsonEscape(std::string_view s) {
    std::string out;
    out.reserve(s.size() + 2);
    out.push_back('"');
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof buf, "\\u%04x", c);
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
        }
    }
    out.push_back('"');
    return out;
}

std::string jsonFloat(float v) {
    if (std::isnan(v)) return "\"nan\"";
    if (std::isinf(v)) return v < 0 ? "\"-inf\"" : "\"inf\"";
    char buf[32];
    std::snprintf(buf, sizeof buf, "%.9g", static_cast<double>(v));
    return buf;
}

void writeCoreDump(std::ostream &out, int item, const sebtype::ChineseRankDump &d) {
    out << "{\"item\":" << item
        << ",\"ranked\":" << (d.ranked ? "true" : "false")
        << ",\"alone\":" << (d.alone ? "true" : "false")
        << ",\"word\":" << (d.word ? "true" : "false")
        << ",\"syllables\":" << d.syllables
        << ",\"letters\":" << d.letters
        << ",\"page_size\":" << d.pageSize
        << ",\"score_count\":" << d.scoreCount
        << ",\"beam\":" << d.beam
        << ",\"max_gen_syllables\":" << d.maxGenSyllables
        << ",\"traditional\":" << (d.traditional ? "true" : "false")
        << ",\"rime\":[";
    for (size_t i = 0; i < d.rime.size(); i++) {
        const auto &r = d.rime[i];
        if (i) out << ',';
        out << "{\"index\":" << r.index << ",\"text\":" << jsonEscape(r.text);
        if (r.simplified != r.text) out << ",\"simplified\":" << jsonEscape(r.simplified);
        out << ",\"whole\":" << (r.whole ? "true" : "false")
            << ",\"learned\":" << (r.learned ? "true" : "false")
            << ",\"sentence\":" << (r.sentence ? "true" : "false")
            << ",\"scored\":" << (r.scored ? "true" : "false");
        if (r.scored) out << ",\"cond\":" << jsonFloat(r.cond) << ",\"plain\":" << jsonFloat(r.plain);
        out << '}';
    }
    out << "],\"generated\":[";
    for (size_t i = 0; i < d.generated.size(); i++) {
        const auto &g = d.generated[i];
        if (i) out << ',';
        out << "{\"index\":" << g.index << ",\"text\":" << jsonEscape(g.text);
        if (g.simplified != g.text) out << ",\"simplified\":" << jsonEscape(g.simplified);
        out << ",\"cond\":" << jsonFloat(g.cond)
            << ",\"plain\":" << jsonFloat(g.plain)
            << ",\"edits\":" << g.edits
            << ",\"leaves_out\":" << (g.leavesOut ? "true" : "false")
            << ",\"misread\":" << (g.misread ? "true" : "false") << '}';
    }
    out << "],\"fix\":";
    if (!d.fix) {
        out << "null";
    } else {
        const auto &f = *d.fix;
        out << "{\"text\":" << jsonEscape(f.text);
        if (f.simplified != f.text) out << ",\"simplified\":" << jsonEscape(f.simplified);
        out << ",\"edits\":" << f.edits
            << ",\"leaves_out\":" << (f.leavesOut ? "true" : "false")
            << ",\"scored\":" << (f.scored ? "true" : "false");
        if (f.scored) out << ",\"cond\":" << jsonFloat(f.cond) << ",\"plain\":" << jsonFloat(f.plain);
        out << '}';
    }
    out << "}\n";
}

struct Scored {
    std::vector<std::string> rime;  // in Rime's order
    std::vector<float> logProb;
    std::vector<zh_lm::Text> generated;
};

std::vector<std::string> split(const std::string &s, char sep) {
    std::vector<std::string> out;
    std::stringstream in(s);
    std::string part;
    while (std::getline(in, part, sep)) out.push_back(part);
    if (!s.empty() && s.back() == sep) out.emplace_back();
    return out;
}

std::vector<std::string> texts(const std::vector<sebtype::Candidate> &list) {
    std::vector<std::string> out;
    for (const auto &c : list) out.push_back(c.text);
    return out;
}

// Rime's candidates with the model's order over the first opt.rerank (and its own candidates among them).
std::vector<std::string> rerank(zh_lm::Model &model, const Options &opt, const std::string &context,
                                const std::string &typed, std::vector<std::string> list, Scored *scored = nullptr) {
    const size_t k = std::min<size_t>(opt.rerank, list.size());
    std::vector<std::string> pool(list.begin(), list.begin() + k);
    std::vector<float> prior;
    for (size_t i = 0; i < k; i++) prior.push_back(-opt.rankWeight * std::log1p(static_cast<float>(i)));
    if (pool.empty() && opt.generate == 0) return list;
    // Scoring first lets the beam reuse what it decoded.
    auto lp = model.score(context, typed, pool);
    std::vector<zh_lm::Text> generated;
    if (opt.generate > 0) generated = model.generate(context, typed, opt.generate, static_cast<int>(typed.size()));
    if (scored) *scored = {pool, lp, generated};
    for (const auto &g : generated)
        if (std::find(pool.begin(), pool.end(), g.text) == pool.end()) {
            pool.push_back(g.text);
            prior.push_back(-opt.rankWeight * std::log1p(opt.generatedRank));
            lp.push_back(g.logProb);
        }
    if (pool.empty()) return list;
    std::vector<size_t> order(pool.size());
    for (size_t i = 0; i < order.size(); i++) order[i] = i;
    const auto better = [&](size_t a, size_t b) { return lp[a] + prior[a] > lp[b] + prior[b]; };
    std::stable_sort(order.begin(), order.end(), better);
    if (opt.plain || opt.ownPlain) {  // as core/src/chinese.cpp's rank()
        const auto head = order.begin() + std::min<size_t>(order.size(), opt.plainTop);
        std::vector<std::string> best;
        for (auto i = order.begin(); i != head; ++i) best.push_back(pool[*i]);
        const auto p = model.plain(context, best);
        for (size_t j = 0; j < p.size(); j++) lp[order[j]] += (order[j] < k ? opt.plain : opt.ownPlain) * p[j];
        std::stable_sort(order.begin(), head, better);
    }
    std::vector<std::string> out;
    for (size_t i : order) out.push_back(pool[i]);
    for (size_t i = k; i < list.size(); i++)
        if (std::find(out.begin(), out.end(), list[i]) == out.end()) out.push_back(list[i]);
    return out;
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
    if (argc < 5) {
        std::cerr << "usage: zhbench SHARED USER SET OUT [MODEL.gguf] [NAME=VALUE...]\n";
        return 2;
    }
    Options opt;
    std::string modelPath;
    int optStart = 5;
    if (argc > 5) {
        const std::string_view a5(argv[5]);
        if (a5.ends_with(".gguf") || a5.find('=') == std::string_view::npos) {
            if (!a5.empty() && a5 != "-") modelPath = std::string(a5);
            optStart = 6;
        }
    }
    std::unique_ptr<zh_lm::Model> model;
    for (int i = optStart; i < argc; i++) {
        const std::string_view arg(argv[i]);
        const size_t eq = arg.find('=');
        if (eq == std::string_view::npos || eq == 0) return std::cerr << "bad option " << arg << "\n", 2;
        const std::string key(arg.substr(0, eq)), val(arg.substr(eq + 1));
        const std::map<std::string, float *> floats{{"rankWeight", &opt.rankWeight}, {"generatedRank", &opt.generatedRank},
                                                {"plain", &opt.plain}, {"ownPlain", &opt.ownPlain}};
        const std::map<std::string, int *> ints{{"rerank", &opt.rerank}, {"generate", &opt.generate}, {"dump", &opt.dump},
                                              {"profile", &opt.profile}, {"threads", &opt.threads}, {"polling", &opt.polling},
                                              {"core", &opt.core}, {"fix", &opt.fix},
                                              {"plainTop", &opt.plainTop}, {"scoreCount", &opt.scoreCount},
                                              {"maxGenSyllables", &opt.maxGenSyllables}, {"coreDump", &opt.coreDump},
                                              {"dumpRerank", &opt.dumpRerank}, {"touch", &opt.touch},
                                              {"enginePageSize", &opt.enginePageSize}};
        if (key == "engine") opt.engine = val;
        else if (key == "dict") opt.dict = val;
        else if (floats.count(key)) *floats.at(key) = std::stof(val);
        else if (ints.count(key)) {
            *ints.at(key) = std::stoi(val);
            if (key == "generate") opt.generateSet = true;
        } else return std::cerr << "unknown option " << key << "\n", 2;
    }
    if (opt.engine != "rime" && opt.engine != "pinyin")
        return std::cerr << "unknown engine " << opt.engine << "\n", 2;
    if (!modelPath.empty() && !opt.core) model = std::make_unique<zh_lm::Model>(modelPath, opt.threads);

    const bool core = !modelPath.empty() && opt.core;
    std::ofstream dump;
    if (core ? opt.coreDump : opt.dump) dump.open(std::string(argv[4]) + ".dump");
    bool dumpNow = false;
    int currentItem = -1;

    const bool isPinyin = (opt.engine == "pinyin");
    std::unique_ptr<sebtype::Engine> rime;
    if (isPinyin) {
#ifdef SEBTYPE_PINYIN
        if (opt.dict.empty()) return std::cerr << "engine=pinyin requires dict=PATH\n", 2;
        // Pin PinyinEngine's date/time clock to UTC epoch 1735689600 (2025-01-01T00:00:00Z, matching #508's
        // Rime Lua clock freeze) so run1 vs run2 is strictly 0-diff reproducible.
        setenv("TZ", "UTC", 0);
        tzset();
        setenv("SEBTYPE_PINYIN_FIXED_TIME", "1735689600", 0);
        sebtype::PinyinPaths pp{opt.dict, 0, 0, argv[2], opt.touch != 0};
        rime = sebtype::makePinyin(pp);
        if (!rime || !rime->available())
            return std::cerr << "failed to open pinyin dict " << opt.dict << "\n", 1;
        sebtype::Settings s;
        s.pageSize = opt.enginePageSize;
        rime->applySettings(s, true);
#else
        return std::cerr << "zhbench was built without SEBTYPE_PINYIN\n", 2;
#endif
    } else {
        sebtype::RimePaths paths{argv[1], argv[2], "", false, "rime_ice"};
        rime = sebtype::makeRime(paths);
        while (rime->busy()) std::this_thread::sleep_for(std::chrono::milliseconds(50));
    }
    if (core) {
        // For engine=pinyin, leave opencc and readings empty so core/src/chinese.cpp uses PinyinEngine's
        // built-in OpenCC tables and zh.dict CHAR readings (zero Rime data dependency).
        sebtype::ChineseModelPaths zh{modelPath, isPinyin ? std::string{} : std::string(argv[1]) + "/opencc",
                                      opt.threads};
        zh.synchronous = true;
        zh.polling = opt.polling;
        if (opt.generateSet) zh.beam = opt.generate > 0 ? opt.generate : -1;
        if (opt.scoreCount > 0) zh.scoreCount = opt.scoreCount;
        if (opt.maxGenSyllables > 0) zh.maxGenSyllables = opt.maxGenSyllables;
        if (!isPinyin) zh.readings = std::string(argv[1]) + "/sebtype_readings.txt";
        if (opt.coreDump) {
            zh.dumpScoreCount = std::max({opt.dumpRerank, opt.rerank, opt.scoreCount});
            zh.dumpActive = [&] { return dumpNow; };
            zh.onDump = [&](const sebtype::ChineseRankDump &d) { writeCoreDump(dump, currentItem, d); };
        }
        rime = sebtype::withChineseModel(std::move(rime), zh, nullptr);
    }

    std::ifstream in(argv[3]);
    std::ofstream out(argv[4]), keysOut(std::string(argv[4]) + ".keys");
    std::ofstream prof;
    if (opt.profile && model) {
        prof.open(std::string(argv[4]) + ".prof");
        prof << "letters\trime";
        for (const char *name : zh_lm::Profile::names) prof << "\t" << name;
        prof << "\tdecodes\ttokens\n";
    }
    int item = -1;
    std::string line;
    using clock = std::chrono::steady_clock;
    while (std::getline(in, line)) {
        const auto f = split(line, '\t');
        if (f.size() < 3) continue;
        const std::string &context = f[0], &keys = f[1], &target = f[2];
        item++;
        rime->clear();
        std::vector<std::string> list;
        if (core) {
            // As the keyboard: the field's text before the cursor (untimed), then the keys, or for a next
            // word the text's last two characters typed in.
            std::string before = context;
            if (keys.empty())
                for (int n = 0; n < 2 && !before.empty(); n++) {
                    while ((static_cast<unsigned char>(before.back()) & 0xc0) == 0x80) before.pop_back();
                    before.pop_back();
                }
            rime->setContext(before, "", false);
            const auto t0 = clock::now();
            if (keys.empty()) rime->setContext(context, "", false);
            currentItem = item;
            for (size_t i = 0; i < keys.size(); i++) {
                const auto k0 = clock::now();
                sebtype::Key k;
                k.sym = static_cast<unsigned char>(keys[i]);
                dumpNow = opt.coreDump && (i + 1 == keys.size());
                rime->key(k);
                dumpNow = false;
                list = texts(rime->candidates(opt.pageSize));
                keysOut << std::chrono::duration<double, std::micro>(clock::now() - k0).count() << "\n";
            }
            list = texts(rime->candidates(13));
            if (keys.empty()) keysOut << std::chrono::duration<double, std::micro>(clock::now() - t0).count() << "\n";
        }
        // The keyboard reads the text before the cursor when it changes, before any key: untimed, as in the
        // English harness. A next word is timed from the commit of the text's last two characters.
        if (model && !core) {
            std::string before = context;
            if (keys.empty())
                for (int n = 0; n < 2 && !before.empty(); n++) {
                    while ((static_cast<unsigned char>(before.back()) & 0xc0) == 0x80) before.pop_back();
                    before.pop_back();
                }
            model->prime(before);
        }
        if (keys.empty() && !core) {
            const auto t0 = clock::now();
            list = texts(rime->candidates(10));
            if (model)
                for (const auto &w : model->nextWords(context, 3)) list.push_back(w.text);
            keysOut << std::chrono::duration<double, std::micro>(clock::now() - t0).count() << "\n";
        }
        for (size_t i = 0; i < keys.size() && !core; i++) {
            const auto t0 = clock::now();
            sebtype::Key k;
            k.sym = static_cast<unsigned char>(keys[i]);
            rime->key(k);
            const bool last = i + 1 == keys.size();
            list = texts(rime->candidates(last ? 10 : std::max(opt.pageSize, model ? opt.rerank : 0)));
            const double rimeUs = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
            if (model) model->profile = {};
            Scored scored;
            if (model) list = rerank(*model, opt, context, keys.substr(0, i + 1), list, last && opt.dump ? &scored : nullptr);
            for (size_t j = 0; j < scored.rime.size(); j++)
                dump << item << "\t" << j << "\t" << scored.logProb[j] << "\t" << scored.rime[j] << "\n";
            for (const auto &g : scored.generated) dump << item << "\t-1\t" << g.logProb << "\t" << g.text << "\n";
            if (model && last && opt.dump && opt.fix) {
                std::vector<std::string> fixes;
                for (const auto &c : rime->corrections(keys, opt.fix)) {
                    const auto cps = c.text;
                    bool hanOnly = !cps.empty();
                    for (size_t b = 0; b < cps.size();) {
                        const unsigned char u = cps[b];
                        hanOnly = hanOnly && u >= 0xe3 && u <= 0xe9;  // 3-byte UTF-8 in U+3000..U+9FFF
                        b += u < 0x80 ? 1 : (u >> 5) == 6 ? 2 : (u >> 4) == 14 ? 3 : 4;
                    }
                    if (hanOnly) fixes.push_back(c.text);
                }
                const auto lp = model->score(context, keys, fixes);
                for (size_t j = 0; j < fixes.size(); j++) dump << item << "\t-2\t" << lp[j] << "\t" << fixes[j] << "\n";
            }
            keysOut << std::chrono::duration<double, std::micro>(clock::now() - t0).count() << "\n";
            if (prof.is_open()) {
                prof << i + 1 << "\t" << rimeUs;
                for (double us : model->profile.us) prof << "\t" << us;
                prof << "\t" << model->profile.decodes << "\t" << model->profile.tokens << "\n";
            }
        }
        int rank = -1;
        for (size_t i = 0; i < list.size() && i < 10 && rank < 0; i++)
            if (list[i] == target) rank = static_cast<int>(i);
        std::string top;
        for (size_t i = 0; i < list.size() && i < 3; i++) top += (i ? "|" : "") + list[i];
        out << rank << "\t" << keys << "\t" << target << "\t" << top << "\n";
    }
    keysOut << "rss_kb " << peakRssKb() << "\n";
    return 0;
}
