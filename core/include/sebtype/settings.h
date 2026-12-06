// SebType core: the settings every platform shares, in sebtype.conf. Apache-2.0, SebType.
#pragma once

#include <sebtype/types.h>

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sebtype {

// Fuzzy pinyin pairs (symmetric runtime bitfield in Settings::fuzzyPinyin).
namespace fuzzy {
constexpr uint16_t Z_ZH = 1 << 0;
constexpr uint16_t C_CH = 1 << 1;
constexpr uint16_t S_SH = 1 << 2;
constexpr uint16_t L_N = 1 << 3;
constexpr uint16_t F_H = 1 << 4;
constexpr uint16_t R_L = 1 << 5;
constexpr uint16_t K_G = 1 << 6;
constexpr uint16_t AN_ANG = 1 << 7;
constexpr uint16_t EN_ENG = 1 << 8;
constexpr uint16_t IN_ING = 1 << 9;
constexpr uint16_t IAN_IANG = 1 << 10;
constexpr uint16_t UAN_UANG = 1 << 11;
constexpr uint16_t ALL = (1 << 12) - 1;
}  // namespace fuzzy

// 中文's input scheme: Pinyin (default) or Wubi 86 (#738).
enum class ChineseScheme { Pinyin, Wubi86 };
inline const char *chineseSchemeId(ChineseScheme scheme) {
  return scheme == ChineseScheme::Wubi86 ? "wubi86" : "pinyin";
}

// A personal dictionary's English word as Android's user dictionary holds it: its frequency (1..255, 250 for
// a word added by hand), and the shortcut that offers it, if any (#380).
struct PersonalWord {
  std::string word;
  int frequency = 250;
  std::string shortcut;
  bool operator==(const PersonalWord &) const = default;
};

struct Settings {
  // Languages that are on, in order. The first is Win+Space's home language on the PCs (#93); the phone's
  // 🌐 goes through them in this order.
  std::vector<Lang> languages{Lang::English, Lang::Chinese, Lang::Japanese};
  // 中文's options. Unset leaves the engine's own (the PCs still keep them in Rime's files).
  std::optional<bool> traditional, fullWidthPunctuation, emoji;
  // 中文's fuzzy pinyin pairs (bitfield of fuzzy::*), applied at runtime with zero redeploy.
  uint16_t fuzzyPinyin = 0;
  // 中文's input scheme: Pinyin (default) or Wubi 86 (#738).
  ChineseScheme chineseScheme = ChineseScheme::Pinyin;
  // 日本語's: a space is always half-width (unset: Mozc's, full-width in kana).
  std::optional<bool> halfWidthSpace;
  // 中文's pinyin in a row at the top of the PCs' candidate window (#447), as Weasel drew it; off, it is in the
  // app's text, as 日本語's kana are.
  bool pinyinRow = true;
  // Candidates per page (default 6 on PC).
  int pageSize = 6;
  // Learning from what is typed, in every language.
  bool learning = true;
  // Leaving a language types in what is typed, as focus moving away does (the PCs' Win+Space, #301), or
  // drops it (the phone's 🌐, the user's choice of 2026-11-15). A platform's, so not in the file.
  bool commitOnSwitch = true;
  // English's options on the phone (its own settings, so not in the file either): a space may correct the
  // word typed; two spaces in a row type ". "; the personal dictionary's English words.
  bool autocorrect = true;
  bool doubleSpacePeriod = false;
  std::vector<PersonalWord> englishWords;

  static Settings parse(std::string_view ini);
  std::string serialize() const;
};

}  // namespace sebtype
