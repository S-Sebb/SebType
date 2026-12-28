//! TSF CLSIDs, language profile GUIDs, display attribute GUIDs, taskbar button GUID,
//! and Windows SDK COM IIDs/CLSIDs for TSF, Direct2D, DirectWrite, and WIC.

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    pub const fn from_u128(uuid: u128) -> Self {
        Self {
            data1: (uuid >> 96) as u32,
            data2: ((uuid >> 80) & 0xffff) as u16,
            data3: ((uuid >> 64) & 0xffff) as u16,
            data4: (uuid as u64).to_be_bytes(),
        }
    }
}

// --- SebType CLSIDs, language profiles, display attributes, and taskbar input-mode item ---

/// `{D4E5C593-4F73-475F-936C-0E29A6FE7A02}` — 中文 and 日本語 text service (`sebtype.dll`).
pub const K_CLSID: Guid = Guid::from_u128(0xd4e5c593_4f73_475f_936c_0e29a6fe7a02);
/// `{5F3A9C1E-2B74-4D8A-9E61-7C4B8A1D3E05}` — English zero-overhead passthrough (`sebtype-en.dll`, #846, #855).
pub const K_CLSID_EN: Guid = Guid::from_u128(0x5f3a9c1e_2b74_4d8a_9e61_7c4b8a1d3e05);

/// English (en-US), 中文 (拼音) (zh-CN), 中文 (五笔) (zh-CN), and 日本語 (ja-JP) profiles.
pub const K_PROFILE_EN: Guid = Guid::from_u128(0x9c6e4d12_7a3b_4e8f_b251_3d8c6f9e1a42);
pub const K_PROFILE_ZH: Guid = Guid::from_u128(0x8aa7ddac_a4b8_4437_9c0b_8698879ec987);
/// `{3E7F2C91-8A4B-4D16-9E5A-2C8F1B6D4A73}` — 中文 (五笔) profile under `K_LANG_ZH` (`0x0804`).
pub const K_PROFILE_WB: Guid = Guid::from_u128(0x3e7f2c91_8a4b_4d16_9e5a_2c8f1b6d4a73);
pub const K_PROFILE_JA: Guid = Guid::from_u128(0xb148fb02_c235_45d6_996c_672c783ecd48);

/// Composition display attributes: input (dotted) and target converted (bold).
pub const K_ATTR_INPUT: Guid = Guid::from_u128(0x4bcfd6dc_e2ab_4cf0_92ef_1f7b18a2eb88);
pub const K_ATTR_TARGET: Guid = Guid::from_u128(0x8d3f6ec2_5a30_4fae_b7d1_d090839d4d28);

/// `GUID_LBI_INPUTMODE`: taskbar input indicator button GUID.
pub const K_LBI_INPUT_MODE: Guid = Guid::from_u128(0x2c77a81e_41cc_4178_a3a7_5f8a987568e6);

pub const K_LANG_EN: u16 = 0x0409; // MAKELANGID(LANG_ENGLISH, SUBLANG_ENGLISH_US)
pub const K_LANG_ZH: u16 = 0x0804; // MAKELANGID(LANG_CHINESE, SUBLANG_CHINESE_SIMPLIFIED)
pub const K_LANG_JA: u16 = 0x0411; // MAKELANGID(LANG_JAPANESE, SUBLANG_JAPANESE_JAPAN)

// --- Standard COM & TSF CLSIDs / Categories / Compartments / Properties ---

pub const IID_IUNKNOWN: Guid = Guid::from_u128(0x00000000_0000_0000_c000_000000000046);
pub const IID_ICLASS_FACTORY: Guid = Guid::from_u128(0x00000001_0000_0000_c000_000000000046);

pub const CLSID_TF_INPUT_PROCESSOR_PROFILES: Guid =
    Guid::from_u128(0x33c53a50_f456_4884_b049_85fd643ecfed);
pub const CLSID_TF_CATEGORY_MGR: Guid = Guid::from_u128(0xa4b544a1_438d_4b41_9325_869523e2d6c7);

pub const GUID_TFCAT_TIP_KEYBOARD: Guid = Guid::from_u128(0x34745c63_b2f0_4784_8b67_5e12c8701a31);
pub const GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT: Guid =
    Guid::from_u128(0x13a016df_560b_46cd_947a_4c3af1e0e35d);
pub const GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT: Guid =
    Guid::from_u128(0x25504fb4_7bab_4bc1_9c69_cf81890f0ef5);
pub const GUID_TFCAT_TIPCAP_SECUREMODE: Guid =
    Guid::from_u128(0x49d2f9ce_1f5e_11d7_a6d3_00065b84435c);
pub const GUID_TFCAT_TIPCAP_UIELEMENTENABLED: Guid =
    Guid::from_u128(0x49d2f9cf_1f5e_11d7_a6d3_00065b84435c);
pub const GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT: Guid =
    Guid::from_u128(0xccf05dd7_4a87_11d7_a6e2_00065b84435c);
pub const GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER: Guid =
    Guid::from_u128(0x046b8c80_1647_40f7_9b21_b93b81aabc1b);
pub const GUID_TFCAT_TIPCAP_COMLESS: Guid = Guid::from_u128(0x364215d9_75bc_11d7_a6ef_00065b84435c);

pub const GUID_COMPARTMENT_KEYBOARD_OPENCLOSE: Guid =
    Guid::from_u128(0x58273aad_01bb_4164_95c6_755ba0b5162d);
pub const GUID_COMPARTMENT_KEYBOARD_DISABLED: Guid =
    Guid::from_u128(0x71a5b253_1951_466b_9fbc_9c8808fa84f2);
pub const GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION: Guid =
    Guid::from_u128(0xccf05dd8_4a87_11d7_a6e2_00065b84435c);
pub const GUID_PROP_ATTRIBUTE: Guid = Guid::from_u128(0x34b45670_7526_11d2_a147_00105a2799b5);
pub const GUID_PROP_INPUTSCOPE: Guid = Guid::from_u128(0x1713dd5a_68e7_4a5b_9af6_592a595c778d);

// --- TSF Interface IIDs ---

pub const IID_ITF_TEXT_INPUT_PROCESSOR: Guid =
    Guid::from_u128(0xaa80e7f7_2021_11d2_93e0_0060b067b86e);
pub const IID_ITF_TEXT_INPUT_PROCESSOR_EX: Guid =
    Guid::from_u128(0x6e4e2102_f9cd_433d_b496_303ce03a6507);
pub const IID_ITF_THREAD_MGR_EVENT_SINK: Guid =
    Guid::from_u128(0xaa80e80e_2021_11d2_93e0_0060b067b86e);
pub const IID_ITF_KEY_EVENT_SINK: Guid = Guid::from_u128(0xaa80e7f5_2021_11d2_93e0_0060b067b86e);
pub const IID_ITF_KEYSTROKE_MGR: Guid = Guid::from_u128(0xaa80e7f0_2021_11d2_93e0_0060b067b86e);
pub const IID_ITF_COMPOSITION_SINK: Guid = Guid::from_u128(0xa781718c_579a_4b15_a280_32b8577acc5e);
pub const IID_ITF_CONTEXT_COMPOSITION: Guid =
    Guid::from_u128(0xd40c8aae_ac92_4fc7_9a11_0ee0e23aa39b);
pub const IID_ITF_DISPLAY_ATTRIBUTE_PROVIDER: Guid =
    Guid::from_u128(0xfee47777_163c_4769_996a_6e9c50ad8f54);
pub const IID_ITF_DISPLAY_ATTRIBUTE_INFO: Guid =
    Guid::from_u128(0x70528852_2f26_4aea_8c96_215150578932);
pub const IID_IENUM_TF_DISPLAY_ATTRIBUTE_INFO: Guid =
    Guid::from_u128(0x7cef04d7_cb75_4e80_a7ab_5f5bc7d332de);
pub const IID_ITF_INPUT_PROCESSOR_PROFILE_ACTIVATION_SINK: Guid =
    Guid::from_u128(0x71c6e74e_0f28_11d8_a82a_00065b84435c);
pub const IID_ITF_INPUT_PROCESSOR_PROFILE_MGR: Guid =
    Guid::from_u128(0x71c6e74c_0f28_11d8_a82a_00065b84435c);
pub const IID_ITF_INPUT_PROCESSOR_PROFILES: Guid =
    Guid::from_u128(0x1f02b6c5_7842_4ee6_8a0b_9a24183a95ca);
pub const IID_ITF_COMPARTMENT_EVENT_SINK: Guid =
    Guid::from_u128(0x743abd5f_f26d_48df_8cc5_238492419b64);
pub const IID_ITF_COMPARTMENT_MGR: Guid = Guid::from_u128(0x7dcf57ac_18ad_438b_824d_979bffb74b7c);
pub const IID_ITF_INSERT_AT_SELECTION: Guid =
    Guid::from_u128(0x55ce16ba_3014_41c1_9ceb_fade1446ac6c);
pub const IID_ITF_INPUT_SCOPE: Guid = Guid::from_u128(0xfde1eaee_6924_4cdf_91e7_da38cff5559d);
pub const IID_ITF_CATEGORY_MGR: Guid = Guid::from_u128(0xc3acefb5_f69d_4905_938f_fcadcf4be830);
pub const IID_ITF_EDIT_SESSION: Guid = Guid::from_u128(0xaa80e803_2021_11d2_93e0_0060b067b86e);
pub const IID_ITF_SOURCE: Guid = Guid::from_u128(0x4ea48a35_60ae_446f_8fd6_e6a8d82459f7);
pub const IID_ITF_LANG_BAR_ITEM_MGR: Guid = Guid::from_u128(0xba468c55_9956_4fb1_a59d_52a7dd7cc6aa);
pub const IID_ITF_LANG_BAR_ITEM: Guid = Guid::from_u128(0x73540d69_edeb_4ee9_96c9_23aa30b25916);
pub const IID_ITF_LANG_BAR_ITEM_BUTTON: Guid =
    Guid::from_u128(0x28c7f1d0_de25_11d2_afdd_00105a2799b5);
pub const IID_ITF_LANG_BAR_ITEM_SINK: Guid =
    Guid::from_u128(0x57dbe1a0_de25_11d2_afdd_00105a2799b5);
pub const IID_ITF_UI_ELEMENT_MGR: Guid = Guid::from_u128(0xea1ea135_19df_11d7_a6d2_00065b84435c);
pub const IID_ITF_UI_ELEMENT: Guid = Guid::from_u128(0xea1ea137_19df_11d7_a6d2_00065b84435c);
pub const IID_ITF_CANDIDATE_LIST_UI_ELEMENT: Guid =
    Guid::from_u128(0xea1ea138_19df_11d7_a6d2_00065b84435c);

/// `{A2D8E4F1-6C3B-4B9E-8F14-7D5E9C2A3B68}` — SebType candidate list UI element GUID.
pub const K_CANDIDATE_UI_ELEMENT_GUID: Guid =
    Guid::from_u128(0xa2d8e4f1_6c3b_4b9e_8f14_7d5e9c2a3b68);

// --- Direct2D / DirectWrite / WIC GUIDs ---

pub const IID_ID2D1_FACTORY: Guid = Guid::from_u128(0x06152247_6f50_465a_9245_118bfd3b6007);
pub const IID_IDWRITE_FACTORY: Guid = Guid::from_u128(0xb859ee5a_d838_4b5b_a2e8_1adc7d93db48);
pub const CLSID_WIC_IMAGING_FACTORY: Guid = Guid::from_u128(0xcacaf262_9370_4615_a13b_9f5539da4c0a);
pub const IID_IWIC_IMAGING_FACTORY: Guid = Guid::from_u128(0xec5ec8a9_c395_4314_9c77_54d7a935ff70);
pub const GUID_WIC_PIXEL_FORMAT_32BPP_PBGRA: Guid =
    Guid::from_u128(0x6fddc324_4e03_4bfe_b185_3d77768dc910);
