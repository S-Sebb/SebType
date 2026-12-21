// SebType's tray key (Picnic Keycap, #63 / #863): its base skirt colours, for the switch popup's
// pill border (#476). Written by pc/icons/build.py from its own: change them there.
#pragma once

#include <cstdint>
#include <string_view>

namespace sebtype::keycap {

// The base skirt colour of the tray key pc/icons/<size>/<icon>.png: its language's, grey while not ready;
// else the Picnic cocoa outline.
constexpr uint32_t base(std::string_view icon) {
  if (icon == "en") return 0x8464d2;
  if (icon == "zh") return 0xda5f7e;
  if (icon == "zh-a") return 0xda5f7e;
  if (icon == "zh-caps") return 0xda5f7e;
  if (icon == "hira") return 0xe98b1a;
  if (icon == "kata") return 0xe98b1a;
  if (icon == "ja-a") return 0xe98b1a;
  if (icon == "ja-caps") return 0xe98b1a;
  if (icon == "zh-wait") return 0xa09690;
  if (icon == "zh-off") return 0xa09690;
  if (icon == "hira-wait") return 0xa09690;
  if (icon == "hira-off") return 0xa09690;
  return 0x5b331c;
}

}  // namespace sebtype::keycap
