// ja_lm's checks (#565): mirrors zh_lm_test.cpp (multi-batch tree parity, TREE_MAX overflow,
// plain() beside score() cache safety), plus generate() / nextWords() Japanese script checks
// and a --score mode used by tools/japanese-lm/parity.py against the PyTorch checkpoint.
// Apache-2.0, SebType.
//
//   ja_lm_test MODEL.sblm
//   ja_lm_test --score MODEL.sblm < probes.tsv
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

#include "ja_lm.h"

namespace {

bool allJapaneseChars(const std::string &s) {
    if (s.empty()) return false;
    for (size_t i = 0; i < s.size();) {
        const unsigned char c = static_cast<unsigned char>(s[i]);
        if ((c >> 4) != 0xe || i + 2 >= s.size()) return false;
        const char32_t cp = ((c & 0x0f) << 12) | ((static_cast<unsigned char>(s[i + 1]) & 0x3f) << 6) |
                            (static_cast<unsigned char>(s[i + 2]) & 0x3f);
        const bool ok = (cp >= 0x3400 && cp <= 0x4dbf) || (cp >= 0x4e00 && cp <= 0x9fff) ||
                        (cp >= 0x3041 && cp <= 0x3096) || (cp >= 0x30a1 && cp <= 0x30f6) ||
                        cp == 0x30fc || cp == 0x3005;
        if (!ok) return false;
        i += 3;
    }
    return true;
}

std::string unescapeNewlines(const std::string &s) {
    std::string out;
    out.reserve(s.size());
    for (size_t i = 0; i < s.size(); i++) {
        if (s[i] == '\\' && i + 1 < s.size() && s[i + 1] == 'n') {
            out.push_back('\n');
            i++;
        } else {
            out.push_back(s[i]);
        }
    }
    return out;
}

int scoreMode(const std::string &modelPath) {
    ja_lm::Model model(modelPath);
    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        const auto t1 = line.find('\t');
        const auto t2 = line.find('\t', t1 + 1);
        if (t1 == std::string::npos || t2 == std::string::npos) return 2;
        const std::string ctx = unescapeNewlines(line.substr(0, t1));
        const std::string typed = line.substr(t1 + 1, t2 - t1 - 1);
        std::vector<std::string> cands;
        std::stringstream ss(line.substr(t2 + 1));
        std::string item;
        while (std::getline(ss, item, '|')) cands.push_back(item);
        model.prime(ctx);
        const auto scores = model.score(ctx, typed, cands);
        for (size_t i = 0; i < scores.size(); i++)
            printf("%s%.6f", i ? "\t" : "", scores[i]);
        printf("\n");
    }
    return 0;
}

int plainMode(const std::string &modelPath) {
    ja_lm::Model model(modelPath);
    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        const auto t1 = line.find('\t');
        if (t1 == std::string::npos) return 2;
        const std::string ctx = unescapeNewlines(line.substr(0, t1));
        std::vector<std::string> cands;
        std::stringstream ss(line.substr(t1 + 1));
        std::string item;
        while (std::getline(ss, item, '|')) cands.push_back(item);
        model.prime(ctx);
        const auto scores = model.plain(ctx, cands);
        for (size_t i = 0; i < scores.size(); i++)
            printf("%s%.6f", i ? "\t" : "", scores[i]);
        printf("\n");
    }
    return 0;
}

int probeMode(const std::string &modelPath) {
    ja_lm::Model model(modelPath);
    const std::vector<std::string> nextCtxs = {
        "お世話になっており",
        "よろしくお願いいたし",
        "ご確認のほど",
        "明日の会議は",
        "今日はいい",
    };
    for (const auto &ctx : nextCtxs) {
        const auto ws = model.nextWords(ctx, 5);
        printf("next[%s] ->", ctx.c_str());
        for (const auto &w : ws) printf(" %s(%.2f)", w.text.c_str(), w.logProb);
        printf("\n");
    }
    const std::vector<std::pair<std::string, std::string>> genCases = {
        {"音楽を", "きく"},
        {"薬が", "きく"},
        {"話を", "きく"},
        {"川に", "はし"},
        {"ご飯を", "はし"},
        {"道の", "はし"},
        {"新しい", "すまーとふぉん"},
        {"東京から", "しんかん"},
        {"これは", "にほんg"},
    };
    for (const auto &[ctx, typed] : genCases) {
        const auto gs = model.generate(ctx, typed, 4, 10);
        printf("gen[%s | %s] ->", ctx.c_str(), typed.c_str());
        for (const auto &g : gs) printf(" %s(%.2f)", g.text.c_str(), g.logProb);
        printf("\n");
    }
    return 0;
}

}  // namespace

int main(int argc, char **argv) {
    if (argc == 3 && std::string(argv[1]) == "--score") return scoreMode(argv[2]);
    if (argc == 3 && std::string(argv[1]) == "--plain") return plainMode(argv[2]);
    if (argc == 3 && std::string(argv[1]) == "--probe") return probeMode(argv[2]);
    if (argc != 2) return fprintf(stderr, "usage: ja_lm_test [--score|--plain|--probe] MODEL.sblm\n"), 2;

    ja_lm::Model model(argv[1]);
    int failed = 0;

    // 1. Six 40-char Japanese texts (240 tree nodes) + 22 uncached prefix tokens (>256 single batch).
    const std::string chars =
        "私達今日午後公園散歩一緒晩飯映画会話帰宅休息睡眠明朝起床仕事勉強読書筆記運動水泳歌唱音楽"
        "あいうえおかきくけこさしすせそたちつてとアイウエオカキクケコサシスセソタチツテトコーヒー日々";
    std::vector<std::string> cps;
    for (size_t i = 0; i < chars.size(); i += 3) cps.push_back(chars.substr(i, 3));
    std::vector<std::string> texts;
    for (size_t t = 0; t < 6; t++) {
        std::string text;
        for (size_t c = 0; c < 40; c++) text += cps[(t * 7 + c) % cps.size()];
        texts.push_back(text);
    }
    const std::string context = "今日はいい天気ですね。", typed = "わたしはまいにちにほんごをべんきょう";
    model.prime(context);
    model.profile = {};
    const auto together = model.score(context, typed, texts);
    int treeFailed = 0;
    if (model.profile.decodes < 1 || model.profile.tokens < 260) {
        fprintf(stderr, "expected tree decode (>=1 decode, >=260 tokens), got %d decodes / %d tokens\n",
                model.profile.decodes, model.profile.tokens);
        treeFailed++;
    }
    for (size_t t = 0; t < texts.size(); t++) {
        const float alone = model.score(context, typed, {texts[t]})[0];
        if (!(std::fabs(together[t] - alone) < std::max(2.0f, 0.01f * std::fabs(alone)))) {
            fprintf(stderr, "text %zu: %.3f in the tree, %.3f alone\n", t, together[t], alone);
            treeFailed++;
        }
    }
    printf("%s: a multi-batch tree of %zu nodes scores as its texts alone (%d decodes)\n",
           treeFailed ? "FAIL" : "PASS", texts.size() * 40, model.profile.decodes);
    failed += treeFailed;

    // 2. A 7th text over TREE_MAX scores -inf while earlier texts stay intact.
    std::string reversed;
    for (size_t c = 40; c-- > 0;) reversed += cps[(c * 3 + 1) % cps.size()];
    texts.push_back(reversed);
    const auto over = model.score(context, typed, texts);
    const bool left = std::isinf(over.back()) && std::fabs(over[0] - together[0]) < 1.0f;
    printf("%s: a text over the tree's room is left out\n", left ? "PASS" : "FAIL");
    failed += !left;

    // 3. plain() beside score()'s example decodes aside without disturbing either.
    const std::vector<std::string> short_{"私", "渡し", "わたし"};
    model.prime(context);
    const auto fresh = model.plain(context, short_);
    model.score(context, typed, short_);
    const auto before = model.score(context, typed, short_);
    const auto aside = model.plain(context, short_);
    const auto after = model.score(context, typed, short_);
    bool same = true;
    for (size_t t = 0; t < short_.size(); t++) {
        if (std::fabs(fresh[t] - aside[t]) < 0.1f && std::fabs(before[t] - after[t]) < 0.1f) continue;
        fprintf(stderr, "%s: plain %.3f fresh, %.3f aside; score %.3f before, %.3f after\n",
                short_[t].c_str(), fresh[t], aside[t], before[t], after[t]);
        same = false;
    }
    printf("%s: plain() beside score()'s example changes neither\n", same ? "PASS" : "FAIL");
    failed += !same;

    // 4. generate() emits valid Japanese script pieces, matches score(), and releases beam branches across repeated calls.
    const auto gen = model.generate("日本語を", "べんきょう", 4, 8);
    bool genOk = !gen.empty();
    for (const auto &g : gen) {
        if (!allJapaneseChars(g.text) || !std::isfinite(g.logProb)) genOk = false;
    }
    if (genOk) {
        const float rescored = model.score("日本語を", "べんきょう", {gen[0].text})[0];
        if (std::fabs(rescored - gen[0].logProb) > 0.25f) {
            fprintf(stderr, "generate top=%s (%.3f) != score (%.3f)\n",
                    gen[0].text.c_str(), gen[0].logProb, rescored);
            genOk = false;
        }
        // Repeated generate() on the same prefix must release temporary beam sequences (never hit MAX_BRANCHES).
        for (int rep = 0; rep < 8 && genOk; rep++) {
            const auto again = model.generate("日本語を", "べんきょう", 4, 8);
            if (again.empty() || again[0].text != gen[0].text) genOk = false;
        }
    }
    printf("%s: generate() returns valid Japanese candidates and releases beam branches (%zu, top=%s)\n",
           genOk ? "PASS" : "FAIL", gen.size(), gen.empty() ? "-" : gen[0].text.c_str());
    failed += !genOk;

    // 5. nextWords() returns valid Japanese continuations, caches empty context, and handles n=0 safely.
    const auto nxtZero = model.nextWords("今日は", 0);
    const auto nxt = model.nextWords("お世話になっており", 5);
    const auto empty1 = model.nextWords("", 5);
    const auto empty2 = model.nextWords("", 5);
    bool nxtOk = nxtZero.empty() && !nxt.empty() && !empty1.empty() && empty1.size() == empty2.size();
    for (const auto &w : nxt)
        if (!allJapaneseChars(w.text) || !std::isfinite(w.logProb)) nxtOk = false;
    for (size_t i = 0; i < empty1.size() && nxtOk; i++)
        if (empty1[i].text != empty2[i].text) nxtOk = false;
    printf("%s: nextWords() returns valid Japanese words (top=%s)\n",
           nxtOk ? "PASS" : "FAIL", nxt.empty() ? "-" : nxt[0].text.c_str());
    failed += !nxtOk;

    // 6. scoreFast() preserves relative score differences (exact constant shift on shared prefixes) and ranking order.
    {
        const std::vector<std::string> sharedPref = {"食事料を調整", "食事量を調整", "食事領を調整"};
        const std::string scCtx = "食べすぎた日は翌日の", scTyped = "しょくじりょうをちょうせい";
        const auto sFull = model.score(scCtx, scTyped, sharedPref);
        const auto sFast = model.scoreFast(scCtx, scTyped, sharedPref);
        bool fastOk = (sFull.size() == sFast.size() && sFull.size() == sharedPref.size());
        if (fastOk) {
            const float delta0 = sFull[0] - sFast[0];
            for (size_t i = 0; i < sharedPref.size(); ++i) {
                if (!std::isfinite(sFast[i]) || std::fabs((sFull[i] - sFast[i]) - delta0) > 0.05f) {
                    fprintf(stderr, "scoreFast[%zu] diff mismatch: full=%.4f fast=%.4f delta0=%.4f\n",
                            i, sFull[i], sFast[i], delta0);
                    fastOk = false;
                }
            }
        }
        printf("%s: scoreFast() matches score() relative diffs on shared-prefix candidates\n",
               fastOk ? "PASS" : "FAIL");
        failed += !fastOk;
    }

    // 7. KV-cache interleaving across scoreFast(), score(), generate(), plain(), and nextWordsFast().
    {
        const std::string c1 = "川に", t1 = "はし";
        const std::vector<std::string> b1 = {"橋", "箸", "端"};
        const auto refScore = model.score(c1, t1, b1);
        const auto refGen = model.generate(c1, t1, 2, 6);
        (void)model.scoreFast("音楽を", "きく", {"聴く", "聞く", "効く"});
        (void)model.nextWordsFast("今日は", {"天気", "休み", "仕事"}, 3);
        (void)model.plain("川に", {"橋", "箸"});
        const auto afterFast = model.scoreFast(c1, t1, b1);
        const auto afterScore = model.score(c1, t1, b1);
        const auto afterGen = model.generate(c1, t1, 2, 6);
        bool interOk = !refGen.empty() && !afterGen.empty() && refGen[0].text == afterGen[0].text &&
                       afterFast.size() == b1.size() && afterScore.size() == b1.size();
        for (size_t i = 0; i < b1.size() && interOk; ++i) {
            if (std::fabs(refScore[i] - afterScore[i]) > 0.05f) interOk = false;
            if (std::fabs((refScore[i] - afterFast[i]) - (refScore[0] - afterFast[0])) > 0.05f) interOk = false;
        }
        printf("%s: scoreFast/score/generate/plain/nextWordsFast KV-cache interleaving is safe\n",
               interOk ? "PASS" : "FAIL");
        failed += !interOk;
    }

    // 8. nextWordsFast() ranks provided candidates, filters dangling single-char fragments, and handles n=0.
    {
        const auto z = model.nextWordsFast("今日は", {"天気", "雨"}, 0);
        const auto nw = model.nextWordsFast("お世話になっており", {"ます", "ました", "ません"}, 5);
        bool nwfOk = z.empty() && !nw.empty() && nw.size() <= 5 && nw[0].text == "ます";
        for (const auto &w : nw) {
            if (!allJapaneseChars(w.text) || !std::isfinite(w.logProb)) nwfOk = false;
            // Ensure no dangling non-particle 1-char fragments like ど or 忘 are emitted.
            if (w.text == "ど" || w.text == "忘") nwfOk = false;
        }
        printf("%s: nextWordsFast() ranks candidates cleanly without dangling fragments (top=%s)\n",
               nwfOk ? "PASS" : "FAIL", nw.empty() ? "-" : nw[0].text.c_str());
        failed += !nwfOk;
    }

    // 9. Multi-line normalization: joins turns with "。" without doubling punctuation and strips trailing newlines.
    {
        const bool normOk =
            model.window("今日はいい天気\n散歩しよう") == "今日はいい天気。散歩しよう" &&
            model.window("今日はいい天気。\n散歩しよう") == "今日はいい天気。散歩しよう" &&
            model.window("今日はいい天気！\r\n\r\n散歩しよう\n") == "今日はいい天気！散歩しよう" &&
            model.window("今日はいい天気\n") == "今日はいい天気";
        printf("%s: multi-line normalization joins turns with 。 without doubling punctuation\n",
               normOk ? "PASS" : "FAIL");
        failed += !normOk;
    }

    // 10. Hysteresis context windowing reuses KV cache incrementally past 64 chars and trims cleanly past 256 chars.
    {
        auto utf8Chars = [](const std::string &s) {
            size_t n = 0;
            for (unsigned char c : s)
                if ((c & 0xc0u) != 0x80u) ++n;
            return n;
        };
        std::string longCtx;
        for (size_t i = 0; i < 80; ++i) longCtx += cps[i % cps.size()];
        model.prime(longCtx);
        bool hystOk = true;
        for (size_t step = 0; step < 5; ++step) {
            longCtx += cps[(80 + step) % cps.size()];
            model.profile = {};
            model.prime(longCtx);
            if (model.profile.tokens > 2) {
                fprintf(stderr, "expected incremental decode past 64 chars (<=2 tokens), got %d\n",
                        model.profile.tokens);
                hystOk = false;
            }
        }
        while (utf8Chars(longCtx) < 256) longCtx += cps[utf8Chars(longCtx) % cps.size()];
        model.prime(longCtx);
        longCtx += cps[0];  // 257 chars -> trim back to 128
        model.prime(longCtx);
        if (utf8Chars(model.window(longCtx)) != 128) hystOk = false;
        longCtx += cps[1];
        model.profile = {};
        model.prime(longCtx);
        if (model.profile.tokens > 2 || utf8Chars(model.window(longCtx)) != 129) hystOk = false;
        printf("%s: hysteresis context window reuses KV cache incrementally past 64 & 256 chars\n",
               hystOk ? "PASS" : "FAIL");
        failed += !hystOk;
    }

    // 11. 768-cell arena handles 256-char context + full 240-node candidate tree + generate() + plain().
    {
        std::string ctx256;
        for (size_t i = 0; i < 256; ++i) ctx256 += cps[i % cps.size()];
        std::vector<std::string> sixTexts(texts.begin(), texts.begin() + 6);  // 240 tree nodes
        model.prime(ctx256);
        const auto sc = model.score(ctx256, typed, sixTexts);
        const auto gen256 = model.generate(ctx256, typed, 4, 8);
        const auto pl256 = model.plain(ctx256, short_);
        bool deepOk = model.session().maxCells() == 768 && sc.size() == 6 && std::isfinite(sc[0]) &&
                      std::isfinite(sc[5]) && !gen256.empty() && pl256.size() == short_.size() &&
                      std::isfinite(pl256[0]);
        printf("%s: 768-cell arena handles 256-char ctx + 240-node tree + generate() + plain()\n",
               deepOk ? "PASS" : "FAIL");
        failed += !deepOk;
    }

    return failed ? 1 : 0;
}
