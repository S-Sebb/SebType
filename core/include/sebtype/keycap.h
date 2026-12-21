// SebType's tray key (Picnic Sticker Keycap, #63 / #863): its base skirt colours, for the switch popup's
// pill border (#476). Written by pc/icons/build.py from its own: change them there.
#pragma once

#include <cstdint>
#include <string_view>

namespace sebtype::keycap {

// The base skirt colour of the tray key pc/icons/<size>/<icon>.png: its language's, grey while not ready;
// else the Picnic cocoa outline.
constexpr uint32_t base(std::string_view icon) {
  if (icon == "en") return 0x8c6fd4;
  if (icon == "zh") return 0xdf6b88;
  if (icon == "zh-a") return 0xdf6b88;
  if (icon == "zh-caps") return 0xdf6b88;
  if (icon == "hira") return 0xec9322;
  if (icon == "kata") return 0xec9322;
  if (icon == "ja-a") return 0xec9322;
  if (icon == "ja-caps") return 0xec9322;
  if (icon == "zh-wait") return 0xa99f99;
  if (icon == "zh-off") return 0xa99f99;
  if (icon == "hira-wait") return 0xa99f99;
  if (icon == "hira-off") return 0xa99f99;
  return 0x5b331c;
}

}  // namespace sebtype::keycap
