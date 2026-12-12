// zh_lm's checks (bench.sh runs them before the sets): a tree of candidates larger than one batch scores as
// each candidate does alone, one larger than the cache leaves texts out instead of failing, and plain() keeps
// score()'s example in the cache.
// Apache-2.0, SebType.
//
//   zh_lm_test MODEL.sblm
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <string>
#include <vector>

#include "zh_lm.h"

int main(int argc, char **argv) {
    if (argc != 2) return fprintf(stderr, "usage: zh_lm_test MODEL.sblm\n"), 2;
    zh_lm::Model model(argv[1]);
    // Six texts of 40 characters, each starting with another one: 240 tree nodes (the most it takes), over the
    // 256 tokens of a batch with the example's.
    const std::string chars = "我们今天下午去公园散步然后一起吃晚饭看电影聊天说话回家休息睡觉明早起床上班工作学习读书写字跑步游泳唱歌跳舞画画";
    std::vector<std::string> cps;
    for (size_t i = 0; i < chars.size(); i += 3) cps.push_back(chars.substr(i, 3));
    std::vector<std::string> texts;
    for (size_t t = 0; t < 6; t++) {
        std::string text;
        for (size_t c = 0; c < 40; c++) text += cps[(t + c) % cps.size()];
        texts.push_back(text);
    }
    const std::string context = "今天天气很好", typed = "women";
    model.prime(context);
    const auto together = model.score(context, typed, texts);
    int failed = 0;
    for (size_t t = 0; t < texts.size(); t++) {
        const float alone = model.score(context, typed, {texts[t]})[0];
        // Batch shapes move a score by up to about 1 % (#557's checkpoints: 2.5 nats of -286 for one of these 41
        // tokens; r2: 0.07); a node read with another's logits moves it by several nats, and a text's every node.
        if (!(std::fabs(together[t] - alone) < std::max(2.0f, 0.01f * std::fabs(alone)))) {
            fprintf(stderr, "text %zu: %.3f in the tree, %.3f alone\n", t, together[t], alone);
            failed++;
        }
    }
    printf("%s: a tree of %zu nodes scores as its texts alone\n", failed ? "FAIL" : "PASS", texts.size() * 40);
    // A seventh text doesn't fit: it scores -inf, the others as before.
    std::string reversed;
    for (size_t c = 40; c-- > 0;) reversed += cps[c % cps.size()];
    texts.push_back(reversed);
    const auto over = model.score(context, typed, texts);
    const bool left = std::isinf(over.back()) && std::fabs(over[0] - together[0]) < 1.0f;
    printf("%s: a text over the tree's room is left out\n", left ? "PASS" : "FAIL");
    failed += !left;
    // plain() after score() decodes aside, keeping score()'s example in the cache (#502): it scores as it does
    // right after prime(), and score() then scores as before. "Before" is score()'s second call: its first decodes
    // the example, in other batch shapes than a cached example's, which moves an unlikely text's score by about
    // 0.1 nats (#557's checkpoints).
    const std::vector<std::string> short_{"我们", "我门", "握们去"};
    model.prime(context);
    const auto fresh = model.plain(context, short_);
    model.score(context, typed, short_);
    const auto before = model.score(context, typed, short_);
    const auto aside = model.plain(context, short_);
    const auto after = model.score(context, typed, short_);
    bool same = true;
    for (size_t t = 0; t < short_.size(); t++) {
        if (std::fabs(fresh[t] - aside[t]) < 0.1f && std::fabs(before[t] - after[t]) < 0.1f) continue;
        fprintf(stderr, "%s: plain %.3f fresh, %.3f aside; score %.3f before, %.3f after\n", short_[t].c_str(),
                fresh[t], aside[t], before[t], after[t]);
        same = false;
    }
    printf("%s: plain() beside score()'s example changes neither\n", same ? "PASS" : "FAIL");
    failed += !same;
    // Shorter prefix after a longer cached example (cancel / backspace, #769): score() + generate() must
    // match a fresh model instead of attending to stale cached suffix tokens on seq 0.
    const std::vector<std::string> zoulaiCands{"走来"};
    model.prime("");
    const auto freshScore = model.score("", "zoulai", zoulaiCands);
    const auto freshGen = model.generate("", "zoulai", 3, 6);
    model.score("", "zoulaizhe", {"走来这", "走来着"});
    model.generate("", "zoulaizhe", 3, 9);
    const auto afterScore = model.score("", "zoulai", zoulaiCands);
    const auto afterGen = model.generate("", "zoulai", 3, 6);
    bool cancelDet = freshScore.size() == afterScore.size() && freshGen.size() == afterGen.size();
    for (size_t i = 0; cancelDet && i < freshScore.size(); i++)
        cancelDet &= std::fabs(freshScore[i] - afterScore[i]) < 1e-4f;
    for (size_t i = 0; cancelDet && i < freshGen.size(); i++)
        cancelDet &= freshGen[i].text == afterGen[i].text && std::fabs(freshGen[i].logProb - afterGen[i].logProb) < 1e-4f;
    if (!cancelDet) {
        fprintf(stderr, "shorter prefix after longer cached example drifted:\n  fresh:");
        for (const auto &g : freshGen) fprintf(stderr, " %s=%.4f", g.text.c_str(), g.logProb);
        fprintf(stderr, "\n  after:");
        for (const auto &g : afterGen) fprintf(stderr, " %s=%.4f", g.text.c_str(), g.logProb);
        fprintf(stderr, "\n");
    }
    printf("%s: shorter prefix after longer cached example stays deterministic\n", cancelDet ? "PASS" : "FAIL");
    failed += !cancelDet;
    // A same-prefix score() (as fix() calls between rank()'s generate() and the next keystroke) must keep
    // mGuesses intact so the extending keystroke still batches them into its branch tree (#769).
    model.prime("");
    model.score("", "zoulai", zoulaiCands);  // cache prefix without generating guesses
    model.profile.tokens = 0;
    model.score("", "zoulaiz", zoulaiCands);
    const uint64_t cachedNoGuessTokens = model.profile.tokens;
    model.prime("");
    model.score("", "zoulai", zoulaiCands);
    model.generate("", "zoulai", 3, 6);
    model.score("", "zoulai", {"走开"});  // same prefix (fix()-style rescore)
    model.profile.tokens = 0;
    model.score("", "zoulaiz", zoulaiCands);
    const uint64_t extendedWithFixTokens = model.profile.tokens;
    model.prime("");
    model.score("", "zoulai", zoulaiCands);
    model.generate("", "zoulai", 3, 6);
    model.profile.tokens = 0;
    model.score("", "zoulaiz", zoulaiCands);
    const uint64_t extendedDirectTokens = model.profile.tokens;
    const bool keepsGuesses =
        extendedWithFixTokens == extendedDirectTokens && extendedWithFixTokens > cachedNoGuessTokens;
    if (!keepsGuesses)
        fprintf(stderr, "same-prefix score lost mGuesses reuse: with_fix=%llu direct=%llu no_guess=%llu\n",
                (unsigned long long)extendedWithFixTokens, (unsigned long long)extendedDirectTokens,
                (unsigned long long)cachedNoGuessTokens);
    printf("%s: same-prefix score keeps cross-keystroke guess reuse\n", keepsGuesses ? "PASS" : "FAIL");
    failed += !keepsGuesses;
    return failed ? 1 : 0;
}
