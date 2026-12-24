// SebType's tray key (Picnic Keycap, #63 / #863): its base skirt colours, for the switch popup's
// pill border (#476). Written by pc/icons/build.py from its own: change them there. Apache-2.0, SebType.

/// The base skirt colour of the tray key `pc/icons/<size>/<icon>.png`: its language's, grey while
/// not ready; else the Picnic cocoa outline.
#[rustfmt::skip]
pub fn base(icon: &str) -> u32 {
    match icon {
        "en" => 0x8464d2,
        "zh" | "zh-a" | "zh-caps" | "py" | "wb" | "wb-a" | "wb-caps" => 0xda5f7e,
        "hira" | "kata" | "ja-a" | "ja-caps" => 0xe98b1a,
        "zh-wait" | "zh-off" | "py-wait" | "py-off" | "wb-wait" | "wb-off" | "hira-wait"
        | "hira-off" => 0xa09690,
        _ => 0x5b331c,
    }
}
