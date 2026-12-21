// SebType's tray key (Plump Candy Keycap, #855): its face colours, for the switch popup's pill's border (#476). Written by
// pc/icons/build.py from its own: change them there.
#pragma once

#include <cstdint>
#include <string_view>

namespace sebtype::keycap {

// The face colour of the tray key pc/icons/<size>/<icon>.png: its language's, grey while not ready;
// else the Picnic outline.
constexpr uint32_t base(std::string_view icon) {
  if (icon == "en") return 0x8a70d6;
  if (icon == "zh") return 0xdf6c8b;
  if (icon == "zh-a") return 0xdf6c8b;
  if (icon == "zh-caps") return 0xdf6c8b;
  if (icon == "hira") return 0xec9426;
  if (icon == "kata") return 0xec9426;
  if (icon == "ja-a") return 0xec9426;
  if (icon == "ja-caps") return 0xec9426;
  if (icon == "zh-wait") return 0x9e9691;
  if (icon == "zh-off") return 0x9e9691;
  if (icon == "hira-wait") return 0x9e9691;
  if (icon == "hira-off") return 0x9e9691;
  return 0x5b331c;
}

}  // namespace sebtype::keycap
