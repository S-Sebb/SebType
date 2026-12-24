//! Win32 resource IDs shared between build-time `.res` generation and runtime
//! `LoadImageW` / `FindResourceW` lookups.

pub const IDI_ZH: u16 = 101;
pub const IDI_ZH_A: u16 = 102;
pub const IDI_ZH_CAPS: u16 = 103;
pub const IDI_HIRA: u16 = 104;
pub const IDI_KATA: u16 = 105;
pub const IDI_JA_A: u16 = 106;
pub const IDI_JA_CAPS: u16 = 107;
pub const IDI_ZH_WAIT: u16 = 108;
pub const IDI_ZH_OFF: u16 = 109;
pub const IDI_HIRA_WAIT: u16 = 110;
pub const IDI_HIRA_OFF: u16 = 111;
pub const IDI_EN: u16 = 112;
pub const IDI_WB: u16 = 113;
pub const IDI_WB_A: u16 = 114;
pub const IDI_WB_CAPS: u16 = 115;
pub const IDI_WB_WAIT: u16 = 116;
pub const IDI_WB_OFF: u16 = 117;
pub const IDI_PY: u16 = 118;
pub const IDI_PY_WAIT: u16 = 119;
pub const IDI_PY_OFF: u16 = 120;

/// SebType's pig at the start of the Picnic candidate window (#94, #162).
pub const IDR_PIG: u16 = 201;

/// SM_CXSMICON at every Windows scaling step (100 % to 400 %, #275).
pub const ICON_SIZES: &[u32] = &[16, 20, 24, 28, 32, 36, 40, 48, 56, 64];

/// Tray icons embedded in `sebtype.dll` (`(resource_id, pc/icons/<size>/<name>.png)`).
pub const SEBTYPE_ICONS: &[(u16, &str)] = &[
    (IDI_ZH, "zh"),
    (IDI_ZH_A, "zh-a"),
    (IDI_ZH_CAPS, "zh-caps"),
    (IDI_PY, "py"),
    (IDI_WB, "wb"),
    (IDI_WB_A, "wb-a"),
    (IDI_WB_CAPS, "wb-caps"),
    (IDI_HIRA, "hira"),
    (IDI_KATA, "kata"),
    (IDI_JA_A, "ja-a"),
    (IDI_JA_CAPS, "ja-caps"),
    (IDI_ZH_WAIT, "zh-wait"),
    (IDI_ZH_OFF, "zh-off"),
    (IDI_PY_WAIT, "py-wait"),
    (IDI_PY_OFF, "py-off"),
    (IDI_WB_WAIT, "wb-wait"),
    (IDI_WB_OFF, "wb-off"),
    (IDI_HIRA_WAIT, "hira-wait"),
    (IDI_HIRA_OFF, "hira-off"),
];
