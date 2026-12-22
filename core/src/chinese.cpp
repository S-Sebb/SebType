// SebType core: SebType's Chinese model (engines/sebtype-lm/zh_lm, tools/chinese-lm) around 中文's Rime engine
// (#264, the experiment of #259: docs/experiments/2026-11-16-chinese-lm.md). Apache-2.0, SebType.
//
// Threads: keys go to Rime on the caller's thread (the phone's engine thread). The model loads on a worker
// thread when the engine starts, and after each change reranks Rime's first candidates, adds its own and,
// with nothing typed, predicts the next words there, as English's model does. Until its list comes, the
// list shown stays, so a key changes it once (#450); Rime's shows at once while the model takes longer. A key
// that picks meanwhile waits for it, briefly, and picks from it (#627, #639).
// The worker announces its list through READY; the frontend reads it with candidates(). Each list carries the
// revision it was asked for, which every change (a key, a pick, the field's text, the settings) moves on,
// so a list that comes late never shows.
//
// What the model reads: the field's text before the composition and Rime's input, while no part of it is
// chosen (after a partial pick Rime alone lists the rest). It scores Rime's candidates that cover the whole
// input, by their characters against Rime's syllables, and leaves the others in Rime's order after its own.
// The model's own candidates that read the letters otherwise than Rime does (n as ng, a whole syllable as one
// cut short: 当 for dan, #503) go after Rime's first two pages' candidates for the whole input when Rime's
// first is a dictionary word for all of it (但 for dan): the model was trained to accept those slips, which
// fuzzy pinyin off rules out ahead of a word typed as it is. Behind a sentence Rime pieced together (其则么早
// for qizemezao) they keep their place, where they are mostly typo fixes. Rime's syllables decide, by the
// characters' readings in rime-data's sebtype_readings.txt (8105's).
// The model's own candidates that don't spell the letters typed, but for two typos, are dropped (#563): its
// beam may end early (it ends at <E> whenever that is likelier than going on, and trained on spans of at most
// 14 characters it often is on longer input), drop a syllable (我的圣诞快乐 for wodeshengdanbukuaile) or loop
// (胖胖胖… for a clause), and plain() favours a short text, as each character costs log probability. Picking
// one commits it for all the letters typed, so 庞庞 for a clause of 20 syllables loses the rest of the clause.
// Edits are counted against the characters' readings, not Rime's syllables: Rime splits a misspelled syllable
// (xiagn as xia g n), and the model's 想 for it is right. Fuzzy pinyin (z for zh, n for ng) costs none: its
// users type it in every syllable, and the model reads it. Rime's typo corrections (below) that don't spell the
// letters so stay where Rime has them.
// Picking one of Rime's candidates selects it in Rime by its own index. Picking one of the model's puts it
// into Rime's user dictionary under the syllables typed when Rime reads them all as whole ones (#518), so it
// is learned, synced and forgotten as Rime's own picks are, and comes first the next time as they do:
// 猫狗就要 for maogoujiya too, where the model reads jiya as 就要 and Rime has no pieces for it. Selecting
// pieces that spell it didn't do that: on the phone Rime's menu holds typo corrections (就 for ji), which
// Rime learns nothing from. Initials (w m for 我没) have no syllables to store under: there it teaches Rime by
// selecting the pieces that spell it.
// 繁: the underlying engine converts its own candidates (zh.dict's built-in OpenCC tables); the model reads
// simplified text, so Engine::toSimplified turns candidates and the field's text into it, and
// Engine::toTraditional turns the model's into 繁.
//
// Typos that read as valid pinyin (#478: yuelaiyuxiao, 越来越小 meant): when Rime has typo corrections enabled
// (Engine::corrects), the caller's thread reads Rime's best correction in a session of its own
// (Engine::corrections) and passes it to the worker. The model weighs it against its list before the list
// shows (#694, #711): first when the model is about as sure of it as of the list's first, else on the first
// page when nearly as sure.
#include <sebtype/hosts.h>
#include <sebtype/recent_context.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <limits>
#include <mutex>
#include <optional>
#include <set>
#include <string_view>
#include <thread>
#include <unordered_map>
#include <utility>

#ifdef __ANDROID__
#include <sys/resource.h>
#endif

#include "trace.h"
#include "zh_lm.h"

namespace sebtype {
namespace {

// The tuned stack (#259, #790, calibrated on the 23 dev sets for SebType-Next): the model scores Rime's first
// 4, adds a beam of its own, and ranks by its log probability less 0.75 · ln(1 + Rime's rank), its own counting
// as rank 4. The beam is 3 wide since #557's retrain: at 2 it dropped 大指挥家 for dazhihuijia (#574), its 大指
// behind 大致 and 大智 after two letters' syllables, and 3 scored no dev set lower by more than a point, at
// about 15 % more time per key.
constexpr int kScored = 4, kScoredPc = 6, kBeam = 3;
// Context-conditioned short homophone candidate pools (n <= 3 syllables when Han context is present, #826):
// widens the pool passed to zh_lm so rank #5-#8 homophones (including Tier-3 dictionary words) can be promoted.
constexpr int kScoredCtxShort = 6, kScoredCtxTwo = 8, kScoredPcCtxShort = 8;
constexpr float kRankWeight = 0.75f, kOwnRank = 4;
// With no Chinese text before the cursor the model knows no more than Rime's dictionary, which it otherwise
// overrules for words typed alone (按住 → 安卓, #482): when Rime's first is a real full-span dictionary word
// (`job.word`), Rime's order weighs 2.75 · ln(1 + rank) and the model's own candidates 6 more. Synthetic
// composed sentences (`!job.word`, e.g. 晓霞人 vs 小虾仁) use the normal LM weights so fluent alternatives compete
// fairly.
constexpr float kAloneRankWeight = 2.75f, kAloneOwnPenalty = 6;
// Unified scoring priors & mismatch penalties (#779):
// - Synthetic composed sentences (sentence=true) pay kSyntheticSentencePenalty when a real full-span dictionary
//   word exists in Rime's scored pool (preferring 存款机 over 存款+及 without penalizing model.generate() on
//   abbreviations, partial inputs, or typo/fuzzy clauses).
// - When guardMisread is active (a real full-span dictionary word exists): disabled-fuzzy readings are dropped,
//   while enabled fuzzy-pinyin confusions pay kLmFuzzyPenalty per confused syllable (matching lattice kFuzzyCost)
//   so frequent fuzzy words (知道, 注意, 时间, 上班) beat rare exact words while everyday exact words stay on top.
// - On multi-word clauses (!guardMisread): enabled fuzzy readings pay kLmFuzzyClausePenalty per fuzzy syllable
//   (plus kLmDoubleFuzzyClauseExtra when both initial and final are fuzzy-swapped, e.g. suan -> shuang), while
//   disabled fuzzy readings pay kDisabledFuzzyClausePenalty per fuzzy syllable and are dropped whenever a plausible
//   exact candidate exists (and whenever trailing an exact candidate), so turning fuzzy ON strictly reduces the
//   penalty on every input (zero penalty inversion) and fuzzy OFF protects exact multi-word phrases.
// - On valid full-syllable inputs (allFullSyls), edited LM/fix candidates (m.edits > 0) pay kLmEditPenalty per edit,
//   and low-confidence non-word edits that lack conditional support over coherent exact readings are marked misread
//   so plain() cannot let them hijack coherent exact phrases (e.g. 作为很好 on zouweihenhao, 长安以西 on changanyixia).
// - When typing a full-pinyin phrase with no context (alone && pureSynth && allFullSyls), unvouched LM generations
//   uniformly pay kAloneOwnPenalty so single-char LM soups (买算向, 算向大虾仁) do not override real compounds.
constexpr float kSyntheticSentencePenalty = 2.2f;
constexpr float kLmFuzzyPenalty = 2.5f;
constexpr float kLmFuzzyClausePenalty = 0.75f;
constexpr float kLmDoubleFuzzyClauseExtra = 4.0f;
constexpr float kDisabledFuzzyClausePenalty = 5.5f;
constexpr float kDisabledDoubleFuzzyClauseExtra = 0.5f;
constexpr float kDisabledFuzzyRescueCondGap = 13.0f;
constexpr float kDisabledFuzzyLongRescueCondGap = 6.5f;
constexpr float kDisabledFuzzyRescuePlainGap = 7.0f;
constexpr float kDisabledFuzzyLongRescuePlainGap = 6.0f;
constexpr float kLmEditPenalty = 0.75f;
constexpr float kEditCondGap = 1.5f;
constexpr float kEditCondFloor = -2.5f;
constexpr float kEditCondPerChar = -0.65f;
constexpr float kEditWeakPlainGain = 3.5f;
constexpr float kTwoEditCondGap = 0.5f;
constexpr float kEditExactPlainPerChar = -6.6f;
constexpr float kRealWordGenPlainMargin = 3.5f;
constexpr float kRealWordGenPlainPerChar = -5.6f;
// The first kPlain by that score are then re-ordered with part of their log probability as plain text after
// the context (zh_lm plain()) added, so that a text that fits the letters only by a wrong first character
// (剪个深 for jiangeshen) loses there (#502): 0.78 of it for Rime's candidates and 0.83 for the model's own,
// which no dictionary vouches for (weights calibrated on the 23 dev sets for SebType-Next in #790, keeping
// #572's 0.05 own-vs-Rime gap; kPlain = 5 calibrated on r14d-avg2 across the 24 typed r13/dev sets in #826:
// +0.49 mean dev top-1, +0.42 dev top-3, -0.28 clone_clutter, 0 dev regressions, keeping kPlainWeight/kOwnPlainWeight unchanged).
constexpr size_t kPlain = 5;
constexpr size_t kExtraTailMaxRank = 3;
constexpr float kPlainWeight = 0.78f, kOwnPlainWeight = 0.83f;
constexpr size_t kNextWords = 5;
// The edits (Readings::edits) a candidate may be from the letters typed: two typos, the most a test item has
// (#563). A left-out syllable of two letters or more costs 3, or 2 where a letter typed as spelled parts its own.
constexpr int kTypos = 2;
constexpr size_t kContextBytes = 1200;  // the field's text before the cursor kept (fits 320 Han chars + ASCII)
constexpr float kSessionBoost = 2.0f;   // recency boost for same-app SessionCache hits (#815)
constexpr int kTeachCandidates = 60;    // Rime's candidates searched for each piece of a model's candidate
// Phrase-level correction (#478, unified into rank() in #779): Rime's best correction enters rank()'s unified
// scoring pool (with the same misread guard, fuzzy/edit penalties, and plain() rerank as every other candidate).
// If it does not reach top kPlain, it is kept on page 1 only while within kFixFloor of #1's combined score.
constexpr float kFixFloor = 4.0f;
// On 3+ syllable inputs, non-word runner-up sentence clones (synthetic composed sentences or LM-generated
// fragments, never real full-span dictionary words) are deferred below prefixes when their plain-text fluency is
// poor and they trail #1 (#769, #779). Tail candidates outside kPlain are plain-scored before deciding so fluent
// alternatives (e.g. 可能还是要相处几次, 尼采玩笑, 我的眼镜不见了, 大指挥家, 大虾仁) stay on page 1.
constexpr float kSentenceCloneCondMargin = 2.0f, kSentenceClonePlainMargin = 1.2f, kSentenceCloneLmMargin = 2.5f,
                kSentenceClonePlainPerChar = -5.5f, kSentenceCloneSecondaryCondMargin = 4.0f,
                kSentenceCloneSecondaryPlainPerChar = -6.0f, kWordTopCloneScoreMargin = 1.5f;
namespace ks {
constexpr uint32_t space = 0x20, BackSpace = 0xff08, Return = 0xff0d, Up = 0xff52, Down = 0xff54, Page_Up = 0xff55,
                   Page_Down = 0xff56, KP_Enter = 0xff8d, KP_0 = 0xffb0;
}

bool han(char32_t c) { return (c >= 0x3400 && c <= 0x4dbf) || (c >= 0x4e00 && c <= 0x9fff) || (c >= 0x20000 && c <= 0x3134f); }

std::vector<char32_t> codePoints(const std::string &s) {
  std::vector<char32_t> out;
  for (size_t i = 0; i < s.size();) {
    const unsigned char c = s[i];
    const int n = c < 0x80 ? 1 : (c >> 5) == 6 ? 2 : (c >> 4) == 14 ? 3 : 4;
    char32_t cp = n == 1 ? c : n == 2 ? c & 0x1f : n == 3 ? c & 0x0f : c & 0x07;
    for (int k = 1; k < n && i + k < s.size(); k++) cp = cp << 6 | (s[i + k] & 0x3f);
    out.push_back(cp);
    i += n;
  }
  return out;
}

// The number of syllables in Rime's preedit for its input, as it shows them: "ni hao ma", "z d", "xi'an".
size_t syllables(const std::string &preedit) {
  size_t n = 0;
  bool in = false;
  for (char c : preedit) {
    const bool letter = (c >= 'a' && c <= 'z') || static_cast<unsigned char>(c) >= 0x80;
    if (letter && !in) n++;
    in = letter;
  }
  return n;
}

// Rime's preedit's syllables: "ni hao ma" → ni, hao, ma; "xi'an" → xi, an; ü as v, as the readings spell it.
std::vector<std::string> syllableList(const std::string &preedit) {
  std::vector<std::string> out;
  std::string cur;
  for (size_t i = 0; i <= preedit.size(); i++) {
    if (i < preedit.size() && preedit.compare(i, 2, "ü") == 0) {
      cur += 'v', i++;
    } else if (i < preedit.size() && preedit[i] >= 'a' && preedit[i] <= 'z') {
      cur += preedit[i];
    } else if (!cur.empty()) {
      out.push_back(std::move(cur));
      cur.clear();
    }
  }
  return out;
}

// Whether keys A and B are the same or neighbours on the phone's QWERTY (english.cpp's defaultLayout: rows
// indented by half a key and 1.5 keys, 160 px high for 108 px wide). Diagonals count: 1.56 keys apart between
// the top and middle rows, 1.79 between the middle and bottom ones (z beside a, at a corner), under 1.8; the
// next keys over are 2 or more away.
bool nearKey(char a, char b) {
  static const auto near = [] {
    static const char *rows[] = {"qwertyuiop", "asdfghjkl", "zxcvbnm"};
    constexpr float indent[] = {0, 0.5f, 1.5f};
    std::array<std::pair<float, float>, 26> at{};
    for (int r = 0; r < 3; r++)
      for (int i = 0; rows[r][i]; i++) at[rows[r][i] - 'a'] = {indent[r] + float(i), r * 160.f / 108};
    std::array<std::array<bool, 26>, 26> out{};
    for (int i = 0; i < 26; i++)
      for (int j = 0; j < 26; j++)
        out[i][j] = std::hypot(at[i].first - at[j].first, at[i].second - at[j].second) < 1.8f;
    return out;
  }();
  const auto letter = [](char c) { return c >= 'a' && c <= 'z'; };
  return letter(a) && letter(b) ? near[a - 'a'][b - 'a'] : a == b;
}

// Each Han character's pinyin readings, from rime-data's sebtype_readings.txt ("字<TAB>reading" lines), or
// from Engine::charReadings() when no external readings file is supplied.
struct Readings {
  std::unordered_map<char32_t, std::vector<std::string>> of;
  std::set<std::string> syllables;
  const Engine *engine = nullptr;
  mutable std::unordered_map<char32_t, std::vector<std::string>> cache;

  Readings(const std::string &path, const Engine *fallback) {
    if (path.empty()) {
      engine = fallback;
      // Canonical Mandarin syllables for distinguishing full syllables from initials/prefixes.
      static constexpr std::string_view kSyllables =
          "a ai an ang ao ba bai ban bang bao bei ben beng bi bian biao bie bin bing bo bu ca cai can cang cao ce cen "
          "ceng cha chai chan chang chao che chen cheng chi chong chou chu chua chuai chuan chuang chui chun chuo ci "
          "cong cou cu cuan cui cun cuo da dai dan dang dao de dei den deng di dia dian diao die ding diu dong dou du "
          "duan dui dun duo e ei en eng er fa fan fang fei fen feng fiao fo fou fu ga gai gan gang gao ge gei gen geng "
          "gong gou gu gua guai guan guang gui gun guo ha hai han hang hao he hei hen heng hm hng hong hou hu hua huai "
          "huan huang hui hun huo ji jia jian jiang jiao jie jin jing jiong jiu ju juan jue jun ka kai kan kang kao ke "
          "kei ken keng kong kou ku kua kuai kuan kuang kui kun kuo la lai lan lang lao le lei leng li lia lian liang "
          "liao lie lin ling liu lo long lou lu luan lue lun luo lv lve ma mai man mang mao me mei men meng mi mian "
          "miao mie min ming miu mo mou mu na nai nan nang nao ne nei nen neng ng ni nian niang niao nie nin ning niu "
          "nong nou nu nuan nue nun nuo nv nve o ou pa pai pan pang pao pei pen peng pi pian piao pie pin ping po pou "
          "pu qi qia qian qiang qiao qie qin qing qiong qiu qu quan que qun ran rang rao re ren reng ri rong rou ru "
          "rua ruan rui run ruo sa sai san sang sao se sen seng sha shai shan shang shao she shei shen sheng shi shou "
          "shu shua shuai shuan shuang shui shun shuo si song sou su suan sui sun suo ta tai tan tang tao te tei teng "
          "ti tian tiao tie ting tong tou tu tuan tui tun tuo wa wai wan wang wei wen weng wo wu xi xia xian xiang xiao "
          "xie xin xing xiong xiu xu xuan xue xun ya yan yang yao ye yi yin ying yo yong you yu yuan yue yun za zai zan "
          "zang zao ze zei zen zeng zha zhai zhan zhang zhao zhe zhei zhen zheng zhi zhong zhou zhu zhua zhuai zhuan "
          "zhuang zhui zhun zhuo zi zong zou zu zuan zui zun zuo";
      for (size_t pos = 0; pos < kSyllables.size();) {
        size_t sp = kSyllables.find(' ', pos);
        if (sp == std::string_view::npos) sp = kSyllables.size();
        syllables.emplace(kSyllables.substr(pos, sp - pos));
        pos = sp + 1;
      }
      return;
    }
    std::ifstream in(std::filesystem::path(std::u8string_view(
        reinterpret_cast<const char8_t *>(path.data()), path.size())));  // UTF-8, as Windows' %APPDATA% may not be ASCII
    if (!in) std::fprintf(stderr, "sebtype: can't read %s\n", path.c_str());
    for (std::string line; std::getline(in, line);) {
      const size_t tab = line.find('\t');
      if (tab == std::string::npos) continue;
      const auto cps = codePoints(line.substr(0, tab));
      if (cps.size() != 1) continue;
      const std::string r = line.substr(tab + 1);
      of[cps[0]].push_back(r);
      syllables.insert(r);
    }
  }

  const std::vector<std::string> *lookup(char32_t cp) const {
    if (!engine) {
      const auto it = of.find(cp);
      return it == of.end() ? nullptr : &it->second;
    }
    auto [it, inserted] = cache.try_emplace(cp);
    if (inserted) it->second = engine->charReadings(cp);
    return it->second.empty() ? nullptr : &it->second;
  }

  // If SYLLABLES contains any unambiguous 4+ letter adjacent-key transposition of a canonical syllable
  // (e.g. "huagn"/"haung" -> "huang", "zhogn" -> "zhong") that is neither a valid syllable/prefix/2-syllable split,
  // nor 1 near-key substitution or extra adjacent key from any syllable, nor a cross-boundary swap with a neighbour,
  // and canonicalizing all such tokens yields a complete canonical syllable sequence, returns that sequence.
  std::vector<std::string> canonicalizeSwaps(const std::vector<std::string> &syl, size_t rawLetterCount) const {
    if (syl.empty()) return {};
    size_t totalLen = 0;
    for (const auto &s : syl) totalLen += s.size();
    if (totalLen != rawLetterCount) return {};

    auto isPrefix = [&](const std::string &tok) {
      const auto it = syllables.lower_bound(tok);
      return it != syllables.end() && it->starts_with(tok);
    };
    auto canSplit = [&](const std::string &tok) {
      for (size_t k = 1; k < tok.size(); k++)
        if (syllables.count(tok.substr(0, k)) && syllables.count(tok.substr(k))) return true;
      return false;
    };
    auto hasNearSubOrExtra = [&](const std::string &tok) {
      for (size_t i = 0; i < tok.size(); i++) {
        std::string s = tok;
        for (char c = 'a'; c <= 'z'; c++) {
          if (c == tok[i] || !nearKey(c, tok[i])) continue;
          s[i] = c;
          if (syllables.count(s)) return true;
        }
      }
      for (size_t i = 0; i < tok.size(); i++) {
        const bool nearAdj = (i > 0 && nearKey(tok[i - 1], tok[i])) || (i + 1 < tok.size() && nearKey(tok[i + 1], tok[i]));
        if (!nearAdj) continue;
        if (syllables.count(tok.substr(0, i) + tok.substr(i + 1))) return true;
      }
      return false;
    };
    auto hasCrossBoundarySwap = [&](const std::string &a, const std::string &b) {
      const std::string ab = a + b;
      for (size_t i = 0; i + 1 < ab.size(); i++) {
        if (ab[i] == ab[i + 1]) continue;
        std::string s = ab;
        std::swap(s[i], s[i + 1]);
        for (size_t k = 1; k < s.size(); k++) {
          if (k == a.size()) continue;
          if (syllables.count(s.substr(0, k)) && syllables.count(s.substr(k))) return true;
        }
      }
      return false;
    };

    std::vector<std::string> out = syl;
    bool anySwap = false;
    for (size_t idx = 0; idx < syl.size(); idx++) {
      const std::string &tok = syl[idx];
      if (syllables.count(tok)) continue;
      if (tok.size() < 4 || isPrefix(tok) || canSplit(tok) || hasNearSubOrExtra(tok)) return {};
      if (idx > 0 && hasCrossBoundarySwap(syl[idx - 1], tok)) return {};
      if (idx + 1 < syl.size() && hasCrossBoundarySwap(tok, syl[idx + 1])) return {};
      std::string found;
      for (size_t i = 0; i + 1 < tok.size(); i++) {
        if (tok[i] == tok[i + 1]) continue;
        std::string s = tok;
        std::swap(s[i], s[i + 1]);
        if (syllables.count(s)) {
          if (!found.empty() && found != s) return {};
          found = std::move(s);
        }
      }
      if (found.empty()) return {};
      out[idx] = std::move(found);
      anySwap = true;
    }
    return anySwap ? out : std::vector<std::string>{};
  }

  struct MatchResult {
    int edits = 0;
    int cutShort = 0;             // cut-short prefix matches on full-syllable input (e.g. la->lai, jia->jian)
    int enabledFuzzy = 0;
    int doubleFuzzy = 0;          // enabled syllables swapping both initial and final (e.g. suan -> shuang)
    int disabledFuzzy = 0;
    int disabledDoubleFuzzy = 0;  // disabled syllables swapping both initial and final (monotonicity > enabled double)
  };

  struct Variant {
    std::string text;
    int enabledFuzzy = 0;
    int doubleFuzzy = 0;
    int disabledFuzzy = 0;
    int disabledDoubleFuzzy = 0;
  };

  // Whether TEXT reads as SYLLABLES as Rime reads them: a character per syllable, each with that syllable
  // among its readings (or a fuzzy-pinyin reading enabled in FUZZYMASK), or one starting with it where the
  // syllable is no whole one (an initial, "zho").
  bool spell(const std::string &text, const std::vector<std::string> &syl, uint16_t fuzzyMask = 0) const {
    const auto cps = codePoints(text);
    if (cps.size() != syl.size()) return false;
    for (size_t i = 0; i < cps.size(); i++) {
      const auto *rd = lookup(cps[i]);
      if (!rd) return false;
      const bool whole = syllables.count(syl[i]) > 0;
      const bool exact =
          std::ranges::any_of(*rd, [&](const std::string &r) { return whole ? r == syl[i] : r.starts_with(syl[i]); });
      if (exact) continue;
      if (!whole || fuzzyMask == 0) return false;
      const auto vars = variants(*rd, fuzzyMask);
      const bool fuzzyHit = std::ranges::any_of(vars, [&](const Variant &v) {
        return v.disabledFuzzy == 0 && v.text == syl[i];
      });
      if (!fuzzyHit) return false;
    }
    return true;
  }

  // The fewest edits (and, as secondary tie-breakers, disabled/enabled fuzzy confusions) from the letters TYPED
  // to what TEXT's characters spell, each by one of its readings, fuzzy variants, or its first letters (zd for
  // 知道, ranh for 然后): a letter typed otherwise or in excess, one missing, or two swapped in a syllable cost 1,
  // but a letter typed otherwise or in excess right after another costs 2, as does one that isn't a neighbouring
  // key's: tou is no slip for tao (林宇滔 for linyutou, #612). Above kTypos edits it stops, at kTypos + 1.
  MatchResult match(const std::string &text, const std::string &typed, uint16_t fuzzyMask = 0,
                    bool blockTrailingNg = false) const {
    const size_t n = typed.size();
    constexpr int kEditShift = 40;
    constexpr int kCutShift = 32;
    constexpr int kDisShift = 24;
    constexpr int kDisDblShift = 16;
    constexpr int kDblShift = 8;
    constexpr uint64_t kInf = uint64_t{1} << 56;
    const auto slip = [&](char aimed, size_t j) -> uint64_t { return nearKey(aimed, typed[j - 1]) ? 1 : 2; };
    const auto extra = [&](size_t j) -> uint64_t {
      return std::min(j >= 2 ? slip(typed[j - 2], j) : uint64_t{2}, j < n ? slip(typed[j], j) : uint64_t{2});
    };
    struct Row {
      std::vector<uint64_t> in, off;
    };
    const auto blank = [&] { return Row{std::vector<uint64_t>(n + 1, kInf), std::vector<uint64_t>(n + 1, kInf)}; };
    const auto least = [](const Row &r, size_t j) { return std::min(r.in[j], r.off[j]); };
    const auto addCost = [](uint64_t v, uint64_t delta) { return v >= kInf ? kInf : v + delta; };
    const auto off = [&](const Row &r, size_t j, uint64_t c = 1) {
      return std::min(addCost(r.in[j], c << kEditShift), addCost(r.off[j], uint64_t{2} << kEditShift));
    };
    const auto excess = [&](Row &r) {
      for (size_t j = 1; j <= n; j++) r.off[j] = std::min(r.off[j], off(r, j - 1, extra(j)));
    };
    Row at = blank();
    at.in[0] = 0;
    excess(at);
    for (char32_t c : codePoints(text)) {
      Row next = blank();
      const auto *rd = lookup(c);
      if (!rd) {
        for (size_t j = 0; j < n; j++)
          for (size_t k = j + 1; k <= std::min(n, j + 6); k++) next.in[k] = std::min(next.in[k], least(at, j));
        excess(next);
      } else {
        // 1. Full readings (including enabled and disabled fuzzy confusions) with up to kTypos edits: every
        //    character must consume at least one typed letter (`have` vs `skip`), and missing letters count as
        //    `off` so two adjacent typos of any kind cost at least 3.
        for (const Variant &v : variants(*rd, fuzzyMask)) {
          const uint64_t fuzzyDelta = (static_cast<uint64_t>(v.disabledFuzzy) << kDisShift) +
                                      (static_cast<uint64_t>(v.disabledDoubleFuzzy) << kDisDblShift) +
                                      (static_cast<uint64_t>(v.doubleFuzzy) << kDblShift) +
                                      static_cast<uint64_t>(v.enabledFuzzy);
          Row skip = at;
          if (fuzzyDelta > 0) {
            for (size_t j = 0; j <= n; j++) {
              skip.in[j] = addCost(skip.in[j], fuzzyDelta);
              skip.off[j] = addCost(skip.off[j], fuzzyDelta);
            }
          }
          Row have = blank();
          std::vector<Row> allRows{skip};
          const std::string &r = v.text;
          for (size_t m = 0; m < r.size(); m++) {
            Row nextSkip = blank(), nextHave = blank(), all = blank();
            for (size_t j = 0; j <= n; j++) {
              nextSkip.off[j] = off(skip, j, 1);
              nextHave.off[j] = off(have, j, 1);
              if (j && r[m] == typed[j - 1])
                nextHave.in[j] = std::min(nextHave.in[j], std::min(least(skip, j - 1), least(have, j - 1)));
              if (j && r[m] != typed[j - 1]) {
                const uint64_t sc = slip(r[m], j);
                nextHave.off[j] = std::min(nextHave.off[j], std::min(off(skip, j - 1, sc), off(have, j - 1, sc)));
              }
              if (m && j >= 2 && r[m] == typed[j - 2] && r[m - 1] == typed[j - 1])
                nextHave.in[j] =
                    std::min(nextHave.in[j], addCost(least(allRows[m - 1], j - 2), uint64_t{1} << kEditShift));
            }
            excess(nextHave);
            for (size_t j = 0; j <= n; j++) {
              all.in[j] = std::min(nextSkip.in[j], nextHave.in[j]);
              all.off[j] = std::min(nextSkip.off[j], nextHave.off[j]);
            }
            skip = std::move(nextSkip);
            have = std::move(nextHave);
            allRows.push_back(std::move(all));
          }
          for (size_t j = 0; j <= n; j++) {
            next.in[j] = std::min(next.in[j], have.in[j]);
            next.off[j] = std::min(next.off[j], have.off[j]);
          }
        }
        // 2. Cut-short readings (abbreviations like zd -> 知道, partial syllables like ranh -> 然后): must be a
        //    non-empty exact prefix of a real reading of this character (never a confused z->zh expansion or an
        //    edited/empty cut-short prefix, which let wrong-length 走来走去 match zoulaizhe, #769).
        //    When all syllables are complete full pinyin (blockTrailingNg == true), record cutShort so
        //    missing-letter prefix rewrites (e.g. re->ren, la->lai, jia->jian) pay edit penalties and enter
        //    the 1-edit guard without dropping legitimate multi-slip corrections.
        const uint64_t cutDelta = blockTrailingNg ? (uint64_t{1} << kCutShift) : uint64_t{0};
        for (const std::string &r : *rd) {
          for (size_t len = 1; len < r.size(); len++) {
            // Never bypass -n <-> -ng fuzzy gating by matching the -n prefix of an -ang/-eng/-ing reading as a
            // free cut-short (non-trailing syllables always, trailing only when all syllables are complete full
            // syllables; -on -> -ong partial typing is not a fuzzy pair and stays allowed).
            const bool isNgFuzzyCut = (len + 1 == r.size() && r.ends_with("ng") && !r.ends_with("ong"));
            for (size_t j = len; j <= n; j++) {
              if (isNgFuzzyCut && (j < n || blockTrailingNg)) continue;
              if (typed.compare(j - len, len, r, 0, len) == 0)
                next.in[j] = std::min(next.in[j], addCost(least(at, j - len), cutDelta));
            }
          }
        }
        excess(next);
      }
      at = std::move(next);
      if ((std::ranges::min(at.in) >> kEditShift) > static_cast<uint64_t>(kTypos) &&
          (std::ranges::min(at.off) >> kEditShift) > static_cast<uint64_t>(kTypos))
        return {kTypos + 1, 0, 0, 0, 0, 0};
    }
    const uint64_t best = least(at, n);
    const uint64_t e = best >> kEditShift;
    if (e > static_cast<uint64_t>(kTypos)) return {kTypos + 1, 0, 0, 0, 0, 0};
    return {static_cast<int>(e), static_cast<int>((best >> kCutShift) & 0xff), static_cast<int>(best & 0xff),
            static_cast<int>((best >> kDblShift) & 0xff), static_cast<int>((best >> kDisShift) & 0xff),
            static_cast<int>((best >> kDisDblShift) & 0xff)};
  }

  int edits(const std::string &text, const std::string &typed, uint16_t fuzzyMask = 0) const {
    return match(text, typed, fuzzyMask).edits;
  }

  // READINGS and their fuzzy variants, matching PinyinLattice::buildFuzzyMap() for enabled bits in FUZZYMASK,
  // while tracking non-enabled z/c/s↔zh/ch/sh and -n↔-ng confusions as disabledFuzzy so unguarded multi-syllable
  // fuzzy clauses can still be scored with an explicit penalty (#779).
  static std::vector<Variant> variants(const std::vector<std::string> &readings, uint16_t fuzzyMask) {
    std::vector<Variant> out;
    const auto add = [&](std::string s, int en, int dbl, int dis, int disDbl) {
      if (s.empty()) return;
      for (auto &v : out) {
        if (v.text == s) {
          const auto rankTuple = [](int d, int dd, int db, int e) { return std::tuple(d, dd, db, e); };
          if (rankTuple(dis, disDbl, dbl, en) <
              rankTuple(v.disabledFuzzy, v.disabledDoubleFuzzy, v.doubleFuzzy, v.enabledFuzzy)) {
            v.enabledFuzzy = en;
            v.doubleFuzzy = dbl;
            v.disabledFuzzy = dis;
            v.disabledDoubleFuzzy = disDbl;
          }
          return;
        }
      }
      out.push_back({std::move(s), en, dbl, dis, disDbl});
    };
    for (const std::string &r : readings) {
      std::vector<Variant> initVars;
      initVars.push_back({r, 0, 0, 0, 0});
      auto trySwapPrefix = [&](std::string_view from, std::string_view to, bool enabled, bool allowDisabled) {
        if (!enabled && !allowDisabled) return;
        if (r.starts_with(from)) {
          if (from.size() == 1 && (from[0] == 'z' || from[0] == 'c' || from[0] == 's') && r.size() >= 2 && r[1] == 'h')
            return;
          initVars.push_back(
              {std::string(to) + r.substr(from.size()), enabled ? 1 : 0, 0, enabled ? 0 : 1, 0});
        }
      };
      trySwapPrefix("z", "zh", (fuzzyMask & fuzzy::Z_ZH) != 0, true);
      trySwapPrefix("zh", "z", (fuzzyMask & fuzzy::Z_ZH) != 0, true);
      trySwapPrefix("c", "ch", (fuzzyMask & fuzzy::C_CH) != 0, true);
      trySwapPrefix("ch", "c", (fuzzyMask & fuzzy::C_CH) != 0, true);
      trySwapPrefix("s", "sh", (fuzzyMask & fuzzy::S_SH) != 0, true);
      trySwapPrefix("sh", "s", (fuzzyMask & fuzzy::S_SH) != 0, true);
      trySwapPrefix("l", "n", (fuzzyMask & fuzzy::L_N) != 0, false);
      trySwapPrefix("n", "l", (fuzzyMask & fuzzy::L_N) != 0, false);
      trySwapPrefix("f", "h", (fuzzyMask & fuzzy::F_H) != 0, false);
      trySwapPrefix("h", "f", (fuzzyMask & fuzzy::F_H) != 0, false);
      trySwapPrefix("r", "l", (fuzzyMask & fuzzy::R_L) != 0, false);
      trySwapPrefix("l", "r", (fuzzyMask & fuzzy::R_L) != 0, false);
      trySwapPrefix("k", "g", (fuzzyMask & fuzzy::K_G) != 0, false);
      trySwapPrefix("g", "k", (fuzzyMask & fuzzy::K_G) != 0, false);

      for (const Variant &iv : initVars) {
        add(iv.text, iv.enabledFuzzy, iv.doubleFuzzy, iv.disabledFuzzy, iv.disabledDoubleFuzzy);
        auto tryFinal = [&](std::string_view from, std::string_view to, bool enabled) {
          if (iv.text.size() >= from.size() && std::string_view(iv.text).ends_with(from)) {
            // Match PinyinLattice::buildFuzzyMap(): charge at most 1 enabled fuzzy step per syllable for word-level
            // matching, while tracking doubleFuzzy / disabledDoubleFuzzy (both initial and final swapped, e.g.
            // suan -> shuang) so multi-word clauses penalize double-confused rewrites monotonically.
            const bool anyDisabled = iv.disabledFuzzy > 0 || !enabled;
            const bool swappedInit = iv.enabledFuzzy > 0 || iv.disabledFuzzy > 0;
            const int enDbl = (!anyDisabled && swappedInit) ? 1 : 0;
            const int disDbl = (anyDisabled && swappedInit) ? 1 : 0;
            add(iv.text.substr(0, iv.text.size() - from.size()) + std::string(to), anyDisabled ? 0 : 1, enDbl,
                anyDisabled ? 1 : 0, disDbl);
          }
        };
        const bool isIan = iv.text.ends_with("ian") || iv.text.ends_with("iang");
        const bool isUan = iv.text.ends_with("uan") || iv.text.ends_with("uang");
        if (!isIan && !isUan) {
          const bool en = (fuzzyMask & fuzzy::AN_ANG) != 0;
          tryFinal("an", "ang", en);
          tryFinal("ang", "an", en);
        }
        {
          const bool en = (fuzzyMask & fuzzy::EN_ENG) != 0;
          tryFinal("en", "eng", en);
          tryFinal("eng", "en", en);
        }
        {
          const bool en = (fuzzyMask & fuzzy::IN_ING) != 0;
          tryFinal("in", "ing", en);
          tryFinal("ing", "in", en);
        }
        if (isIan) {
          const bool en = (fuzzyMask & fuzzy::IAN_IANG) != 0;
          tryFinal("ian", "iang", en);
          tryFinal("iang", "ian", en);
        }
        if (isUan) {
          const bool en = (fuzzyMask & fuzzy::UAN_UANG) != 0;
          tryFinal("uan", "uang", en);
          tryFinal("uang", "uan", en);
        }
      }
    }
    return out;
  }
};

// A candidate the model can score: Han characters only, one per syllable of the whole input. Partial ones
// (你好 for nihaoma), Rime's English words, emoji and the clock aren't.
bool wholeInput(const std::string &text, size_t syllableCount) {
  const auto cps = codePoints(text);
  return cps.size() == syllableCount && std::ranges::all_of(cps, han);
}

// Keep Rime's #1 candidate ahead of model-generated Han alternatives when Rime explicitly pinned it:
// learned / My words (#482, #510), or full-span non-sentence CN-EN hybrids (T恤, A股, B超, U盘) and
// curated Latin/acronym entries (WiFi, KTV) that zh_lm cannot score (#804). Numeric date/time triggers
// (03:00 on sj, 2026-12-14 on rq/dt) have no ASCII letters and stay unpinned so abbr LM ranking wins.
bool keepRimeFirst(const Candidate &c) {
  if (c.learned) return true;
  if (c.partial || c.sentence || c.text.empty()) return false;
  return std::ranges::any_of(c.text, [](unsigned char ch) {
    return (ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z');
  });
}

// Delegates 简 ⇄ 繁 conversion to the underlying engine's built-in zh.dict tables.
class Converter {
 public:
  explicit Converter(std::function<std::string(std::string_view)> fn) : fn_(std::move(fn)) {}
  std::string operator()(const std::string &text) const {
    if (text.empty()) return text;
    return fn_ ? fn_(text) : text;
  }

 private:
  std::function<std::string(std::string_view)> fn_;
};

class Chinese final : public Engine {
 public:
  Chinese(std::unique_ptr<Engine> rime, const ChineseModelPaths &paths, std::function<void()> ready)
      : rime_(std::move(rime)), paths_(paths), ready_(std::move(ready)) {
    worker_ = std::thread([this] { work(); });
  }

  // A ranking in flight stops at its next step and is dropped: no ready() comes once the engine stops.
  ~Chinese() override {
    {
      std::lock_guard g(mutex_);
      stop_ = true;
      revNow_ = ~uint64_t{0};
    }
    wake_.notify_all();
    worker_.join();
  }

  bool key(const Key &k) override {
    const bool plain = !k.release && !(k.mods & (mod::Ctrl | mod::Alt | mod::Super));
    const bool nineKey = keys_ == Keys::NineKey;
    // The PCs' box may have read Rime's list for this key (Windows' server reads the page for every reply) while it
    // still shows the last key's and waits for the model's: that list is no more shown than one never read.
    if (plain && rime_->composing() && (shownRev_ != rev_ || !modelShown_) && picks(k.sym, nineKey))
      catchUp();
    if (plain && rime_->composing() && modelShown_) {
      // What Rime would commit or highlight is in its own order: the model's list picks and highlights in
      // its own instead. Paging keys are rime-ice's: Page Up/Down and - =.
      const int size = std::max(rime_->pageSize(), 1), start = highlight_ / size * size;
      const int digit = digitOf(k.sym) - 1;
      if (k.sym == ks::space) {
        pick(highlight_);
        return true;
      }
      // A digit past the last page's end picks nothing: Rime's own page isn't the one showing. From the list
      // shown, not one a correction that came since replaced (#627). In 9-key mode digits type pinyin instead.
      if (!nineKey && digit >= 0 && digit < size) {
        if (start + digit < static_cast<int>(shown_.size())) pick(start + digit);
        return true;
      }
      if (k.sym == ks::Up || k.sym == ks::Down) {
        highlightAt(highlight_ + (k.sym == ks::Up ? -1 : 1));
        return true;
      }
      if (k.sym == ks::Page_Up || k.sym == ks::Page_Down || k.sym == '-' || k.sym == '=') {
        changePage(k.sym == ks::Page_Down || k.sym == '=');
        return true;
      }
      if (commitsFirst(k.sym)) pick(highlight_);
    }
    const bool composing = rime_->composing(), taken = rime_->key(k);
    if (!k.release && !taken && !composing && !paths_.fieldText && !isModifier(k.sym)) {
      const bool noMod = !(k.mods & (mod::Ctrl | mod::Alt | mod::Super));
      if (noMod && k.sym == ks::BackSpace) RecentContext::popLastUtf8Char(context_);
      else if (noMod && (k.sym == ks::Return || k.sym == ks::KP_Enter)) context_.clear();
      else if (noMod && k.sym >= 0x20 && k.sym < 0x7f) remember(std::string(1, char(k.sym)));
      else context_.clear();
    }
    if (!k.release) changed();
    return taken;
  }

  std::string takeCommit() override {
    collect();
    return std::exchange(commit_, {});
  }

  Preedit preedit() override {
    if (rime_->composing()) {
      if (modelShown_ && shownRev_ == rev_ && !shown_.empty()) {
        if (shown_[0].rime >= 0) return rime_->preeditFor(shown_[0].rime);
        if (!shown_[0].simplified.empty()) return preeditForModelText(shown_[0].simplified);
      }
      // Hosts like Android/Windows read preedit() right before candidates()/page() once ready() fires:
      // inspect the ready model top candidate strictly read-only without mutating shown_ or breaking list hold.
      int topRime = -1;
      std::string topSimplified;
      bool hasReadyTop = false;
      {
        std::lock_guard g(mutex_);
        if (resultRev_ == rev_ && !result_.empty() && !result_[0].misread) {
          hasReadyTop = true;
          topRime = result_[0].rime;
          topSimplified = result_[0].simplified;
        }
      }
      if (hasReadyTop) {
        const auto firstRime = rime_->candidates(1);
        if (!firstRime.empty() && keepRimeFirst(firstRime[0])) return rime_->preeditFor(0);
        if (topRime >= 0) return rime_->preeditFor(topRime);
        if (!topSimplified.empty()) return preeditForModelText(topSimplified);
      }
    }
    return rime_->preedit();
  }
  std::string aux() override { return rime_->aux(); }
  bool composing() override { return rime_->composing(); }
  std::string unfinished() override { return rime_->unfinished(); }
  // What the strip highlights is what a flush commits (a field change, the keyboard hidden): the model's
  // candidate, taught to Rime as a pick would be; Rime's own preview when the model's list isn't shown. A
  // Rime candidate for part of the input leaves the rest, which Rime's flush commits after it: nothing stays
  // composing.
  // Commits what shows first, as Space does: the phone's long-press punctuation (？) waits as it does (#711).
  void flush() override {
    if (rime_->composing() && (shownRev_ != rev_ || !modelShown_)) catchUp("SebType flush");
    if (rime_->composing() && modelShown_ && shownRev_ == rev_ && !shown_.empty()) pick(highlight_);
    rime_->flush();
    changed();
  }
  void flushInput() override {
    rime_->flushInput();
    changed();
  }
  void clear() override {
    rime_->clear();
    if (!paths_.fieldText) context_.clear();
    changed();
  }

  int pageSize() override { return rime_->pageSize(); }
  // The PCs' box, read a candidate at a time from one list: not partly from Rime's and partly from the model's
  // that came while it was read, which Space would then pick from (#627).
  Page page() override {
    Candidate c;
    candidateAt(0, c);  // the list for now
    const int size = std::max(rime_->pageSize(), 1);
    if (const int need = std::max(highlighted(), 0) / size * size + size + 1; int(shown_.size()) < need) list(need);
    paging_ = true;
    Page page = Engine::page();
    paging_ = false;
    return page;
  }
  bool candidateAt(int index, Candidate &out) override {
    if (index < 0) return false;
    if (!paging_ && (static_cast<int>(shown_.size()) <= index || shownRev_ != rev_ || shownResult_ != results_))
      list(index + 1 + std::max(rime_->pageSize(), 1));
    if (index >= static_cast<int>(shown_.size())) return false;
    out = shown_[index].candidate;
    return true;
  }
  int highlighted() override {
    if (modelShown_ && rime_->composing()) return highlight_;  // what a space picks
    const int h = rime_->highlighted();
    for (size_t i = 0; i < shown_.size(); i++)
      if (shown_[i].rime == h) return static_cast<int>(i);
    return h;
  }
  // The self-test checks the data Rime deployed, so it reads Rime's list, which shows at once: this one keeps
  // the list shown until the model's comes (#450), and would read the list from before (#467).
  std::vector<Candidate> tryTyping(const std::string &text, int max, Field field) override {
    auto list = rime_->tryTyping(text, max, field);
    changed();
    return list;
  }
  void selectAt(int index) override { pick(index); }
  // In the model's list the highlight moves within it; Rime's own highlight stays on its first.
  void highlightAt(int index) override {
    if (modelShown_ && rime_->composing()) {
      if (Candidate c; candidateAt(index, c)) highlight_ = index;
      return;
    }
    rime_->highlightAt(index);
    changed();
  }
  std::string label(int indexOnPage) override { return rime_->label(indexOnPage); }

  bool latin() override { return rime_->latin(); }
  void setLatin(bool on) override {
    rime_->setLatin(on);
    changed();
  }
  bool shiftTapSwitches(uint32_t sym) override { return rime_->shiftTapSwitches(sym); }
  bool alternate() override { return rime_->alternate(); }
  void setAlternate(bool on) override {
    rime_->setAlternate(on);
    changed();
  }

  std::vector<Candidate> candidates(int max) override {
    list(max);
    std::vector<Candidate> out;
    for (const auto &item : shown_) out.push_back(item.candidate);
    return out;
  }

  // A password field's text never reaches the model, nor stays in its context. Incognito and no-learn fields
  // keep their context, as English does: the model predicts from what is on screen, in memory only, and with
  // learning off teach() selects nothing and Rime learns nothing (its no_learning option).
  void setField(Field field) override {
    rime_->setField(field);
    field_ = field;
    if (field == Field::Password) context_.clear();
    syncBaseContext();
    changed();
  }
  void setKeys(Keys keys, bool landscape) override {
    rime_->setKeys(keys, landscape);
    if (keys_ != keys) {
      keys_ = keys;
      changed();
    }
  }
  std::vector<std::string> syllablePrefixes() override { return rime_->syllablePrefixes(); }
  bool selectSyllablePrefix(int index) override {
    if (!rime_->selectSyllablePrefix(index)) return false;
    ++lockGen_;
    changed();
    // Refresh shown_ immediately from the locked base list so pre-lock candidates cannot stay visible or be tapped.
    list(std::max(rime_->pageSize(), 1) * 2, false);
    return true;
  }
  void resetDigitSeparator() override { rime_->resetDigitSeparator(); }
  void setContext(const std::string &before, const std::string &after, bool selection) override {
    if (before.empty() || before.back() < '0' || before.back() > '9') rime_->resetDigitSeparator();
    context_ = field_ == Field::Password ? std::string{} : before;
    trimContext();
    syncBaseContext(after, selection);
    changed();
  }
  void setRecentContext(const RecentContext *recent, const std::string &scope) override {
    rime_->setRecentContext(recent, scope);
    if (recent_ == recent && recentScope_ == scope) return;
    recent_ = recent;
    recentScope_ = scope;
    {
      std::lock_guard g(mutex_);
      result_.clear();
      resultRev_ = ~uint64_t{0};
    }
    syncBaseContext();
    changed();
  }
  void moveCursor(int chars) override {
    rime_->moveCursor(chars);
    changed();
  }
  bool undo() override { return rime_->undo(); }
  Edit takeEdit() override { return rime_->takeEdit(); }

  void applySettings(const Settings &settings, bool learning) override {
    rime_->applySettings(settings, learning);
    learning_ = learning;
    changed();
  }
  void forget() override {
    rime_->forget();
    context_.clear();
    syncBaseContext();
    changed();
  }
  std::string forgetError() const override { return rime_->forgetError(); }
  void reload() override { rime_->reload(); }
  void deploy() override {
    rime_->deploy();
    changed();
  }
  void save() override { rime_->save(); }
  void trim() override {
    rime_->trim();
    std::lock_guard g(mutex_);
    if (model_ && !wanted_) {
      trimWanted_ = true;
      wake_.notify_one();
    }
  }
  bool busy() override { return rime_->busy(); }
  bool available() override { return rime_->available(); }
  bool updating() override {
    std::lock_guard g(mutex_);
    return coming();
  }
  // Also a list later than the hold: the box waits for it rather than show Rime's and then reorder (#694).
  bool listComing() override {
    std::lock_guard g(mutex_);
    return coming();
  }
  // Of the list last made (candidates()), not read apart from it: a hold that ended between the two still asks
  // again, at once.
  std::chrono::milliseconds listHeld() override {
    if (!heldUntil_) return {};
    const auto left = std::chrono::ceil<std::chrono::milliseconds>(*heldUntil_ - std::chrono::steady_clock::now());
    return std::max(left, std::chrono::milliseconds(1));
  }
  std::string input() override { return rime_->input(); }
  std::string activeInput() override { return rime_->activeInput(); }
  uint16_t fuzzyPinyin() const override { return rime_->fuzzyPinyin(); }

 private:
  struct Item {
    Candidate candidate;
    int rime = -1;           // Rime's index; -1: the model's own
    std::string simplified;  // the model's own: its text as the model wrote it
    bool misread = false;    // the model's own, reading the letters otherwise than Rime (#503)
    bool afterPage1 = false; // disabled-fuzzy demoted under fuzzy OFF: placed right after page 1 (not slots 4-5)
    bool deferred = false;   // heavily dominated runner-up composed sentence, placed below prefixes (#769)
    bool pageEnd = false;    // floor-threshold fix() correction, placed last on page 1 (#478, #769)
    std::string code;        // the model's own: the input's syllables to learn it under ("mao gou ji ya", #518)
  };
  // What the worker is asked for: the model's list for Rime's input (empty: next words) after CONTEXT.
  struct Job {
    uint64_t rev;
    std::string context, input;
    std::vector<std::string> rime;  // Rime's candidates the model scores
    std::vector<int> rimeIndex;     // their indexes in Rime's list
    std::vector<bool> rimeSentence; // whether each job.rime[i] is a synthetic composed sentence
    bool traditional;
    std::vector<bool> rimeExtra;    // whether pulled from Tier 3 past prefixes (only keep ahead of prefixes if top-3)
    std::string fix;                     // Rime's best correction of the input, weighed in the list (#478, #694, #711)
    bool fixSentence = false;            // whether job.fix is a synthetic composed sentence (vs a real dictionary word)
    int pageSize = 0;
    uint16_t fuzzyMask = 0;              // active fuzzy-pinyin mask from the base engine (#779)
    std::vector<std::string> syllables;  // Rime's, for the input
    bool word = false;                   // Rime's first is a dictionary word for all of it (#503)
    bool hasWholeWord = false;           // 2+ syllables with a full-span dictionary word in Rime's top pool (#759)
    bool nineKey = false;                // 9-key (T9) digit input: rescore base candidates with plain() (#739)
    bool dump = false;                   // harness dump=1 (#572)
    int scoreCount = 0;
    std::vector<ChineseRankDump::RimeCandidate> dumpRime;
    std::unordered_map<std::string, float> sessionWeights;         // simplified text -> recency weight [0, 1]
    std::vector<std::pair<std::string, float>> sessionInject;      // matching SessionCache entries not in rime
  };

  std::string effectiveLmContext() const {
    if (field_ != Field::Text || !recent_ || recentScope_.empty()) return context_;
    const std::string rec = recent_->recentText(recentScope_, kContextBytes);
    return RecentContext::composeContext(rec, context_, kContextBytes);
  }

  // Forward trailing simplified effective context to the base PinyinEngine so zh.dict preceding-word bigrams
  // activate before zh_lm runs (falling back cleanly to RecentContext when live context_ is empty, #815).
  // Always forward without a wrapper-side cache: PinyinEngine::setContext() already no-ops on unchanged text,
  // and forwarding unconditionally ensures Text -> Plain -> Text transitions always re-sync PinyinEngine.
  void syncBaseContext(const std::string &after = {}, bool selection = false) {
    std::string eff;
    if (field_ != Field::Password) {
      if (!context_.empty()) eff = context_;
      else if (field_ == Field::Text && recent_ && !recentScope_.empty()) {
        eff = recent_->recentText(recentScope_, 64);
      }
    }
    const std::string tail = RecentContext::utf8Tail(eff, 64);
    const std::string simp = tail.empty() ? std::string{} : rime_->toSimplified(tail);
    rime_->setContext(simp, after, selection);
  }

  static std::string activePreeditText(const Preedit &p) {
    if (!p.segments.empty() && p.segments.back().highlight) return p.segments.back().text;
    return p.text();
  }

  static std::string lockedPrefixText(const Preedit &p) {
    std::string out;
    if (!p.segments.empty() && p.segments.back().highlight) {
      for (size_t i = 0; i + 1 < p.segments.size(); ++i) out += p.segments[i].text;
    }
    return out;
  }

  std::string currentActiveInput(const Preedit &p) const {
    const std::string locked = lockedPrefixText(p);
    std::string inp = rime_->activeInput();
    if (!locked.empty() && inp == rime_->input()) {
      std::string extracted;
      for (char c : activePreeditText(p)) {
        if ((c >= 'a' && c <= 'z') || (c >= '2' && c <= '9') || c == '\'') extracted.push_back(c);
      }
      if (!extracted.empty()) return extracted;
    }
    return inp;
  }

  // Aligns the active preedit syllable spacing to a model-generated candidate when its characters
  // exactly spell the typed ASCII letters via charReadings() (#759).
  Preedit preeditForModelText(const std::string &simplified) {
    Preedit base = rime_->preedit();
    if (base.segments.empty() || !base.segments.back().highlight || keys_ == Keys::NineKey) return base;
    const std::string &oldActive = base.segments.back().text;
    std::string letters;
    letters.reserve(oldActive.size());
    for (char c : oldActive) {
      if (c >= 'a' && c <= 'z') letters.push_back(c);
      else if (c != ' ') return base;
    }
    const auto cps = codePoints(simplified);
    if (letters.empty() || cps.empty() || cps.size() > 16 || !std::ranges::all_of(cps, han)) return base;
    std::vector<std::vector<std::string>> rds(cps.size());
    for (size_t i = 0; i < cps.size(); ++i) {
      rds[i] = rime_->charReadings(cps[i]);
      if (rds[i].empty()) return base;
    }
    std::vector<std::string> parts;
    parts.reserve(cps.size());
    int steps = 0;
    auto dfs = [&](auto &self, size_t idx, size_t pos) -> bool {
      if (++steps > 256) return false;
      if (idx == cps.size()) return pos == letters.size();
      for (const std::string &r : rds[idx]) {
        if (!r.empty() && pos + r.size() <= letters.size() && letters.compare(pos, r.size(), r) == 0) {
          parts.push_back(r);
          if (self(self, idx + 1, pos + r.size())) return true;
          parts.pop_back();
        }
      }
      return false;
    };
    if (!dfs(dfs, 0, 0)) return base;
    std::string spaced;
    for (const auto &s : parts) {
      if (!spaced.empty()) spaced += ' ';
      spaced += s;
    }
    if (spaced != oldActive) {
      size_t lockedBytes = 0;
      for (size_t i = 0; i + 1 < base.segments.size(); ++i) lockedBytes += base.segments[i].text.size();
      if (base.cursor > static_cast<int>(lockedBytes)) {
        const size_t oldOff = static_cast<size_t>(base.cursor) - lockedBytes;
        size_t targetLetters = 0;
        for (size_t i = 0; i < oldOff && i < oldActive.size(); ++i)
          if (oldActive[i] >= 'a' && oldActive[i] <= 'z') ++targetLetters;
        size_t seenLetters = 0, newOff = 0;
        while (newOff < spaced.size() && seenLetters < targetLetters) {
          if (spaced[newOff] >= 'a' && spaced[newOff] <= 'z') ++seenLetters;
          ++newOff;
        }
        base.cursor = static_cast<int>(lockedBytes + newOff);
      }
      base.segments.back().text = std::move(spaced);
    }
    return base;
  }

  // A digit on the top row or the keypad, with which Rime picks too; -1: none.
  static int digitOf(uint32_t sym) {
    if (sym >= '0' && sym <= '9') return int(sym - '0');
    return sym >= ks::KP_0 && sym <= ks::KP_0 + 9 ? int(sym - ks::KP_0) : -1;
  }
  // Keys that pick from the list or commit its first. In 9-key mode digits type pinyin rather than picking.
  static bool picks(uint32_t sym, bool nineKey = false) {
    return sym == ks::space || (!nineKey && digitOf(sym) > 0) || commitsFirst(sym);
  }

  // The box or the phone's strip shows the list from before the last key until the model's comes (#450): a key
  // that picks meanwhile waits for it, while the hold lasts, and the list is made again, the model's or, if it
  // hasn't come, Rime's. What the key commits is then from what shows next (#627, #639). Keys typed
  // meanwhile wait in the host's queue: every host hands keys to the engine one at a time, the phone's on its
  // engine thread, not the main one (NativeCore.post).
  // The wait is traced as English's space is, which android/perf/perf.sh reads per key: a "SebType space"
  // section as long as the wait, holding one named by what the key found: the model's list "ready", "waited"
  // for, "late" (the wait timed out), or "skipped" (hold already expired, or no model) (#639).
  void catchUp(const char *name = "SebType space") {
    {
      TraceSection section(name);
      const char *outcome;
      std::unique_lock l(mutex_);
      if (resultRev_ == rev_) outcome = "ready";
      else if (!holding()) outcome = "skipped";
      else if (done_.wait_until(l, *waitFrom_ + kListWait, [&] { return !holding(); })) outcome = "waited";
      else outcome = "late";
      TraceSection mark(outcome);
    }
    list(std::max(rime_->pageSize(), 1) + 1);
  }
  // Under mutex_: the model's list for this revision is still to come, also while the model loads (after the
  // phone's idle stop): a load that fails ends it.
  bool coming() const { return askedRev_ == rev_ && resultRev_ != rev_ && (model_ || loading_); }
  // Under mutex_: the list shown stays until the model's comes, up to kListWait from the first list asked for
  // since one came (#450, #694, #711): past that, Rime's shows at each key until the model's comes.
  bool holding() const {
    if (!coming()) return false;
    return waitFrom_ && std::chrono::steady_clock::now() - *waitFrom_ < kListWait;
  }

  // Keys Rime takes as "commit the first candidate, then this": printable ASCII but letters, digits, the
  // syllable separator ' and rime-ice's bindings - = [ ] (paging, a candidate's first or last character).
  static bool commitsFirst(uint32_t sym) {
    if (sym < 0x21 || sym > 0x7e) return false;
    const char c = static_cast<char>(sym);
    if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')) return false;
    return c != '\'' && c != '-' && c != '=' && c != '[' && c != ']';
  }

  // Makes the list shown for the current revision, up to MAX of Rime's: the model's first when it has come,
  // then Rime's others in Rime's order. A candidate of the model's own that Rime has too is Rime's.
  void list(int max, bool allowHold = true) {
    std::vector<Item> items;
    std::optional<std::vector<Item>> model;
    {
      std::lock_guard g(mutex_);
      shownResult_ = results_;
      if (resultRev_ == rev_) model = result_;
      // Until the model's list comes the one shown stays, up to kListWait: a key changes the list once, not to
      // Rime's and then to the model's (#450, #694, #711). In 9-key mode, publish fresh base candidates immediately
      // so digit edits and syllable locks never display or accept stale pre-edit candidates (#739).
      else if (allowHold && keys_ != Keys::NineKey && shownLockGen_ == lockGen_ && holding()) {
        heldUntil_ = *waitFrom_ + kListWait;
        return;
      }
      heldUntil_.reset();
      if (!coming()) waitFrom_.reset();
    }
    // Two of Rime's pages (10): about what the phone's bar and its expanded view's first row show, so the
    // common characters of what was typed come first (淡 is Rime's 6th for dan).
    const int pageSize = std::max(rime_->pageSize(), 1);
    const int pageEndAt = pageSize - 1;
    const int misreadAfter = 2 * rime_->pageSize();
    // Over-fetch from Rime by the number of deferred model items so omitting deferred full-span candidates
    // once prefixes begin never leaves shown_ shorter than max (which would prematurely end PC page() paging
    // and clear Android/expanded-grid hasMore, #877).
    int deferredCount = 0;
    if (model) {
      for (const auto &it : *model) {
        if (it.deferred) ++deferredCount;
      }
    }
    const int fetchMax =
        max > std::numeric_limits<int>::max() - deferredCount ? std::numeric_limits<int>::max() : max + deferredCount;
    const auto rime = rime_->candidates(std::max(fetchMax, misreadAfter));
    std::vector<Item> misread, afterPage, deferred, pageEnd;
    std::vector<int> deferredRime;
    const auto addPageEnd = [&] {
      for (auto &p : pageEnd) items.push_back(std::move(p));
      pageEnd.clear();
    };
    const auto addAfterPage = [&] {
      for (auto &a : afterPage) items.push_back(std::move(a));
      afterPage.clear();
    };
    const auto pushItem = [&](Item &&it) {
      items.push_back(std::move(it));
      if (!pageEnd.empty() && int(items.size()) >= pageEndAt) addPageEnd();
      if (!afterPage.empty() && int(items.size()) >= pageSize) addAfterPage();
    };
    // The model's misreadings (but those Rime lists too: fuzzy pinyin on) stay within the full-span tier
    // (after the last of Rime's first two pages that spells the whole input, never spliced after shorter
    // prefixes, #848); disabled-fuzzy demotions under fuzzy OFF go right after page 1 (kept reachable on
    // Touch/phone after page 1, and dropped on PC if shorter prefixes start before page 1 is full so PC
    // neither leaks disabled-fuzzy onto page 1 nor breaks descending length order); heavily dominated
    // runner-up sentences (deferred) are omitted once shorter prefixes begin so they never splice longer
    // sentences behind shorter prefixes (#769, #848).
    const bool pcMode = !paths_.nextWords;
    // Cap the Rime presence check for misread/afterPage1 demotions to a fixed head window (at most 32) so
    // list(33) and list(128) always produce identical candidate ordering in the 32-candidate prefix.
    const auto rimePresenceEnd =
        rime.begin() + static_cast<ptrdiff_t>(std::min<size_t>(rime.size(), std::max<size_t>(misreadAfter, 32)));
    const auto inRimeHead = [&](const std::string &text) {
      return std::ranges::find(rime.begin(), rimePresenceEnd, text, &Candidate::text) != rimePresenceEnd;
    };
    const bool hasKeptRime = model && std::ranges::any_of(*model, [](const Item &it) {
      return it.rime >= 0 && !it.deferred && !it.misread && !it.afterPage1;
    });
    if (model)
      for (auto &it : *model) {
        if (it.rime >= 0 && size_t(it.rime) < rime.size()) it.candidate.learned = rime[it.rime].learned;
        if (it.deferred && !(it.rime == 0 && !rime.empty() && (rime[0].learned || !hasKeptRime))) {
          if (it.rime >= 0) deferredRime.push_back(it.rime);
          deferred.push_back(std::move(it));
        } else if (it.pageEnd) {
          if (int(items.size()) >= pageEndAt) items.push_back(std::move(it));
          else pageEnd.push_back(std::move(it));
        } else if (it.afterPage1 && !inRimeHead(it.candidate.text)) {
          if (int(items.size()) >= pageSize) items.push_back(std::move(it));
          else afterPage.push_back(std::move(it));
        } else if (it.misread && !inRimeHead(it.candidate.text)) {
          misread.push_back(std::move(it));
        } else {
          pushItem(std::move(it));
        }
      }
    const size_t nSyls = syllables(activePreeditText(rime_->preedit()));
    int after = -1;
    if (!misread.empty()) {
      // Only count head full-input candidates before prefixes so misread-demoted typo fixes stay inside the
      // full-span tier and never splice behind shorter prefixes.
      for (int i = 0; i < int(rime.size()) && i < misreadAfter; i++) {
        if (!rime[i].partial && wholeInput(rime[i].text, nSyls)) after = i;
        else if (after >= 0) break;
      }
    }
    const int misreadMinItems = std::min<int>(3, int(rime.size()));
    const auto addMisread = [&] {
      for (auto &m : misread) pushItem(std::move(m));
      misread.clear();
    };
    const auto finishFullSpanTier = [&](bool dropDeferred, bool endOfList) {
      addPageEnd();
      addMisread();
      // On PC, only emit disabled-fuzzy afterPage1 items if page 1 is already full of full-span candidates;
      // otherwise drop them so we neither leak disabled-fuzzy onto page 1 nor break descending length order.
      // On Touch/phone, keep afterPage alive until pushItem reaches pageSize (or endOfList) so it stays
      // reachable right after page 1 without leaking onto page 1.
      if (int(items.size()) >= pageSize) {
        addAfterPage();
      } else if (pcMode) {
        afterPage.clear();
      } else if (endOfList) {
        addAfterPage();
      }
      if (dropDeferred) {
        deferred.clear();
      } else {
        for (auto &d : deferred) items.push_back(std::move(d));
        deferred.clear();
      }
    };
    if (after < 0) addMisread();
    bool enteredPrefixes = false;
    for (size_t i = 0; i < rime.size(); i++) {
      if (rime[i].partial && !enteredPrefixes) {
        enteredPrefixes = true;
        finishFullSpanTier(/*dropDeferred=*/true, /*endOfList=*/false);
      }
      if (std::ranges::find(deferredRime, int(i)) != deferredRime.end()) {
        if (!misread.empty() && int(i) >= after && int(items.size()) >= misreadMinItems) addMisread();
        continue;
      }
      if (std::ranges::none_of(items, [&](const Item &it) { return it.rime == int(i); }) &&
          std::ranges::none_of(pageEnd, [&](const Item &it) { return it.rime == int(i); })) {
        auto same = std::ranges::find_if(items, [&](const Item &it) { return it.rime < 0 && it.candidate.text == rime[i].text; });
        if (same != items.end())
          same->rime = int(i), same->candidate.comment = rime[i].comment, same->candidate.learned = rime[i].learned;
        else {
          auto samePage = std::ranges::find_if(pageEnd, [&](const Item &it) { return it.rime < 0 && it.candidate.text == rime[i].text; });
          if (samePage != pageEnd.end())
            samePage->rime = int(i), samePage->candidate.comment = rime[i].comment,
            samePage->candidate.learned = rime[i].learned;
          else {
            auto sameDef = std::ranges::find_if(deferred, [&](const Item &it) { return it.rime < 0 && it.candidate.text == rime[i].text; });
            if (sameDef != deferred.end())
              sameDef->rime = int(i), sameDef->candidate.comment = rime[i].comment,
              sameDef->candidate.learned = rime[i].learned;
            else pushItem({rime[i], int(i), {}});
          }
        }
      }
      if (!misread.empty() && int(i) >= after && int(items.size()) >= misreadMinItems) addMisread();
    }
    finishFullSpanTier(/*dropDeferred=*/enteredPrefixes, /*endOfList=*/true);
    // A word the user taught Rime or added under My words, or a full-span CN-EN/curated Latin match that Rime
    // put first, stays first: the model can't see what the user picked before (#482), scores only Han text
    // (sebword for qqzz, T恤 for txu, A股 for agu, #804) and Rime's corrections may outscore it (我们 over 我没
    // learned for wm, #510). An unlearned pure-Han first is ranked like the others: keeping every first ahead
    // cost most of the model's gain on abbreviations (#369).
    if (model && !rime.empty() && keepRimeFirst(rime[0]))
      if (const auto at = std::ranges::find(items, 0, &Item::rime); at != items.end()) std::rotate(items.begin(), at, at + 1);
    shown_ = std::move(items);
    shownRev_ = rev_;
    shownLockGen_ = lockGen_;
    shownComposing_ = rime_->composing();
    const Preedit shownPre = rime_->preedit();
    shownInput_ = currentActiveInput(shownPre);
    shownPreedit_ = shownPre.text();
    modelShown_ = model.has_value();
  }

  // Rime's best correction of INPUT that is all Han, or {"", false}.
  std::pair<std::string, bool> correction(const std::string &input) {
    TraceSection section("SebType zh fixes");
    for (auto &c : rime_->corrections(input, 4))
      if (const auto cps = codePoints(c.text); !cps.empty() && std::ranges::all_of(cps, han))
        return {std::move(c.text), c.sentence};
    return {{}, false};
  }

  void pick(int index) {
    if (index < 0) return;
    if (index >= static_cast<int>(shown_.size())) {
      // No list shown (a key's own pick): Rime's order
      rime_->selectAt(index);
      changed();
      return;
    }
    Item item = shown_[index];
    // A list kept from before the last change (#450): the word shown, which Rime's menu may have elsewhere
    // or not at all (then it is committed as the model's own are).
    if (shownRev_ != rev_) {
      // Made for what was committed since or before a syllable lock change: a tap on it does nothing.
      if ((shownComposing_ && !rime_->composing()) || shownLockGen_ != lockGen_) return;
      // In 9-key mode, reject any tap against a list built for older digits or a different syllable lock/preedit.
      const Preedit curPre = rime_->preedit();
      const std::string curInput = currentActiveInput(curPre);
      if (keys_ == Keys::NineKey &&
          (shownInput_ != curInput || shownPreedit_ != curPre.text())) {
        return;
      }
      const auto rime = rime_->candidates(kTeachCandidates);
      const auto at = std::ranges::find(rime, item.candidate.text, &Candidate::text);
      item.rime = at == rime.end() ? -1 : int(at - rime.begin());
      // Its syllables are the input's it was made for: kept while that is still the input (the phone's field
      // reports its text after each key, which moves the revision on).
      if (shownInput_ != curInput) item.code.clear();
    }
    // How a pick found the list: "model" (its order) or "rime" (Rime's alone, the model's not come yet or
    // not asked), and whether it picked Rime's candidate or the model's own; "next word" with nothing typed.
    // Both sections cover the pick's work: Rime's selection, teach()'s search piece by piece, the next list.
    TraceSection section("SebType zh pick");
    TraceSection mark(!rime_->composing() ? "next word"
                      : !modelShown_      ? "rime"
                      : item.rime >= 0    ? "model: rime's"
                                          : "model: own");
    if (item.rime >= 0) rime_->selectAt(item.rime);
    else if (rime_->composing()) teach(item);
    else {
      commit_ += item.candidate.text;
      remember(item.candidate.text);
    }
    changed();
  }

  // Commits the model's candidate ITEM and has Rime learn it: under the input's syllables (item.code), or
  // without them by selecting the Rime candidates that spell it, piece by piece from the start of the input,
  // as from the user's own picks. Where Rime has no piece that starts what is left (a typo the model fixed),
  // Rime commits nothing and learns nothing.
  void teach(const Item &item) {
    const std::string &want = item.candidate.text;
    const std::string lockedPrefix = lockedPrefixText(rime_->preedit());
    std::string left = want;
    bool taught = false;
    if (learning_ && !item.code.empty()) {
      rime_->learn(item.code, item.simplified);
    } else if (learning_) {
      for (int step = 0; step < 32 && !left.empty() && rime_->composing(); step++) {
        int best = -1;
        size_t bestSize = 0;
        const auto rime = rime_->candidates(kTeachCandidates);
        for (size_t i = 0; i < rime.size(); i++) {
          const auto &t = rime[i].text;
          if (t.size() > bestSize && left.starts_with(t)) best = int(i), bestSize = t.size();
        }
        if (best < 0) break;
        rime_->selectAt(best);
        left.erase(0, bestSize);
        if (!rime_->composing()) taught = left.empty();
      }
    }
    // Rime's own commit (the pieces, converted by Rime) gives way to the text shown.
    rime_->takeCommit();
    if (!taught) rime_->clear();
    const std::string fullCommit = lockedPrefix + want;
    commit_ += fullCommit;
    remember(fullCommit);
  }

  void remember(const std::string &committed) {
    if (committed.empty() || field_ == Field::Password) return;
    context_ += committed;
    trimContext();
  }
  void trimContext() {
    if (context_.size() <= kContextBytes) return;
    size_t cut = context_.size() - kContextBytes;
    while (cut < context_.size() && (context_[cut] & 0xc0) == 0x80) cut++;
    context_.erase(0, cut);
  }

  // Rime's commit, into the commit and the context.
  void collect() {
    const std::string rime = rime_->takeCommit();
    commit_ += rime;
    remember(rime);
  }

  // Something changed: the list shown is Rime's again until the model's for the new revision comes.
  void changed() {
    collect();
    syncBaseContext();
    rev_++;
    modelShown_ = false;
    highlight_ = 0;
    const bool wantDump = paths_.onDump && (!paths_.dumpActive || paths_.dumpActive());
    Job job{rev_, context_, {}, {}, {}, {}, rime_->alternate()};
    const bool text = field_ == Field::Text && !rime_->latin();
    if (rime_->composing()) {
      const Preedit p = rime_->preedit();
      // Score active unpicked segment even after a partial pick: prepend locked prefix to effective context (#815).
      const bool hasActive = !p.segments.empty() && p.segments.back().highlight;
      const std::string lockedPrefix = lockedPrefixText(p);
      const std::string activePre = activePreeditText(p);
      job.context = effectiveLmContext();
      if (!lockedPrefix.empty()) job.context += lockedPrefix;
      job.input = currentActiveInput(p);
      const size_t n = syllables(activePre);
      const bool alphaInput =
          std::ranges::all_of(job.input, [](char c) { return (c >= 'a' && c <= 'z') || c == '\''; });
      const bool nineKeyInput =
          keys_ == Keys::NineKey && !alphaInput &&
          std::ranges::all_of(job.input, [](char c) { return (c >= '2' && c <= '9') || c == '\''; });
      const bool hasHanCtx = std::ranges::any_of(codePoints(job.context), han);
      int defaultScored = !paths_.nextWords ? kScoredPc : kScored;
      if (hasHanCtx && alphaInput && !nineKeyInput && n >= 1 && n <= 3) {
        if (!paths_.nextWords) defaultScored = kScoredPcCtxShort;
        else defaultScored = (n == 2) ? kScoredCtxTwo : kScoredCtxShort;
      }
      const int scored = paths_.scoreCount > 0 ? paths_.scoreCount : defaultScored;
      if (!text || !hasActive || job.input.empty() || job.input.size() > zh_lm::MAX_LETTERS ||
          (!alphaInput && !nineKeyInput)) {
        want(std::nullopt);
        if (wantDump) {
          ChineseRankDump d;
          d.ranked = false;
          d.alone = std::ranges::none_of(codePoints(job.context), han);
          d.syllables = static_cast<int>(n);
          for (char c : job.input)
            if (c != '\'') d.letters++;
          d.pageSize = rime_->pageSize();
          d.scoreCount = scored;
          d.beam = paths_.beam > 0 ? paths_.beam : (paths_.beam < 0 ? 0 : kBeam);
          d.maxGenSyllables = paths_.maxGenSyllables;
          d.traditional = job.traditional;
          const int fetch = std::max({13, paths_.dumpScoreCount, 2 * d.pageSize});
          const auto base = rime_->candidates(fetch);
          for (size_t i = 0; i < base.size(); i++)
            d.rime.push_back({static_cast<int>(i), base[i].text, base[i].text,
                              !base[i].partial && wholeInput(base[i].text, n), base[i].learned, base[i].sentence});
          paths_.onDump(d);
        }
        return;
      }
      job.nineKey = nineKeyInput;
      job.fuzzyMask = rime_->fuzzyPinyin();
      job.syllables = syllableList(activePre);
      const auto rime = rime_->candidates(scored);
      const auto isNineKeyWhole = [](const Candidate &c) {
        if (c.partial) return false;
        const auto cps = codePoints(c.text);
        return !cps.empty() && std::ranges::all_of(cps, han);
      };
      const auto isWhole = [&](const Candidate &c) {
        return job.nineKey ? isNineKeyWhole(c) : (!c.partial && wholeInput(c.text, n));
      };
      // On 3-syllable pure composed sentences (no full-span dictionary word at slot 0), Tier 3 distinct-word
      // 1+2 candidates sit right after page-1 prefixes: pull up to `scored` whole-span candidates so LM reranking
      // sees both 2+1 and 1+2 alternatives (e.g. 大虾仁 alongside 大吓人, #779).
      // Similarly, on 2-3 syllable contextual homophones, scan past emoji slots and Tier-2 prefixes so rank #5-#8
      // real dictionary homophones (e.g. 食油, 启事, 工时) reach zh_lm; any whole-span word appearing after a
      // partial prefix (in either the initial or extended scan) is marked rimeExtra so it only stays ahead of
      // page-1 prefixes if it wins top-3 (#826).
      const bool pullPureSent = !job.nineKey && !rime.empty() && (n == 3 && rime[0].sentence);
      const bool pullCtxHomophone = !job.nineKey && !rime.empty() && (hasHanCtx && n >= 2 && n <= 3 && !rime[0].sentence);
      bool sawPartial = false;
      for (size_t i = 0; i < rime.size(); i++) {
        if (rime[i].partial) sawPartial = true;
        if (isWhole(rime[i])) {
          job.rime.push_back(rime[i].text);
          job.rimeIndex.push_back(int(i));
          job.rimeSentence.push_back(rime[i].sentence);
          job.rimeExtra.push_back(pullCtxHomophone && sawPartial);
        }
      }
      if ((pullPureSent || pullCtxHomophone) && static_cast<int>(job.rime.size()) < scored) {
        const int fetchMore = pullCtxHomophone ? std::max(scored + 14, 24) : std::max(scored, 14);
        const auto more = rime_->candidates(fetchMore);
        for (size_t i = rime.size(); i < more.size() && static_cast<int>(job.rime.size()) < scored; i++) {
          if (more[i].partial) sawPartial = true;
          if (isWhole(more[i]) && (!pullCtxHomophone || !more[i].sentence)) {
            job.rime.push_back(more[i].text);
            job.rimeIndex.push_back(int(i));
            job.rimeSentence.push_back(more[i].sentence);
            job.rimeExtra.push_back(pullCtxHomophone && sawPartial);
          }
        }
      }
      job.word = !rime.empty() && !rime[0].sentence && isWhole(rime[0]);
      job.hasWholeWord = !job.nineKey && n >= 2 &&
                         std::ranges::any_of(rime, [&](const Candidate &c) {
                           return !c.sentence && !c.partial && wholeInput(c.text, n);
                         });
      if (!job.nineKey && rime_->corrects()) {
        job.pageSize = rime_->pageSize();
        std::tie(job.fix, job.fixSentence) = correction(job.input);
      }
      if (learning_ && recent_ && !recentScope_.empty()) {
        auto toSimp = [&](const std::string &s) { return job.traditional ? rime_->toSimplified(s) : s; };
        for (const auto &t : job.rime) {
          const std::string simp = toSimp(t);
          const float w = std::max(recent_->recencyWeight(recentScope_, t, Lang::Chinese),
                                   simp != t ? recent_->recencyWeight(recentScope_, simp, Lang::Chinese) : 0.0f);
          if (w > 0.0f) job.sessionWeights[simp] = std::max(job.sessionWeights[simp], w);
        }
        if (!job.nineKey) {
          std::string rawLetters;
          for (char c : job.input)
            if (c != '\'') rawLetters.push_back(c);
          if (!rawLetters.empty()) {
            const auto matches = recent_->matchingEntries(recentScope_, rawLetters, 6, Lang::Chinese);
            for (const auto &m : matches) {
              const std::string simp = toSimp(m.text);
              if (!wholeInput(simp, n)) continue;
              job.sessionWeights[simp] = std::max(job.sessionWeights[simp], m.weight);
              const bool alreadyInRime = std::ranges::any_of(
                  job.rime, [&](const std::string &rt) { return toSimp(rt) == simp; });
              const bool alreadyInjected = std::ranges::any_of(
                  job.sessionInject, [&](const auto &si) { return si.first == simp; });
              if (!alreadyInRime && !alreadyInjected && job.sessionInject.size() < 3) {
                job.sessionInject.emplace_back(simp, m.weight);
              }
            }
          }
        }
      }
      if (wantDump) {
        job.dump = true;
        job.scoreCount = scored;
        if (job.pageSize <= 0) job.pageSize = rime_->pageSize();
        const int fetch = std::max({13, paths_.dumpScoreCount, 2 * job.pageSize});
        const auto full = rime_->candidates(fetch);
        for (size_t i = 0; i < full.size(); i++)
          job.dumpRime.push_back({static_cast<int>(i), full[i].text, full[i].text, isWhole(full[i]),
                                  full[i].learned, full[i].sentence});
      }
    } else if (!text || !paths_.nextWords || (!context_.empty() && context_.back() == '\n')) {
      shown_.clear();
      shownRev_ = rev_;
      shownComposing_ = false;
      shownInput_.clear();
      shownPreedit_.clear();
      heldUntil_.reset();
      return want(std::nullopt);
    } else if (!context_.empty()) {
      job.context = effectiveLmContext();
    }
    want(std::move(job));
  }

  void want(std::optional<Job> job) {
    std::unique_lock l(mutex_);
    const bool asked = job.has_value();
    wanted_ = std::move(job);
    revNow_ = rev_;
    if (!asked) {
      waitFrom_.reset();
      return;
    }
    askedRev_ = rev_;
    if (!waitFrom_) waitFrom_ = std::chrono::steady_clock::now();
    const uint64_t before = results_;
    wake_.notify_all();
    if (paths_.synchronous)
      done_.wait(l, [&] { return (resultRev_ == rev_ && results_ != before) || !loading_ && !model_; });
  }

  void work() {
#ifdef __ANDROID__
    setpriority(PRIO_PROCESS, 0, 5);
#endif
    std::unique_ptr<zh_lm::Model> model;
    const Converter s2t([this](std::string_view s) { return rime_->toTraditional(s); }),
        t2s([this](std::string_view s) { return rime_->toSimplified(s); });
    const Readings readings(paths_.readings, rime_.get());
    {
      TraceSection section("SebType zh load");
      try {
        if (!paths_.model.empty()) {
          model = std::make_unique<zh_lm::Model>(paths_.model, paths_.threads, paths_.polling,
                                                 paths_.modelOffset, paths_.modelLength);
          if (paths_.nextWords) model->setContextBudget(128, 224);
          else model->setContextBudget(192, 320);
        }
      } catch (const std::exception &e) {
        std::fprintf(stderr, "sebtype: %s\n", e.what());
      }
    }
    std::unique_lock l(mutex_);
    loading_ = false;
    model_ = model != nullptr;
    done_.notify_all();
    if (!model) {  // Rime alone: a list held while it loaded shows Rime's now
      const bool held = askedRev_ == revNow_;
      l.unlock();
      if (held && ready_) ready_();
      return;
    }
    model->stale = [this] { return revNow_.load() != working_; };
    for (;;) {
      wake_.wait(l, [&] { return stop_ || wanted_ || trimWanted_; });
      if (stop_) return;
      if (!wanted_ && trimWanted_) {
        trimWanted_ = false;
        l.unlock();
        model->trim();
        l.lock();
        continue;
      }
      trimWanted_ = false;
      Job job = std::move(*wanted_);
      wanted_.reset();
      working_ = job.rev;
      l.unlock();
      std::vector<Item> items;
      std::string context = job.traditional ? t2s(job.context) : job.context;
      std::optional<ChineseRankDump> dump;
      std::unordered_map<std::string, float> plainCache;
      if (job.dump && !job.input.empty()) dump.emplace();
      std::string rawLetters;
      for (char c : job.input)
        if (c != '\'') rawLetters += c;
      const std::vector<std::string> canonSyls =
          job.nineKey ? std::vector<std::string>{} : readings.canonicalizeSwaps(job.syllables, rawLetters.size());
      std::string modelLetters = rawLetters;
      if (!canonSyls.empty()) {
        modelLetters.clear();
        for (const auto &s : canonSyls) modelLetters += s;
      }
      try {
        if (job.input.empty()) {
          TraceSection section("SebType zh next");
          for (const auto &w : model->nextWords(context, kNextWords)) items.push_back(own(w.text, job.traditional, s2t));
        } else {
          TraceSection section("SebType zh rank");
          items = rank(*model, readings, job, context, rawLetters, modelLetters, canonSyls, t2s, s2t,
                       dump ? &*dump : nullptr, dump ? &plainCache : nullptr);
        }
      } catch (const std::exception &e) {
        std::fprintf(stderr, "sebtype: %s\n", e.what());
        items.clear();
        dump.reset();
      }
      if (dump && job.rev == revNow_) {
        try {
          finishDump(*model, readings, job, context, rawLetters, modelLetters, s2t, *dump, plainCache);
          if (job.rev == revNow_ && paths_.onDump) paths_.onDump(*dump);
        } catch (const std::exception &e) {
          std::fprintf(stderr, "sebtype: dump: %s\n", e.what());
        }
      }
      if (paths_.rankDelay.count()) std::this_thread::sleep_for(paths_.rankDelay);
      l.lock();
      if (job.rev != revNow_) continue;  // typed on meanwhile
      // A pick of the model's own is learned under the syllables typed (#518): only whole ones (not initials,
      // "w m"), a character each, as Rime's user dictionary keeps its words. When an unambiguous transposition
      // was canonicalized (#773), learn matching candidates under the canonical syllables.
      const auto &learnSyls = canonSyls.empty() ? job.syllables : canonSyls;
      if (!learnSyls.empty() &&
          std::ranges::all_of(learnSyls, [&](const std::string &s) { return readings.syllables.count(s) > 0; })) {
        std::string code;
        for (const auto &s : learnSyls) code += (code.empty() ? "" : " ") + s;
        for (auto &it : items)
          if (it.rime < 0 && wholeInput(it.simplified, learnSyls.size()) &&
              (canonSyls.empty() || readings.spell(it.simplified, canonSyls, job.fuzzyMask)))
            it.code = code;
      }
      result_ = std::move(items);
      resultRev_ = job.rev;
      if (job.rev == askedRev_) waitFrom_.reset();  // the list asked for last has come: the next one waits anew
      results_++;
      done_.notify_all();
      l.unlock();
      if (ready_) ready_();
      l.lock();
    }
  }

  static Item own(const std::string &text, bool traditional, const Converter &s2t) {
    return {{traditional ? s2t(text) : text, {}}, -1, text};
  }

  // Rime's scored candidates, Rime's best correction (when any), and the model's own, unified and best first (#779).
  std::vector<Item> rank(zh_lm::Model &model, const Readings &readings, const Job &job, const std::string &context,
                         const std::string &rawLetters, const std::string &modelLetters,
                         const std::vector<std::string> &canonSyls, const Converter &t2s, const Converter &s2t,
                         ChineseRankDump *dump = nullptr,
                         std::unordered_map<std::string, float> *plainCache = nullptr) {
    if (job.nineKey) {
      std::vector<std::string> texts;
      for (const auto &t : job.rime) texts.push_back(job.traditional ? t2s(t) : t);
      if (texts.empty()) return {};
      const bool alone = std::ranges::none_of(codePoints(context), han);
      // With no Chinese context and a real single dictionary word at #1, PinyinEngine's zh.dict word-frequency
      // ranking already reflects exact digit-constrained priors, whereas isolated plain() has no digit constraint
      // and biases toward longer proper nouns and multi-syllable collisions.
      if (alone && job.word) return {};
      std::vector<float> score = model.plain(context, texts);
      const bool hasRealWord = std::ranges::any_of(job.rimeSentence, [](bool s) { return !s; });
      const float plainWeight = alone ? kPlainWeight : 0.75f;
      std::vector<Item> items;
      for (size_t i = 0; i < texts.size(); i++) {
        float sc = plainWeight * score[i] - kRankWeight * std::log1p(float(job.rimeIndex[i]));
        if (hasRealWord && i < job.rimeSentence.size() && job.rimeSentence[i]) sc -= kSyntheticSentencePenalty;
        score[i] = sc;
        items.push_back({{job.rime[i], {}}, job.rimeIndex[i], texts[i]});
      }
      std::vector<size_t> order(items.size());
      for (size_t i = 0; i < order.size(); i++) order[i] = i;
      std::stable_sort(order.begin(), order.end(), [&](size_t a, size_t b) { return score[a] > score[b]; });
      std::vector<Item> out;
      for (size_t i : order) out.push_back(std::move(items[i]));
      return out;
    }

    const auto &spellSyls = canonSyls.empty() ? job.syllables : canonSyls;
    const bool allFullSyls =
        !spellSyls.empty() &&
        std::ranges::all_of(spellSyls, [&](const std::string &s) { return readings.syllables.count(s) > 0; });
    const bool allSpellable =
        !spellSyls.empty() &&
        std::ranges::all_of(spellSyls, [&](const std::string &s) {
          if (readings.syllables.count(s) > 0) return true;
          const auto it = readings.syllables.lower_bound(s);
          return it != readings.syllables.end() && it->starts_with(s);
        });
    const bool guardMisread = (job.word && allSpellable) || (job.hasWholeWord && allFullSyls);

    std::vector<std::string> texts;
    for (const auto &t : job.rime) texts.push_back(job.traditional ? t2s(t) : t);
    const size_t rimeCount = texts.size();

    // Fold Rime's phrase-level correction into the same batched model.score() call (#779) so it is weighed on
    // the exact same scale (with misread guard, fuzzy/edit penalties, and plain() rerank) as every other candidate.
    std::string fixSimp;
    Readings::MatchResult fixMatch{};
    int fixTextIdx = -1;
    int fixDupRimeIdx = -1;
    if (!job.fix.empty()) {
      fixSimp = job.traditional ? t2s(job.fix) : job.fix;
      fixMatch = readings.match(fixSimp, rawLetters, job.fuzzyMask, allFullSyls);
      if (dump) {
        dump->fix = {job.fix, fixSimp, fixMatch.edits, fixMatch.edits > kTypos, false, 0, 0};
      }
      if (fixMatch.edits <= kTypos) {
        for (size_t i = 0; i < rimeCount; i++) {
          if (texts[i] == fixSimp) {
            fixDupRimeIdx = static_cast<int>(i);
            break;
          }
        }
        if (fixDupRimeIdx < 0) {
          fixTextIdx = static_cast<int>(texts.size());
          texts.push_back(fixSimp);
        }
      }
    }

    auto sessionWeightOf = [&](const std::string &simp) -> float {
      const auto it = job.sessionWeights.find(simp);
      return it == job.sessionWeights.end() ? 0.0f : it->second;
    };

    // Fold matching same-app SessionCache phrases not already in Rime into model.score() (#815).
    std::vector<std::tuple<int, std::string, float, Readings::MatchResult>> sessionInjected;
    for (const auto &[simp, w] : job.sessionInject) {
      if (std::ranges::find(texts, simp) != texts.end()) continue;
      const Readings::MatchResult m = readings.match(simp, rawLetters, job.fuzzyMask, allFullSyls);
      if (m.edits > 0) continue;
      const int idx = static_cast<int>(texts.size());
      texts.push_back(simp);
      sessionInjected.emplace_back(idx, simp, w, m);
    }

    std::vector<float> rawScore = texts.empty() ? std::vector<float>{} : model.score(context, modelLetters, texts);
    if (revNow_ != job.rev) return {};
    const bool alone = std::ranges::none_of(codePoints(context), han);
    const bool pureSynth = !job.rimeSentence.empty() && job.rimeSentence[0];
    const bool aloneWord = alone && !pureSynth;
    const float rankWeight = aloneWord ? kAloneRankWeight : kRankWeight;
    const float ownPenalty = aloneWord ? kAloneOwnPenalty : kRankWeight * std::log1p(kOwnRank);
    const float genOwnPenalty = (alone && pureSynth && allFullSyls) ? kAloneOwnPenalty : ownPenalty;
    const float fixPenalty = kRankWeight * std::log1p(kOwnRank);
    const auto mismatchPenalty = [guardMisread, allFullSyls](const Readings::MatchResult &m) {
      float p = 0.0f;
      if (guardMisread) {
        p += kLmFuzzyPenalty * static_cast<float>(m.enabledFuzzy);
      } else {
        p += kLmFuzzyClausePenalty * static_cast<float>(m.enabledFuzzy);
        p += kLmDoubleFuzzyClauseExtra * static_cast<float>(m.doubleFuzzy);
        p += kDisabledFuzzyClausePenalty * static_cast<float>(m.disabledFuzzy);
        p += kDisabledDoubleFuzzyClauseExtra * static_cast<float>(m.disabledDoubleFuzzy);
      }
      if (allFullSyls && (m.edits + m.cutShort) > 0) p += kLmEditPenalty * static_cast<float>(m.edits + m.cutShort);
      return p;
    };

    std::vector<Item> items;
    std::vector<float> cond;
    std::vector<float> score;
    std::vector<bool> isRealWord;
    std::vector<bool> isFixItem;
    std::vector<bool> isExtraTail;
    std::vector<Readings::MatchResult> itemMatch;

    const int baseOffset = job.rimeIndex.empty() ? 0 : job.rimeIndex[0];
    int prevEff = -1;
    for (size_t i = 0; i < rimeCount; i++) {
      const bool realWord = i < job.rimeSentence.size() && !job.rimeSentence[i];
      const bool extraTail = i < job.rimeExtra.size() && job.rimeExtra[i];
      // Tier-3 homophones pulled past Tier-2 prefixes have raw rimeIndex inflated by intervening prefixes;
      // keep effRank strictly monotonic across scored whole-span candidates and capped at job.rimeIndex[i]
      // so extra-tail pulls neither pay a prefix-inflated penalty nor receive a lower penalty than prior slots.
      const int effRank =
          pureSynth
              ? static_cast<int>(i)
              : (extraTail ? std::min(job.rimeIndex[i], std::max(prevEff + 1, static_cast<int>(i) + baseOffset))
                           : job.rimeIndex[i]);
      prevEff = effRank;
      const Readings::MatchResult m = readings.match(texts[i], rawLetters, job.fuzzyMask, allFullSyls);
      const float c = rawScore[i];
      float sc = c - rankWeight * std::log1p(static_cast<float>(effRank)) - mismatchPenalty(m);
      if (job.hasWholeWord && !realWord) sc -= kSyntheticSentencePenalty;
      if (const float sw = sessionWeightOf(texts[i]); sw > 0.0f) sc += kSessionBoost * sw;
      items.push_back({{job.rime[i], {}}, job.rimeIndex[i], texts[i]});
      cond.push_back(c);
      score.push_back(sc);
      isRealWord.push_back(realWord);
      isFixItem.push_back(false);
      isExtraTail.push_back(extraTail);
      itemMatch.push_back(m);
    }

    int fixItemIdx = -1;
    if (fixTextIdx >= 0 && static_cast<size_t>(fixTextIdx) < rawScore.size()) {
      const float c = rawScore[fixTextIdx];
      if (dump && dump->fix) {
        dump->fix->cond = c;
        dump->fix->scored = true;
      }
      const bool misread = guardMisread && !readings.spell(fixSimp, spellSyls, job.fuzzyMask);
      fixItemIdx = static_cast<int>(items.size());
      Item it = own(fixSimp, job.traditional, s2t);
      it.misread = misread;
      items.push_back(std::move(it));
      cond.push_back(c);
      float fixSc = c - fixPenalty - mismatchPenalty(fixMatch);
      if (const float sw = sessionWeightOf(fixSimp); sw > 0.0f) fixSc += kSessionBoost * sw;
      score.push_back(fixSc);
      isRealWord.push_back(false);
      isFixItem.push_back(true);
      isExtraTail.push_back(false);
      itemMatch.push_back(fixMatch);
    } else if (fixDupRimeIdx >= 0 && dump && dump->fix && static_cast<size_t>(fixDupRimeIdx) < rawScore.size()) {
      dump->fix->cond = rawScore[fixDupRimeIdx];
      dump->fix->scored = true;
    }

    for (const auto &[tIdx, simp, sw, m] : sessionInjected) {
      if (static_cast<size_t>(tIdx) >= rawScore.size()) continue;
      const float c = rawScore[static_cast<size_t>(tIdx)];
      Item it = own(simp, job.traditional, s2t);
      items.push_back(std::move(it));
      cond.push_back(c);
      score.push_back(c + kSessionBoost * sw - mismatchPenalty(m));
      isRealWord.push_back(false);
      isFixItem.push_back(false);
      isExtraTail.push_back(false);
      itemMatch.push_back(m);
    }

    const int beam = paths_.beam > 0 ? paths_.beam : (paths_.beam < 0 ? 0 : kBeam);
    const bool skipGen =
        beam == 0 || (paths_.maxGenSyllables > 0 && static_cast<int>(job.syllables.size()) > paths_.maxGenSyllables);
    const auto generated = skipGen ? std::vector<zh_lm::Text>{}
                                   : model.generate(context, modelLetters, beam, static_cast<int>(modelLetters.size()));
    if (revNow_ != job.rev) return {};
    for (size_t gi = 0; gi < generated.size(); gi++) {
      const auto &g = generated[gi];
      const bool dup = std::ranges::any_of(items, [&](const Item &it) { return it.simplified == g.text; });
      const Readings::MatchResult m = readings.match(g.text, rawLetters, job.fuzzyMask, allFullSyls);
      const bool misread = guardMisread && !readings.spell(g.text, spellSyls, job.fuzzyMask);
      if (dump) {
        dump->generated.push_back({static_cast<int>(gi), job.traditional ? s2t(g.text) : g.text, g.text, g.logProb, 0,
                                   m.edits, m.edits > kTypos, misread});
      }
      if (dup || m.edits > kTypos) continue;
      items.push_back(own(g.text, job.traditional, s2t));
      items.back().misread = misread;
      cond.push_back(g.logProb);
      float sc = g.logProb - genOwnPenalty - mismatchPenalty(m);
      if (job.hasWholeWord && allFullSyls && m.edits == 0 && m.cutShort == 0) sc -= kSyntheticSentencePenalty;
      if (const float sw = sessionWeightOf(g.text); sw > 0.0f) sc += kSessionBoost * sw;
      score.push_back(sc);
      isRealWord.push_back(false);
      isFixItem.push_back(false);
      isExtraTail.push_back(false);
      itemMatch.push_back(m);
    }

    std::vector<size_t> order(items.size());
    for (size_t i = 0; i < order.size(); i++) order[i] = i;
    const auto better = [&](size_t a, size_t b) { return score[a] > score[b]; };
    std::stable_sort(order.begin(), order.end(), better);
    // Partition misreadings AFTER initial sort and BEFORE selecting top kPlain so misread candidates never
    // steal kPlain slots from valid exact candidates (#779).
    const auto cleanEnd = std::ranges::stable_partition(order, [&](size_t i) { return !items[i].misread; }).begin();
    size_t cleanCount = static_cast<size_t>(cleanEnd - order.begin());
    const size_t activeCount = cleanCount > 0 ? cleanCount : order.size();
    const size_t headCount = std::min(activeCount, kPlain);
    const bool checkClones = !job.nineKey && job.syllables.size() >= 3 && activeCount > 1;

    // Batch plain() for the top kPlain clean items, any clean fix item outside top kPlain, and any
    // deferral-eligible non-word runner-ups on 3+ syllable inputs into a single tree decode (#769, #779).
    std::vector<size_t> plainIdx;
    std::vector<std::string> best;
    auto queuePlain = [&](size_t idx) {
      if (std::ranges::find(plainIdx, idx) == plainIdx.end()) {
        plainIdx.push_back(idx);
        best.push_back(items[idx].simplified);
      }
    };
    for (size_t j = 0; j < headCount; j++) queuePlain(order[j]);
    bool fixExtraPlain = false;
    if (fixItemIdx >= 0 && !items[fixItemIdx].misread) {
      const bool inHead = std::ranges::find(plainIdx, static_cast<size_t>(fixItemIdx)) != plainIdx.end();
      if (!inHead) {
        queuePlain(static_cast<size_t>(fixItemIdx));
        fixExtraPlain = true;
      }
    }
    for (size_t j = headCount; j < activeCount; j++) {
      if (checkClones || isRealWord[order[j]]) queuePlain(order[j]);
    }
    if (revNow_ != job.rev) return {};
    const std::vector<float> plain = best.empty() ? std::vector<float>{} : model.plain(context, best);
    if (revNow_ != job.rev) return {};
    std::vector<bool> hasPlain(items.size(), false);
    std::vector<bool> appliedPlain(items.size(), false);
    std::vector<float> plainScore(items.size(), 0.0f);
    const auto plainWeightFor = [&](size_t idx) {
      return (items[idx].rime < 0 && !isFixItem[idx]) ? kOwnPlainWeight : kPlainWeight;
    };
    const auto combinedScore = [&](size_t idx) {
      return score[idx] + ((!appliedPlain[idx] && hasPlain[idx]) ? plainWeightFor(idx) * plainScore[idx] : 0.0f);
    };
    for (size_t j = 0; j < plain.size(); j++) {
      const size_t idx = plainIdx[j];
      const bool applyPlain = j < headCount || (fixExtraPlain && static_cast<int>(idx) == fixItemIdx);
      if (applyPlain) {
        score[idx] += plainWeightFor(idx) * plain[j];
        appliedPlain[idx] = true;
      }
      if (!std::isfinite(plain[j])) continue;
      if (plainCache) plainCache->emplace(items[idx].simplified, plain[j]);
      hasPlain[idx] = true;
      plainScore[idx] = plain[j];
    }
    if (dump && dump->fix && dump->fix->scored) {
      if (fixItemIdx >= 0 && hasPlain[fixItemIdx]) dump->fix->plain = plainScore[fixItemIdx];
      else if (fixDupRimeIdx >= 0 && hasPlain[fixDupRimeIdx]) dump->fix->plain = plainScore[fixDupRimeIdx];
    }

    std::stable_sort(order.begin(), order.begin() + static_cast<std::ptrdiff_t>(headCount), better);
    // For 3+ syllable tail candidates already plain()-scored by checkClones, order the tail by combined
    // cond + plain score too (leaving top kPlain untouched). Never let unvouched LM beam generations crowd
    // real full-span dictionary words (isRealWord) or all Rime candidates out of head competition: let any
    // plain-scored tail isRealWord (and the best Rime tail candidate when head has none) compete on the same
    // combinedScore scale.
    if (activeCount > headCount) {
      if (checkClones) {
        std::stable_sort(order.begin() + static_cast<std::ptrdiff_t>(headCount),
                         order.begin() + static_cast<std::ptrdiff_t>(activeCount),
                         [&](size_t a, size_t b) { return combinedScore(a) > combinedScore(b); });
      }
      for (size_t pos = headCount; pos < activeCount; ++pos) {
        const size_t rIdx = order[pos];
        if (!isRealWord[rIdx] || !hasPlain[rIdx]) continue;
        const float comb = combinedScore(rIdx);
        if (comb > score[order[headCount - 1]]) {
          score[rIdx] = comb;
          appliedPlain[rIdx] = true;
          order.erase(order.begin() + static_cast<std::ptrdiff_t>(pos));
          size_t ins = 0;
          while (ins < headCount && score[order[ins]] >= score[rIdx]) ins++;
          order.insert(order.begin() + static_cast<std::ptrdiff_t>(ins), rIdx);
        }
      }
      if (checkClones) {
        const bool headHasRime = std::any_of(
            order.begin(), order.begin() + static_cast<std::ptrdiff_t>(headCount),
            [&](size_t idx) { return items[idx].rime >= 0; });
        if (!headHasRime) {
          for (size_t pos = headCount; pos < activeCount; ++pos) {
            const size_t rIdx = order[pos];
            if (items[rIdx].rime >= 0 && hasPlain[rIdx]) {
              const float comb = combinedScore(rIdx);
              if (comb > score[order[headCount - 1]]) {
                score[rIdx] = comb;
                appliedPlain[rIdx] = true;
                order.erase(order.begin() + static_cast<std::ptrdiff_t>(pos));
                size_t ins = 0;
                while (ins < headCount && score[order[ins]] >= score[rIdx]) ins++;
                order.insert(order.begin() + static_cast<std::ptrdiff_t>(ins), rIdx);
              }
              break;
            }
          }
        }
      }
    }

    // Integrate an out-of-head clean fix candidate on the same combined score scale: promote it into head if it
    // outscores head items, keep it as pageEnd while within kFixFloor of #1, or drop it if far worse.
    if (fixItemIdx >= 0 && !items[fixItemIdx].misread && !order.empty()) {
      const size_t fIdx = static_cast<size_t>(fixItemIdx);
      const float topScore = score[order[0]];
      if (fixExtraPlain) {
        auto pos = std::ranges::find(order, fIdx);
        if (pos != order.end()) {
          if (score[fIdx] > score[order[headCount - 1]]) {
            order.erase(pos);
            size_t ins = 0;
            while (ins < headCount && score[order[ins]] >= score[fIdx]) ins++;
            order.insert(order.begin() + static_cast<std::ptrdiff_t>(ins), fIdx);
          } else if (score[fIdx] >= topScore - kFixFloor) {
            items[fIdx].pageEnd = true;
          } else {
            order.erase(pos);
            if (cleanCount > 0) --cleanCount;
          }
        }
      } else if (order[0] != fIdx && score[fIdx] < topScore - kFixFloor) {
        auto pos = std::ranges::find(order, fIdx);
        if (pos != order.end()) {
          order.erase(pos);
          if (cleanCount > 0) --cleanCount;
        }
      }
    }

    // On 3+ full-syllable inputs where an exact full-span real dictionary word exists (e.g. 诗情画意, 杨枝甘露,
    // 干个杯), prevent unvouched 0-edit LM beam generations (rime < 0, !isFixItem) from hijacking the real word
    // when the small LM gives frequent-char gibberish higher cond (e.g. 养质甘露, 湿情华意, 是清华以/一, 干戈贝)
    // unless plain() clearly shows the generation is a genuinely fluent multi-word phrase.
    if (allFullSyls && !job.nineKey && job.hasWholeWord && job.syllables.size() >= 3 && cleanCount > 0 &&
        !order.empty()) {
      const size_t nClean = std::min(cleanCount, order.size());
      size_t bestRealIdx = items.size();
      float bestRealComb = -std::numeric_limits<float>::infinity();
      float bestRealPlain = -std::numeric_limits<float>::infinity();
      for (size_t pos = 0; pos < nClean; ++pos) {
        const size_t idx = order[pos];
        if (isRealWord[idx] && !items[idx].misread && itemMatch[idx].edits == 0 && itemMatch[idx].cutShort == 0 &&
            itemMatch[idx].enabledFuzzy == 0 && itemMatch[idx].disabledFuzzy == 0) {
          const float comb = combinedScore(idx);
          if (bestRealIdx == items.size() || comb > bestRealComb) {
            bestRealIdx = idx;
            bestRealComb = comb;
          }
          if (hasPlain[idx]) bestRealPlain = std::max(bestRealPlain, plainScore[idx]);
        }
      }
      if (bestRealIdx < items.size() && hasPlain[bestRealIdx]) {
        bool adjusted = false;
        for (size_t pos = 0; pos < nClean; ++pos) {
          const size_t idx = order[pos];
          if (items[idx].rime >= 0 || isFixItem[idx] || items[idx].misread) continue;
          if (itemMatch[idx].edits != 0 || itemMatch[idx].cutShort != 0 || itemMatch[idx].disabledFuzzy != 0) continue;
          const float chars = static_cast<float>(std::max<size_t>(codePoints(items[idx].simplified).size(), 1));
          const bool clearlyFluent =
              hasPlain[idx] && std::isfinite(bestRealPlain) &&
              (plainScore[idx] - bestRealPlain >= kRealWordGenPlainMargin) &&
              (plainScore[idx] / chars >= kRealWordGenPlainPerChar);
          if (!clearlyFluent && combinedScore(idx) >= bestRealComb) {
            if (!appliedPlain[idx] && hasPlain[idx]) {
              score[idx] = combinedScore(idx);
              appliedPlain[idx] = true;
            }
            score[idx] = bestRealComb - 0.01f * static_cast<float>(pos + 1);
            adjusted = true;
          }
        }
        if (adjusted) {
          for (size_t pos = 0; pos < nClean; ++pos) {
            const size_t idx = order[pos];
            if (!appliedPlain[idx] && hasPlain[idx]) {
              score[idx] = combinedScore(idx);
              appliedPlain[idx] = true;
            }
          }
          std::stable_sort(order.begin(), order.begin() + static_cast<std::ptrdiff_t>(nClean), better);
        }
      }
    }

    // On valid full-syllable multi-word inputs where a coherent exact phrase exists (plain/char > kEditExactPlainPerChar),
    // demote low-confidence edited or cut-short LM/fix candidates so plain() cannot let weak typo rewrites hijack
    // coherent exact phrases while still allowing genuine typo fixes to rescue garbled exact readings.
    if (allFullSyls && !guardMisread && cleanCount > 0) {
      float bestExactCond = -std::numeric_limits<float>::infinity();
      float bestExactCondPerChar = -std::numeric_limits<float>::infinity();
      float bestExactPlain = -std::numeric_limits<float>::infinity();
      float bestExactPlainPerChar = -std::numeric_limits<float>::infinity();
      for (size_t i : order) {
        if (!items[i].misread && itemMatch[i].edits == 0 && itemMatch[i].cutShort == 0 &&
            itemMatch[i].disabledFuzzy == 0) {
          bestExactCond = std::max(bestExactCond, cond[i]);
          const float chars = static_cast<float>(std::max<size_t>(codePoints(items[i].simplified).size(), 1));
          bestExactCondPerChar = std::max(bestExactCondPerChar, cond[i] / chars);
          if (hasPlain[i]) {
            bestExactPlain = std::max(bestExactPlain, plainScore[i]);
            bestExactPlainPerChar = std::max(bestExactPlainPerChar, plainScore[i] / chars);
          }
        }
      }
      if (std::isfinite(bestExactCond) &&
          (bestExactPlainPerChar > kEditExactPlainPerChar || bestExactCondPerChar > -1.2f)) {
        bool demotedAny = false;
        for (size_t i : order) {
          if (items[i].rime >= 0 || items[i].misread || isRealWord[i] || (isFixItem[i] && !job.fixSentence)) continue;
          const int realEdits = itemMatch[i].edits;
          const int edits = realEdits + itemMatch[i].cutShort;
          if (edits <= 0) continue;
          const float chars = static_cast<float>(std::max<size_t>(codePoints(items[i].simplified).size(), 1));
          const float gap = cond[i] - bestExactCond;
          const bool hasPlainBoth = hasPlain[i] && std::isfinite(bestExactPlain);
          const float plainGain = hasPlainBoth ? (plainScore[i] - bestExactPlain) : 0.0f;
          const bool lowConf =
              (realEdits <= 1 && gap < kEditCondGap &&
               ((cond[i] < kEditCondFloor && (cond[i] / chars) < kEditCondPerChar) ||
                (hasPlainBoth && plainGain < kEditWeakPlainGain))) ||
              (realEdits >= 2 && gap < kTwoEditCondGap);
          if (lowConf) {
            items[i].misread = true;
            items[i].pageEnd = false;
            demotedAny = true;
          }
        }
        if (demotedAny) {
          const auto newCleanEnd = std::ranges::stable_partition(order, [&](size_t i) { return !items[i].misread; }).begin();
          cleanCount = static_cast<size_t>(newCleanEnd - order.begin());
        }
      }
    }

    // On valid full-syllable multi-syllable inputs where an exact candidate exists:
    // - Demote disabled-fuzzy LM/fix generations right after page 1 (afterPage1=true, keeping page 1 clean of
    //   disabled-fuzzy candidates when fuzzy is off) unless the disabled-fuzzy candidate outscores the best exact
    //   reading decisively in BOTH cond and plain (rescuing genuine typos on garbled exact readings).
    // - Always demote disabled-fuzzy LM/fix runner-ups trailing an exact candidate.
    // Run BEFORE checkClones so a demoted disabled-fuzzy #1 cannot defer valid exact candidates below prefixes.
    if (allFullSyls && !guardMisread && job.syllables.size() >= 2 && cleanCount > 0 && !order.empty()) {
      size_t topExactPos = order.size();
      float bestExactCond = -std::numeric_limits<float>::infinity();
      float bestExactPlain = -std::numeric_limits<float>::infinity();
      for (size_t pos = 0; pos < order.size(); pos++) {
        const size_t idx = order[pos];
        if (!items[idx].misread && itemMatch[idx].edits == 0 && itemMatch[idx].cutShort == 0 &&
            itemMatch[idx].disabledFuzzy == 0) {
          if (topExactPos == order.size()) topExactPos = pos;
          bestExactCond = std::max(bestExactCond, cond[idx]);
          if (hasPlain[idx]) bestExactPlain = std::max(bestExactPlain, plainScore[idx]);
        }
      }
      if (topExactPos < order.size()) {
        bool demotedFuzzy = false;
        for (size_t pos = 0; pos < order.size(); pos++) {
          const size_t idx = order[pos];
          if (items[idx].rime < 0 && !items[idx].misread && itemMatch[idx].disabledFuzzy > 0) {
            const float needCond =
                job.syllables.size() >= 7 ? kDisabledFuzzyLongRescueCondGap : kDisabledFuzzyRescueCondGap;
            const float needPlain =
                job.syllables.size() >= 7 ? kDisabledFuzzyLongRescuePlainGap : kDisabledFuzzyRescuePlainGap;
            const bool rescueGarbled =
                pos < topExactPos && (cond[idx] - bestExactCond >= needCond) &&
                hasPlain[idx] && std::isfinite(bestExactPlain) &&
                (plainScore[idx] - bestExactPlain >= needPlain);
            if (!rescueGarbled) {
              items[idx].misread = true;
              items[idx].afterPage1 = true;
              items[idx].pageEnd = false;
              demotedFuzzy = true;
            }
          }
        }
        if (demotedFuzzy) {
          const auto newCleanEnd =
              std::ranges::stable_partition(order, [&](size_t i) { return !items[i].misread; }).begin();
          cleanCount = static_cast<size_t>(newCleanEnd - order.begin());
        }
      }
    }

    if (checkClones && !order.empty() && !items[order[0]].misread) {
      const size_t top = order[0];
      const float bestCond = cond[top];
      const float bestScore = combinedScore(top);
      const bool topIsWord = isRealWord[top];
      const bool topIsFuzzy = itemMatch[top].enabledFuzzy > 0;
      bool keptExactUnderFuzzy = false;
      const auto prefix2 = [](const std::string &s) -> std::string {
        const auto cps = codePoints(s);
        if (cps.size() < 3) return {};
        // First 2 UTF-8 characters
        size_t pos = 0;
        for (int c = 0; c < 2 && pos < s.size(); ++c) {
          const unsigned char u = s[pos];
          pos += u < 0x80 ? 1 : (u >> 5) == 6 ? 2 : (u >> 4) == 14 ? 3 : 4;
        }
        return s.substr(0, pos);
      };
      std::unordered_map<std::string, int> keptPrefix2;
      std::unordered_map<std::string, int> keptOwnPrefix2;
      std::unordered_map<std::string, int> keptStem;
      const auto stemExceptLast = [](const std::string &s) -> std::string {
        const auto cps = codePoints(s);
        if (cps.size() < 4) return {};
        size_t pos = s.size();
        while (pos > 0 && (static_cast<unsigned char>(s[pos - 1]) & 0xc0) == 0x80) --pos;
        if (pos > 0) --pos;
        return s.substr(0, pos);
      };
      if (const std::string p0 = prefix2(items[top].simplified); !p0.empty()) {
        keptPrefix2[p0] = 1;
        if (items[top].rime < 0 && !isFixItem[top]) keptOwnPrefix2[p0] = 1;
      }
      if (const std::string st0 = stemExceptLast(items[top].simplified); !st0.empty()) keptStem[st0] = 1;
      for (size_t k = 1; k < order.size(); k++) {
        const size_t idx = order[k];
        Item &it = items[idx];
        if (it.misread || isRealWord[idx] || !hasPlain[top] || !hasPlain[idx]) continue;
        const bool isExact =
            itemMatch[idx].edits == 0 && itemMatch[idx].cutShort == 0 && itemMatch[idx].enabledFuzzy == 0 &&
            itemMatch[idx].disabledFuzzy == 0;
        const bool isOwnGen = (it.rime < 0 && !isFixItem[idx]);
        // When a fuzzy candidate won #1 (fuzzy ON), never defer the top exact-reading sentence below prefixes
        // so exact-pinyin phrases stay reachable on page 1.
        if (topIsFuzzy && isExact && !keptExactUnderFuzzy) {
          keptExactUnderFuzzy = true;
          if (const std::string p = prefix2(it.simplified); !p.empty()) {
            ++keptPrefix2[p];
            if (isOwnGen) ++keptOwnPrefix2[p];
          }
          if (const std::string st = stemExceptLast(it.simplified); !st.empty()) ++keptStem[st];
          continue;
        }
        const float condGap = bestCond - cond[idx];
        const float plainGap = plainScore[top] - plainScore[idx];
        const float lmGap = condGap + kPlainWeight * plainGap;
        const float scoreGap = bestScore - combinedScore(idx);
        const float chars = static_cast<float>(std::max<size_t>(codePoints(it.simplified).size(), 1));
        const float plainPerChar = plainScore[idx] / chars;
        const bool deferComposed =
            ((condGap >= kSentenceCloneCondMargin && plainGap >= kSentenceClonePlainMargin &&
              lmGap >= kSentenceCloneLmMargin &&
              plainPerChar <= (it.rime == 0 ? -6.5f : kSentenceClonePlainPerChar)) &&
             (it.rime != 0 || scoreGap >= kSentenceCloneLmMargin)) ||
            (it.rime != 0 && condGap >= kSentenceCloneSecondaryCondMargin &&
             plainPerChar <= kSentenceCloneSecondaryPlainPerChar);
        const bool deferWordTop =
            topIsWord && scoreGap >= kWordTopCloneScoreMargin && plainPerChar <= kSentenceClonePlainPerChar;
        // Defer near-duplicate unvouched LM beam clones or weak fuzzy clones sharing the same leading 2-char
        // prefix or full stem (all characters except the final character) with a higher-ranked candidate when
        // their plain fluency is weak, plus clearly low-confidence own generations (plainGap >= 4.0 and
        // plainPerChar <= -5.8 trailing #1 by >= 1.0), without deferring distinct fluent runner-up words.
        const std::string p = prefix2(it.simplified);
        const std::string st = stemExceptLast(it.simplified);
        const bool deferOwnClone =
            isOwnGen && !p.empty() &&
            ((scoreGap >= 0.5f && plainGap >= 0.0f &&
              ((keptOwnPrefix2[p] >= 1 && plainPerChar <= -5.2f) ||
               (keptPrefix2[p] >= 1 && plainPerChar <= -5.6f))) ||
             (scoreGap >= 1.0f &&
              ((keptPrefix2[p] >= 1 && plainPerChar <= -6.2f) ||
               (plainGap >= 4.0f && plainPerChar <= -5.8f))) ||
             (!st.empty() && keptStem[st] >= 1 && plainPerChar <= -4.2f && plainGap >= -1.5f &&
              (chars >= 6.0f || condGap >= 1.0f)));
        const bool deferFuzzyClone =
            !isOwnGen && it.rime != 0 && itemMatch[idx].enabledFuzzy > 0 && scoreGap >= 0.5f &&
            ((!st.empty() && keptStem[st] >= 1 && plainPerChar <= -5.2f && plainGap >= 0.0f) ||
             (!p.empty() && keptPrefix2[p] >= 1 && plainGap >= 3.0f && plainPerChar <= -5.6f));
        if (deferComposed || deferWordTop || deferOwnClone || deferFuzzyClone) {
          it.deferred = true;
        } else {
          if (!p.empty()) {
            ++keptPrefix2[p];
            if (isOwnGen) ++keptOwnPrefix2[p];
          }
          if (!st.empty()) ++keptStem[st];
        }
      }
    }

    // When the misread guard is active and at least one clean exact candidate exists:
    // - Drop wrong-length LM hallucinations (e.g. 3-char 长安南 on 2-syl changan) and readings relying on a
    //   disabled fuzzy pair (e.g. 周围 on zouwei, 双向 on suanxiang, 知道 on zidao when fuzzy is off).
    // - Keep genuine same-length typo/slip corrections (e.g. xihua -> 喜欢, doushao -> 多少, zouwei -> 作为)
    //   marked misread so list() demotes them below exact candidates rather than deleting them (#779).
    std::vector<Item> out;
    for (size_t pos = 0; pos < order.size(); ++pos) {
      const size_t i = order[pos];
      // Losing Tier-3 extra-tail pulls (pulled past prefixes) are omitted from model output so list() re-emits
      // them at their natural Rime Tier-3 position behind page-1 prefixes (reachable on page 2/3) without clutter.
      if (isExtraTail[i] && pos >= kExtraTailMaxRank) continue;
      if (guardMisread && cleanCount > 0 && items[i].misread) {
        const bool wrongLength = codePoints(items[i].simplified).size() != spellSyls.size();
        const bool disabledFuzzy = itemMatch[i].disabledFuzzy > 0;
        if (wrongLength || disabledFuzzy) continue;
      }
      out.push_back(std::move(items[i]));
    }
    if (dump) {
      dump->ranked = true;
      dump->alone = alone;
      dump->word = job.word;
      dump->syllables = static_cast<int>(job.syllables.size());
      dump->letters = static_cast<int>(rawLetters.size());
      dump->pageSize = job.pageSize;
      dump->scoreCount = job.scoreCount;
      dump->beam = beam;
      dump->maxGenSyllables = paths_.maxGenSyllables;
      dump->traditional = job.traditional;
      dump->rime = job.dumpRime;
      for (auto &r : dump->rime)
        if (job.traditional) r.simplified = t2s(r.text);
      for (size_t i = 0; i < job.rimeIndex.size(); i++) {
        const int idx = job.rimeIndex[i];
        if (idx >= 0 && static_cast<size_t>(idx) < dump->rime.size()) {
          dump->rime[idx].scored = true;
          dump->rime[idx].cond = rawScore[i];
        }
      }
    }
    return out;
  }

  // Populates remaining conditional and plain scores in DUMP after rank() completes, so tune.py can
  // vary kScored, kPlain and all ranking weights without altering production ranking results.
  void finishDump(zh_lm::Model &model, const Readings &readings, const Job &job, const std::string &context,
                  const std::string &rawLetters, const std::string &modelLetters, const Converter &s2t,
                  ChineseRankDump &dump, std::unordered_map<std::string, float> &plainCache) {
    // Score additional base-engine whole-input candidates up to dumpScoreCount in safe chunks (<= 4) so
    // zh_lm's TREE_MAX is never exceeded.
    if (paths_.dumpScoreCount > job.scoreCount) {
      std::vector<size_t> extraIdx;
      for (size_t i = 0; i < dump.rime.size(); i++)
        if (dump.rime[i].whole && !dump.rime[i].scored && dump.rime[i].index < paths_.dumpScoreCount)
          extraIdx.push_back(i);
      for (size_t off = 0; off < extraIdx.size(); off += 4) {
        const size_t end = std::min(extraIdx.size(), off + 4);
        std::vector<std::string> chunk;
        chunk.reserve(end - off);
        for (size_t k = off; k < end; k++) chunk.push_back(dump.rime[extraIdx[k]].simplified);
        const auto scores = model.score(context, modelLetters, chunk);
        for (size_t k = off; k < end; k++) {
          dump.rime[extraIdx[k]].scored = true;
          dump.rime[extraIdx[k]].cond = scores[k - off];
        }
      }
    }
    // If job.fix was present but rank() didn't populate dump.fix, record its metadata & scores.
    if (!job.fix.empty() && !dump.fix) {
      const int edits = readings.edits(job.fix, rawLetters, job.fuzzyMask);
      dump.fix = {job.traditional ? s2t(job.fix) : job.fix, job.fix, edits, edits > kTypos, false, 0, 0};
      if (edits <= kTypos) {
        dump.fix->cond = model.score(context, modelLetters, {job.fix})[0];
        dump.fix->plain = model.plain(context, {job.fix})[0];
        dump.fix->scored = true;
      }
    }
    // Collect all simplified texts that still need plain() scores (reusing exact floats rank() already computed).
    std::vector<std::string> needPlain;
    const auto addNeed = [&](const std::string &s) {
      if (plainCache.find(s) == plainCache.end() &&
          std::ranges::find(needPlain, s) == needPlain.end())
        needPlain.push_back(s);
    };
    for (const auto &r : dump.rime)
      if (r.scored) addNeed(r.simplified);
    for (const auto &g : dump.generated) addNeed(g.simplified);
    if (dump.fix && dump.fix->scored) addNeed(dump.fix->simplified);
    // Score missing plain() texts in chunks of at most 3 so TREE_MAX is never exceeded.
    for (size_t off = 0; off < needPlain.size(); off += 3) {
      const size_t end = std::min(needPlain.size(), off + 3);
      std::vector<std::string> chunk(needPlain.begin() + off, needPlain.begin() + end);
      const auto scores = model.plain(context, chunk);
      for (size_t k = 0; k < chunk.size(); k++) plainCache.emplace(chunk[k], scores[k]);
    }
    for (auto &r : dump.rime)
      if (r.scored) r.plain = plainCache.at(r.simplified);
    for (auto &g : dump.generated) g.plain = plainCache.at(g.simplified);
    if (dump.fix && dump.fix->scored) dump.fix->plain = plainCache.at(dump.fix->simplified);
  }

  std::unique_ptr<Engine> rime_;
  ChineseModelPaths paths_;
  std::function<void()> ready_;
  Field field_ = Field::Text;
  Keys keys_ = Keys::Letters;
  bool learning_ = true;
  const RecentContext *recent_ = nullptr;
  std::string recentScope_;
  std::string context_;  // the field's text before the composition
  std::string commit_;

  // The engine thread's: the revision, and the list last made for it (the one the frontend shows).
  uint64_t rev_ = 0;
  uint64_t lockGen_ = 0;
  std::vector<Item> shown_;
  uint64_t shownRev_ = ~uint64_t{0};
  uint64_t shownLockGen_ = 0;
  bool modelShown_ = false;  // shown_ is the model's
  bool paging_ = false;      // page() reads shown_ as it is
  bool shownComposing_ = false;  // shown_ was made for something being typed
  std::string shownInput_;       // Rime's input shown_ was made for
  std::string shownPreedit_;     // Rime's preedit shown_ was made for (guards 9-key lock/unlock changes)
  int highlight_ = 0;        // in shown_, while it is the model's
  // When the hold that kept shown_ the last time list() ran ends
  std::optional<std::chrono::steady_clock::time_point> heldUntil_;
  uint64_t shownResult_ = 0;          // results_ when shown_ was made

  // Shared with the worker, under mutex_ (revNow_ also read in the model's steps).
  std::thread worker_;
  std::mutex mutex_;
  std::condition_variable wake_, done_;
  bool stop_ = false, loading_ = true, model_ = false, trimWanted_ = false;
  std::optional<Job> wanted_;
  std::vector<Item> result_;
  uint64_t resultRev_ = ~uint64_t{0};
  std::atomic<uint64_t> results_{0};             // lists that came, ever
  uint64_t askedRev_ = ~uint64_t{0};          // the last revision the model was asked a list for
  // Since when lists have been asked for with none come since, which holding() bounds (#711)
  std::optional<std::chrono::steady_clock::time_point> waitFrom_;
  std::atomic<uint64_t> revNow_{0};
  std::atomic<uint64_t> working_{~uint64_t{0}};
};

}  // namespace

std::unique_ptr<Engine> withChineseModel(std::unique_ptr<Engine> rime, const ChineseModelPaths &paths,
                                         std::function<void()> ready) {
  return std::make_unique<Chinese>(std::move(rime), paths, std::move(ready));
}

}  // namespace sebtype
