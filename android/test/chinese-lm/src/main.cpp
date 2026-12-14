// The Chinese harness (#259, #564): types each item of a set into SebType's 中文, core/'s PinyinEngine
// (src/pinyin.cpp) on zh.dict, one key at a time as a keyboard does, reading the candidates after every key,
// and with a model (tools/chinese-lm) re-ranks them on every key and, with nothing typed, predicts the next words.
// Apache-2.0, SebType.
//
//   zhbench DICT USER SET OUT [MODEL.sblm] [NAME=VALUE...]
//
// SET: lines of context<TAB>keys<TAB>target<TAB>note (make_sets.py). OUT gets a line per item:
// rank<TAB>keys<TAB>target<TAB>first five candidates joined by |<TAB>first five candidate tags joined by |,
// rank being the target's place in the list (0 first, -1 not in the first 10). Tags combine L (learned),
// S (sentence), P (partial), W (dict word / whole), or G (legacy model-generated). OUT.keys gets each key's
// time in microseconds: the key, the candidates read and, with a model, its work. Its last line is the
// process's peak RSS in kB.
// NAME=VALUE sets a ranking weight (Options below), tuned on the dev sets (tune.py); dump=1 writes, after each
// item's last key, every candidate the model scored to OUT.dump: item, base engine's rank (-1: the model's own,
// even when base has it too, so tune.py can try fewer base candidates), the model's log probability, the text.
// profile=1 writes each key's time per step (zh_lm::Profile) to OUT.prof.
// core=1 runs the keyboard's own code instead (#264): core/'s Chinese engine, the model around PinyinEngine
// (src/chinese.cpp, withChineseModel), each key timed until the model's list for it has come; the weights are
// its own then, and of the options dict (optional override for DICT), touch (0|1), enginePageSize, threads,
// polling, generate (beam width; 0 disables generation), scoreCount, maxGenSyllables, and coreDump (writes one
// JSON object per typed item to OUT.dump with all features rank()/fix()/list() consume, plus plain scores and
// base candidates up to dumpRerank; kept separate from dump=1 so select.sh's model-parity dump leaves core
// untouched and untimed-overhead-free) count.
#include <sebtype/core.h>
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
    int polling = 1;       // core=1: sebtype-rt threadpool polling (ChineseModelPaths::polling, #676)
    int core = 0;
    int fix = 0;           // Rime's corrections (sebtype_corr, #478) the model scores after the last key, dumped as -2
    int scoreCount = 0;       // core=1: override ChineseModelPaths::scoreCount (0: core's default)
    int maxGenSyllables = 0;  // core=1: override ChineseModelPaths::maxGenSyllables (0: unlimited)
    int coreDump = 0;         // core=1: dump rank()/fix()/list() features as JSONL to OUT.dump (separate from dump=1)
    int dumpRerank = 10;      // core=1 coreDump=1: score base candidates up to this rank for tune.py
    std::string engine = "pinyin";  // PinyinEngine (#564)
    std::string dict;               // optional override for argv[1] (zh.dict path)
    int touch = 1;                  // phone Gaussian (1, default) vs PC ANSI (0)
    int enginePageSize = 5;         // base pageSize for benchmark parity with baselines
    int fuzzyMask = 0;              // fuzzy pinyin bitmask (sebtype::fuzzy::*, 0 = off)
    int nineKey = 0;                // 1: Keys::NineKey (T9 / 九宫格) mode
    int session = 0;                // 1: stateful sebtype::Core session mode (s=<id>;action=turn_commit|verify_turn|verify_entity|commit|commit_top1|verify|forget|learn:...)
    bool generateSet = false;       // true if generate=N was explicitly passed on the command line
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

std::string candTag(const sebtype::Candidate &c) {
    std::string t;
    if (c.learned) t.push_back('L');
    if (c.sentence) t.push_back('S');
    if (c.partial) t.push_back('P');
    return t.empty() ? "W" : t;
}

std::string toNineKeyDigits(std::string_view s) {
    static constexpr const char *kMap = "22233344455566677778889999";
    std::string out;
    out.reserve(s.size());
    for (unsigned char c : s) {
        if (c >= 'a' && c <= 'z') out.push_back(kMap[c - 'a']);
        else if (c >= 'A' && c <= 'Z') out.push_back(kMap[c - 'A']);
        else out.push_back(static_cast<char>(c));
    }
    return out;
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
    std::string learnCode;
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
        else if (tok.starts_with("action=")) {
            const std::string_view act = tok.substr(7);
            if (act.starts_with("learn:")) {
                sn.action = "learn";
                sn.learnCode = std::string(act.substr(6));
            } else {
                sn.action = std::string(act);
            }
        }
        if (sep == std::string_view::npos) break;
        pos = sep + 1;
    }
    return sn;
}

std::string commitTargetCore(sebtype::Core &coreSession, const std::string &target) {
    sebtype::Engine *eng = coreSession.engine(sebtype::Lang::Chinese);
    if (!eng || !eng->composing() || target.empty()) {
        if (eng && eng->composing()) eng->clear();
        return {};
    }
    std::string committed;
    auto cands = coreSession.candidates(120);
    for (size_t i = 0; i < cands.size(); ++i) {
        if (cands[i].text == target) {
            coreSession.selectCandidate(static_cast<int>(i));
            committed += coreSession.takeCommit();
            if (eng->composing()) eng->clear();
            return committed;
        }
    }
    std::string rem = target;
    for (int step = 0; step < 32 && eng->composing() && !rem.empty(); ++step) {
        cands = coreSession.candidates(200);
        int bestIdx = -1;
        size_t bestLen = 0;
        for (size_t i = 0; i < cands.size(); ++i) {
            const auto &t = cands[i].text;
            if (!t.empty() && t.size() > bestLen && rem.starts_with(t)) {
                bestIdx = static_cast<int>(i);
                bestLen = t.size();
            }
        }
        if (bestIdx < 0) break;
        coreSession.selectCandidate(bestIdx);
        committed += coreSession.takeCommit();
        rem.erase(0, bestLen);
    }
    committed += coreSession.takeCommit();
    if (eng->composing()) eng->clear();
    return committed;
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
        std::cerr << "usage: zhbench DICT USER SET OUT [MODEL.sblm] [NAME=VALUE...]\n";
        return 2;
    }
    Options opt;
    std::string modelPath;
    int optStart = 5;
    if (argc > 5) {
        const std::string_view a5(argv[5]);
        if (a5.ends_with(".sblm") || a5.find('=') == std::string_view::npos) {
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
                                              {"enginePageSize", &opt.enginePageSize}, {"fuzzyMask", &opt.fuzzyMask},
                                              {"nineKey", &opt.nineKey}, {"session", &opt.session}};
        if (key == "engine") opt.engine = val;
        else if (key == "dict") opt.dict = val;
        else if (floats.count(key)) *floats.at(key) = std::stof(val);
        else if (ints.count(key)) {
            *ints.at(key) = std::stoi(val);
            if (key == "generate") opt.generateSet = true;
        } else return std::cerr << "unknown option " << key << "\n", 2;
    }
    if (opt.engine != "pinyin")
        return std::cerr << "unknown engine " << opt.engine << " (only pinyin is supported)\n", 2;
    if (!modelPath.empty() && !opt.core) model = std::make_unique<zh_lm::Model>(modelPath, opt.threads);

    const bool core = !modelPath.empty() && opt.core;
    std::ofstream dump;
    if (core ? opt.coreDump : opt.dump) dump.open(std::string(argv[4]) + ".dump");
    bool dumpNow = false;
    int currentItem = -1;

    const std::string dictPath = opt.dict.empty() ? std::string(argv[1]) : opt.dict;
    if (dictPath.empty()) return std::cerr << "zhbench requires a zh.dict path\n", 2;
    // Pin PinyinEngine's date/time clock to UTC epoch 1735689600 (2025-01-01T00:00:00Z) so run1 vs run2
    // is strictly 0-diff reproducible.
    setenv("TZ", "UTC", 0);
    tzset();
    setenv("SEBTYPE_PINYIN_FIXED_TIME", "1735689600", 0);
    sebtype::PinyinPaths pp{dictPath, 0, 0, argv[2], opt.touch != 0};
    std::unique_ptr<sebtype::Engine> engine = sebtype::makePinyin(pp);
    if (!engine || !engine->available())
        return std::cerr << "failed to open pinyin dict " << dictPath << "\n", 1;
    sebtype::Settings s;
    s.pageSize = opt.enginePageSize;
    s.fuzzyPinyin = static_cast<uint16_t>(opt.fuzzyMask);
    engine->applySettings(s, true);
    if (core) {
        // core/src/chinese.cpp uses PinyinEngine's built-in zh.dict tables and CHAR readings
        // (zero external data dependency).
        sebtype::ChineseModelPaths zh{modelPath, opt.threads};
        zh.synchronous = true;
        zh.polling = opt.polling;
        if (opt.generateSet) zh.beam = opt.generate > 0 ? opt.generate : -1;
        if (opt.scoreCount > 0) zh.scoreCount = opt.scoreCount;
        if (opt.maxGenSyllables > 0) zh.maxGenSyllables = opt.maxGenSyllables;
        if (opt.coreDump) {
            zh.dumpScoreCount = std::max({opt.dumpRerank, opt.rerank, opt.scoreCount});
            zh.dumpActive = [&] { return dumpNow; };
            zh.onDump = [&](const sebtype::ChineseRankDump &d) { writeCoreDump(dump, currentItem, d); };
        }
        engine = sebtype::withChineseModel(std::move(engine), zh, nullptr);
    }
    if (opt.nineKey) engine->setKeys(sebtype::Keys::NineKey, false);

    std::unique_ptr<sebtype::Core> coreSession;
    sebtype::Engine *eng = engine.get();
    if (opt.session) {
        sebtype::Settings cs = s;
        cs.languages = {sebtype::Lang::Chinese};
        cs.learning = true;
        coreSession = std::make_unique<sebtype::Core>(
            [&](sebtype::Lang l) -> std::unique_ptr<sebtype::Engine> {
                return l == sebtype::Lang::Chinese ? std::move(engine) : nullptr;
            },
            cs);
        coreSession->setField(sebtype::Field::Text, true);
        // Scope starts empty and activates on multi-turn actions (turn_commit/verify_turn/verify_entity)
        // so legacy UserStore-only session sets (user-learn.tsv) stay 100% backward-compatible.
        coreSession->setScope("", false);
        if (opt.nineKey) coreSession->setKeys(sebtype::Keys::NineKey, false);
        eng = coreSession->engine(sebtype::Lang::Chinese);
        if (!eng || !eng->available())
            return std::cerr << "failed to initialize Core Chinese session\n", 1;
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
    std::string prevSession;
    bool sessionFailed = false;
    int setupFailures = 0;
    std::string line;
    using clock = std::chrono::steady_clock;
    while (std::getline(in, line)) {
        const auto f = split(line, '\t');
        if (f.size() < 3) continue;
        const std::string context = unescapeNewlines(f[0]);
        const std::string &keys = f[1], &target = f[2];
        const std::string note = f.size() > 3 ? f[3] : std::string();
        item++;
        SessionNote sn;
        if (opt.session) {
            sn = parseSessionNote(note);
            const bool isMultiTurn =
                sn.action == "turn_commit" || sn.action == "verify_turn" || sn.action == "verify_entity";
            if (isMultiTurn && coreSession->activeScope().empty()) {
                coreSession->setScope("test.app", true);
            }
            if (!sn.sessionId.empty() && sn.sessionId != prevSession) {
                coreSession->forget();
                prevSession = sn.sessionId;
                sessionFailed = false;
            }
            if (sessionFailed && (sn.action == "verify_turn" || sn.action == "verify_entity" ||
                                  sn.action == "forget" || sn.action == "turn_commit")) {
                out << "-2\t" << keys << "\t" << target << "\t\t\n";
                continue;
            }
            if (sn.action == "forget") {
                coreSession->forget();
                if (keys.empty()) {
                    out << "-1\t" << keys << "\t" << target << "\t\t\n";
                    continue;
                }
            } else if (sn.action == "learn") {
                if (eng->composing()) eng->clear();
                if (!sn.learnCode.empty()) eng->learn(sn.learnCode, target);
                if (keys.empty()) {
                    out << "-1\t" << keys << "\t" << target << "\t\t\n";
                    continue;
                }
            }
        }
        const std::string typedKeys = opt.nineKey && !keys.empty() ? toNineKeyDigits(keys) : keys;
        if (opt.session) {
            if (eng->composing()) eng->clear();
        } else {
            eng->clear();
        }
        std::vector<sebtype::Candidate> candObjs;
        std::vector<std::string> list;
        std::vector<std::string> tagList;
        if (core) {
            // As the keyboard: the field's text before the cursor (untimed), then the keys, or for a next
            // word the text's last two characters typed in.
            std::string before = context;
            if (typedKeys.empty())
                for (int n = 0; n < 2 && !before.empty(); n++) {
                    while ((static_cast<unsigned char>(before.back()) & 0xc0) == 0x80) before.pop_back();
                    before.pop_back();
                }
            if (opt.session) coreSession->setContext(before, "", false);
            else eng->setContext(before, "", false);
            const auto t0 = clock::now();
            if (typedKeys.empty()) {
                if (opt.session) coreSession->setContext(context, "", false);
                else eng->setContext(context, "", false);
            }
            currentItem = item;
            for (size_t i = 0; i < typedKeys.size(); i++) {
                const auto k0 = clock::now();
                sebtype::Key k;
                k.sym = static_cast<unsigned char>(typedKeys[i]);
                dumpNow = opt.coreDump && (i + 1 == typedKeys.size());
                if (opt.session) coreSession->key(k);
                else eng->key(k);
                dumpNow = false;
                list = texts(opt.session ? coreSession->candidates(opt.pageSize) : eng->candidates(opt.pageSize));
                keysOut << std::chrono::duration<double, std::micro>(clock::now() - k0).count() << "\n";
            }
            candObjs = opt.session ? coreSession->candidates(13) : eng->candidates(13);
            list = texts(candObjs);
            for (const auto &c : candObjs) tagList.push_back(candTag(c));
            if (typedKeys.empty()) keysOut << std::chrono::duration<double, std::micro>(clock::now() - t0).count() << "\n";
        }
        // The keyboard reads the text before the cursor when it changes, before any key: untimed, as in the
        // English harness. A next word is timed from the commit of the text's last two characters.
        if (model && !core) {
            std::string before = context;
            if (typedKeys.empty())
                for (int n = 0; n < 2 && !before.empty(); n++) {
                    while ((static_cast<unsigned char>(before.back()) & 0xc0) == 0x80) before.pop_back();
                    before.pop_back();
                }
            model->prime(before);
        }
        if (typedKeys.empty() && !core) {
            const auto t0 = clock::now();
            candObjs = opt.session ? coreSession->candidates(10) : eng->candidates(10);
            list = texts(candObjs);
            for (const auto &c : candObjs) tagList.push_back(candTag(c));
            if (model)
                for (const auto &w : model->nextWords(context, 3)) {
                    list.push_back(w.text);
                    tagList.push_back("G");
                }
            keysOut << std::chrono::duration<double, std::micro>(clock::now() - t0).count() << "\n";
        }
        if (!core && opt.session && !typedKeys.empty()) {
            coreSession->setContext(context, "", false);
        }
        for (size_t i = 0; i < typedKeys.size() && !core; i++) {
            const auto t0 = clock::now();
            sebtype::Key k;
            k.sym = static_cast<unsigned char>(typedKeys[i]);
            if (opt.session) coreSession->key(k);
            else eng->key(k);
            const bool last = i + 1 == typedKeys.size();
            const int want = last ? 10 : std::max(opt.pageSize, model ? opt.rerank : 0);
            candObjs = opt.session ? coreSession->candidates(want) : eng->candidates(want);
            list = texts(candObjs);
            std::map<std::string, std::string> baseTag;
            if (last) {
                for (const auto &c : candObjs) baseTag.emplace(c.text, candTag(c));
            }
            const double baseUs = std::chrono::duration<double, std::micro>(clock::now() - t0).count();
            if (model) model->profile = {};
            Scored scored;
            if (model) list = rerank(*model, opt, context, typedKeys.substr(0, i + 1), list, last && opt.dump ? &scored : nullptr);
            if (last) {
                tagList.clear();
                for (const auto &txt : list) {
                    auto it = baseTag.find(txt);
                    tagList.push_back(it != baseTag.end() ? it->second : "G");
                }
            }
            for (size_t j = 0; j < scored.rime.size(); j++)
                dump << item << "\t" << j << "\t" << scored.logProb[j] << "\t" << scored.rime[j] << "\n";
            for (const auto &g : scored.generated) dump << item << "\t-1\t" << g.logProb << "\t" << g.text << "\n";
            if (model && last && opt.dump && opt.fix) {
                std::vector<std::string> fixes;
                for (const auto &c : eng->corrections(typedKeys, opt.fix)) {
                    const auto cps = c.text;
                    bool hanOnly = !cps.empty();
                    for (size_t b = 0; b < cps.size();) {
                        const unsigned char u = cps[b];
                        hanOnly = hanOnly && u >= 0xe3 && u <= 0xe9;  // 3-byte UTF-8 in U+3000..U+9FFF
                        b += u < 0x80 ? 1 : (u >> 5) == 6 ? 2 : (u >> 4) == 14 ? 3 : 4;
                    }
                    if (hanOnly) fixes.push_back(c.text);
                }
                const auto lp = model->score(context, typedKeys, fixes);
                for (size_t j = 0; j < fixes.size(); j++) dump << item << "\t-2\t" << lp[j] << "\t" << fixes[j] << "\n";
            }
            keysOut << std::chrono::duration<double, std::micro>(clock::now() - t0).count() << "\n";
            if (prof.is_open()) {
                prof << i + 1 << "\t" << baseUs;
                for (double us : model->profile.us) prof << "\t" << us;
                prof << "\t" << model->profile.decodes << "\t" << model->profile.tokens << "\n";
            }
        }
        int rank = -1;
        for (size_t i = 0; i < list.size() && i < 10 && rank < 0; i++)
            if (list[i] == target) rank = static_cast<int>(i);
        std::string top, topTags;
        for (size_t i = 0; i < list.size() && i < 5; i++) {
            top += (i ? "|" : "") + list[i];
            topTags += (i ? "|" : "") + (i < tagList.size() ? tagList[i] : std::string("W"));
        }
        int outRank = rank;
        if (opt.session) {
            if (sn.action == "turn_commit") {
                const std::string committed = commitTargetCore(*coreSession, target);
                if (committed != target) {
                    std::cerr << "zhbench: turn_commit mismatch in s=" << sn.sessionId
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
            } else if (sn.action == "commit") {
                (void)commitTargetCore(*coreSession, target);
            } else if (sn.action == "commit_top1") {
                if (!list.empty()) {
                    coreSession->selectCandidate(0);
                    (void)coreSession->takeCommit();
                }
                if (eng->composing()) eng->clear();
            } else {
                if (eng->composing()) eng->clear();
            }
        }
        out << outRank << "\t" << keys << "\t" << target << "\t" << top << "\t" << topTags << "\n";
    }
    if (setupFailures > 0) {
        std::cerr << "zhbench: ERROR: " << setupFailures << " turn_commit setup failure(s)\n";
    }
    keysOut << "rss_kb " << peakRssKb() << "\n";
    return 0;
}
