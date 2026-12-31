//! SebType Android JNI bridge (`libsebtype.so`): connects `NativeCore.kt` to
//! `sebtype-core`, `sebtype-pinyin`, `sebtype-wubi`, `sebtype-japanese`, and `sebtype-english`.
//!
//! One [`sebtype_core::Core`] per process, serialized under a single mutex, with zero
//! third-party crate dependencies.

pub mod jni_sys;
pub mod utf;

mod chinese;
mod client;
mod english;
mod env;
mod ime;
mod japanese;
mod lifecycle;
mod marshal;
mod state;

#[cfg(test)]
mod tests;

pub use crate::chinese::{
    Java_dev_sebb_sebtype_core_NativeCore_chineseState,
    Java_dev_sebb_sebtype_core_NativeCore_setChineseDict,
    Java_dev_sebb_sebtype_core_NativeCore_setChineseModel,
    Java_dev_sebb_sebtype_core_NativeCore_setWubiDict,
};
pub use crate::client::Java_dev_sebb_sebtype_core_NativeClient_initNativeClient;
pub use crate::english::{
    Java_dev_sebb_sebtype_core_NativeCore_setEnglishOptions,
    Java_dev_sebb_sebtype_core_NativeCore_setEnglishPaths,
};
pub use crate::ime::Java_dev_sebb_sebtype_core_NativeIme_initNativeIme;
pub use crate::japanese::{
    Java_dev_sebb_sebtype_core_NativeCore_japaneseState,
    Java_dev_sebb_sebtype_core_NativeCore_setJapaneseDict,
    Java_dev_sebb_sebtype_core_NativeCore_setJapaneseModel,
};
pub use crate::lifecycle::{
    JNI_OnLoad, Java_dev_sebb_sebtype_core_NativeCore_busy,
    Java_dev_sebb_sebtype_core_NativeCore_clear, Java_dev_sebb_sebtype_core_NativeCore_configure,
    Java_dev_sebb_sebtype_core_NativeCore_deploy, Java_dev_sebb_sebtype_core_NativeCore_flush,
    Java_dev_sebb_sebtype_core_NativeCore_flushInput, Java_dev_sebb_sebtype_core_NativeCore_forget,
    Java_dev_sebb_sebtype_core_NativeCore_forgetError,
    Java_dev_sebb_sebtype_core_NativeCore_initNativeCore,
    Java_dev_sebb_sebtype_core_NativeCore_key, Java_dev_sebb_sebtype_core_NativeCore_keyAt,
    Java_dev_sebb_sebtype_core_NativeCore_moreCandidatesWithMeta,
    Java_dev_sebb_sebtype_core_NativeCore_moveCursor,
    Java_dev_sebb_sebtype_core_NativeCore_running, Java_dev_sebb_sebtype_core_NativeCore_save,
    Java_dev_sebb_sebtype_core_NativeCore_selectCandidate,
    Java_dev_sebb_sebtype_core_NativeCore_selectLanguage,
    Java_dev_sebb_sebtype_core_NativeCore_selectSyllablePrefix,
    Java_dev_sebb_sebtype_core_NativeCore_setAlternate,
    Java_dev_sebb_sebtype_core_NativeCore_setContext,
    Java_dev_sebb_sebtype_core_NativeCore_setField, Java_dev_sebb_sebtype_core_NativeCore_setKeys,
    Java_dev_sebb_sebtype_core_NativeCore_setLayout,
    Java_dev_sebb_sebtype_core_NativeCore_setScope,
    Java_dev_sebb_sebtype_core_NativeCore_setSettings,
    Java_dev_sebb_sebtype_core_NativeCore_settings, Java_dev_sebb_sebtype_core_NativeCore_settle,
    Java_dev_sebb_sebtype_core_NativeCore_start, Java_dev_sebb_sebtype_core_NativeCore_state,
    Java_dev_sebb_sebtype_core_NativeCore_stop, Java_dev_sebb_sebtype_core_NativeCore_trimMemory,
    Java_dev_sebb_sebtype_core_NativeCore_tryTyping, Java_dev_sebb_sebtype_core_NativeCore_type,
    Java_dev_sebb_sebtype_core_NativeCore_undo,
};
