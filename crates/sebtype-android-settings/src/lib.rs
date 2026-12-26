//! Isolated Android `:settings` Rune host library (`libsebtype_settings.so`).
//!
//! Loaded ONLY inside `dev.sebb.sebtype:settings` (`SettingsActivity` and `ImportActivity`) so
//! Rune's `ANDROID_SHARED_GPU` cache, `wgpu` driver state, and `rune-logcat` thread never load
//! into the always-running `dev.sebb.sebtype` IME service process (#923 Phase 0 / Phase 3B).

pub mod jni_raw;
pub mod protocol;

#[cfg(target_os = "android")]
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};

#[cfg(target_os = "android")]
use protocol::{
    InitConfigDto, SettingsSnapshotDto, apply_init_config, apply_open_page, apply_releases_page,
    apply_snapshot, map_ui_event, parse_msg, parse_sync_check,
};
#[cfg(target_os = "android")]
use rune::AppHandle;
#[cfg(target_os = "android")]
use sebtype_ui::i18n::Locale;
#[cfg(target_os = "android")]
use sebtype_ui::model::{FormFactor, Msg, SubPage, SyncCheck, UiState};

#[cfg(target_os = "android")]
static APP_HANDLE: OnceLock<Mutex<Option<AppHandle<UiState>>>> = OnceLock::new();
#[cfg(target_os = "android")]
static PENDING_INIT: OnceLock<Mutex<Option<InitConfigDto>>> = OnceLock::new();
#[cfg(target_os = "android")]
static PENDING_SNAPS: OnceLock<Mutex<Vec<SettingsSnapshotDto>>> = OnceLock::new();
#[cfg(target_os = "android")]
static TOAST_GEN: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "android")]
fn app_handle_slot() -> &'static Mutex<Option<AppHandle<UiState>>> {
    APP_HANDLE.get_or_init(|| Mutex::new(None))
}

#[cfg(target_os = "android")]
fn pending_init_slot() -> &'static Mutex<Option<InitConfigDto>> {
    PENDING_INIT.get_or_init(|| Mutex::new(None))
}

#[cfg(target_os = "android")]
fn pending_snaps_slot() -> &'static Mutex<Vec<SettingsSnapshotDto>> {
    PENDING_SNAPS.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(target_os = "android")]
fn current_handle() -> Option<AppHandle<UiState>> {
    app_handle_slot()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// Selects the first existing, non-empty Android system CA root directory.
#[cfg(any(target_os = "android", test))]
pub(crate) fn pick_ca_cert_dir<'a>(candidates: &[&'a str]) -> Option<&'a str> {
    candidates.iter().copied().find(|dir| {
        std::fs::read_dir(dir)
            .ok()
            .and_then(|mut it| it.next())
            .is_some()
    })
}

#[cfg(target_os = "android")]
fn show_toast(handle: &AppHandle<UiState>, msg: Msg, arg: String) {
    if msg == Msg::None {
        return;
    }
    let toast_gen = TOAST_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    handle.update(move |st, _| {
        st.toast = msg;
        st.toast_arg = arg;
    });
    let h = handle.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2600));
        if TOAST_GEN.load(Ordering::SeqCst) == toast_gen {
            h.update(|st, _| {
                st.toast = Msg::None;
                st.toast_arg.clear();
            });
        }
    });
}

#[cfg(target_os = "android")]
fn drain_events_and_dispatch(state: &mut UiState) {
    state.track_credential_edits();
    let events = state.drain_events();
    for ev in events {
        if let Some(action) = map_ui_event(state, ev)
            && let Ok(json) = serde_json::to_string(&action)
        {
            android_bridge::dispatch_action_to_kotlin(&json);
        }
    }
}

#[cfg(target_os = "android")]
mod android_bridge {
    use std::ffi::{CString, c_void};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicPtr, Ordering};

    use super::*;
    use crate::jni_raw::{
        JNI_ERR, JNI_OK, JNI_TRUE, JNI_VERSION_1_6, JValue, JavaVm, Jboolean, Jclass, Jint, JniEnv,
        Jstring, clear_if_exception, new_jstring, read_jstring,
    };

    static JAVA_VM: AtomicPtr<JavaVm> = AtomicPtr::new(std::ptr::null_mut());
    static BRIDGE_CLASS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static ON_RUST_ACTION_MID: OnceLock<usize> = OnceLock::new();

    pub(crate) fn dispatch_action_to_kotlin(json: &str) {
        let vm = JAVA_VM.load(Ordering::Acquire);
        let cls = BRIDGE_CLASS.load(Ordering::Acquire);
        if vm.is_null() || cls.is_null() {
            return;
        }
        unsafe {
            let invoke = &*(*vm).functions;
            let mut env_void: *mut c_void = std::ptr::null_mut();
            let get_rc = (invoke.get_env)(vm, &mut env_void, JNI_VERSION_1_6);
            let mut attached = false;
            let env: *mut JniEnv = if get_rc == JNI_OK && !env_void.is_null() {
                env_void.cast()
            } else {
                let mut attached_env: *mut JniEnv = std::ptr::null_mut();
                if (invoke.attach_current_thread)(vm, &mut attached_env, std::ptr::null_mut())
                    != JNI_OK
                    || attached_env.is_null()
                {
                    return;
                }
                attached = true;
                attached_env
            };

            let mid = *ON_RUST_ACTION_MID.get_or_init(|| {
                let name = CString::new("onRustAction").unwrap();
                let sig = CString::new("(Ljava/lang/String;)V").unwrap();
                let fns = &*(*env).functions;
                let id = (fns.get_static_method_id)(env, cls, name.as_ptr(), sig.as_ptr());
                clear_if_exception(env);
                id as usize
            });
            if mid != 0 {
                let jstr = new_jstring(env, json);
                if !jstr.is_null() {
                    let fns = &*(*env).functions;
                    let args = [JValue::obj(jstr)];
                    (fns.call_static_void_method_a)(env, cls, mid as *mut c_void, args.as_ptr());
                    clear_if_exception(env);
                    (fns.delete_local_ref)(env, jstr);
                }
            }
            if attached {
                let _ = (invoke.detach_current_thread)(vm);
            }
        }
    }

    pub(crate) fn rune_android_entry() {
        let mut initial = UiState::new(FormFactor::Mobile, Locale::En);
        if let Some(cfg) = pending_init_slot()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            apply_init_config(&mut initial, cfg);
        }
        let queued = {
            let mut snaps = pending_snaps_slot()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *snaps)
        };
        for snap in queued {
            apply_snapshot(&mut initial, snap);
        }

        let app = sebtype_ui::build_app(initial, (412.0, 915.0), "dev.sebb.sebtype")
            .turn_scope(|_| {}, drain_events_and_dispatch);
        let handle = app.handle();
        *app_handle_slot().lock().unwrap_or_else(|p| p.into_inner()) = Some(handle);
        app.run();
    }

    /// Standard JNI entrypoint called on `System.loadLibrary("sebtype_settings")` in `:settings`.
    ///
    /// # Safety
    /// Invoked by ART with a valid non-null `JavaVM*`.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn JNI_OnLoad(vm_ptr: *mut JavaVm, _reserved: *mut c_void) -> Jint {
        if vm_ptr.is_null() {
            return JNI_ERR;
        }
        if std::env::var_os("SSL_CERT_DIR").is_none()
            && std::env::var_os("SSL_CERT_FILE").is_none()
            && let Some(dir) = pick_ca_cert_dir(&[
                "/apex/com.android.conscrypt/cacerts",
                "/system/etc/security/cacerts",
            ])
        {
            // SAFETY: Runs synchronously during `System.loadLibrary` before worker threads start.
            unsafe { std::env::set_var("SSL_CERT_DIR", dir) };
        }
        JAVA_VM.store(vm_ptr, Ordering::Release);
        // SAFETY: `vm_ptr` is the valid `JavaVM*` supplied by ART to `JNI_OnLoad`.
        unsafe { rune::__android::jni_on_load(vm_ptr.cast(), rune_android_entry) }
    }

    /// Registers `SettingsBridge` class and initial UI config before `RuneView` starts.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeInit(
        env: *mut JniEnv,
        bridge_class: Jclass,
        config_json: Jstring,
    ) -> Jboolean {
        if !env.is_null() && !bridge_class.is_null() {
            let fns = unsafe { &*(*env).functions };
            let global = unsafe { (fns.new_global_ref)(env, bridge_class) };
            unsafe { clear_if_exception(env) };
            if !global.is_null() {
                let prev = BRIDGE_CLASS.swap(global, Ordering::AcqRel);
                if !prev.is_null() {
                    unsafe { (fns.delete_global_ref)(env, prev) };
                }
            }
        }
        let Some(raw) = (unsafe { read_jstring(env, config_json) }) else {
            return JNI_TRUE;
        };
        if let Ok(cfg) = serde_json::from_str::<InitConfigDto>(&raw) {
            *pending_init_slot()
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(cfg.clone());
            if let Some(handle) = current_handle() {
                handle.update(move |st, _| apply_init_config(st, cfg));
            }
        }
        JNI_TRUE
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativePushSnapshot(
        env: *mut JniEnv,
        _class: Jclass,
        snapshot_json: Jstring,
    ) {
        let Some(raw) = (unsafe { read_jstring(env, snapshot_json) }) else {
            return;
        };
        let Ok(snap) = serde_json::from_str::<SettingsSnapshotDto>(&raw) else {
            return;
        };
        if let Some(handle) = current_handle() {
            handle.update(move |st, _| apply_snapshot(st, snap));
        } else {
            pending_snaps_slot()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(snap);
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeSetKeyboardState(
        _env: *mut JniEnv,
        _class: Jclass,
        enabled: Jboolean,
        chosen: Jboolean,
    ) {
        let en = enabled != 0;
        let ch = chosen != 0;
        if let Some(handle) = current_handle() {
            handle.update(move |st, _| {
                st.setup.android_enabled = en;
                st.setup.android_chosen = ch;
            });
        } else {
            let mut snap = SettingsSnapshotDto::default();
            snap.setup_enabled = Some(en);
            snap.setup_chosen = Some(ch);
            pending_snaps_slot()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(snap);
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeOpenPage(
        env: *mut JniEnv,
        _class: Jclass,
        page: Jstring,
    ) {
        let Some(target) = (unsafe { read_jstring(env, page) }) else {
            return;
        };
        if let Some(handle) = current_handle() {
            handle.update(move |st, _| apply_open_page(st, &target));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeDeliverLicense(
        env: *mut JniEnv,
        _class: Jclass,
        files_json: Jstring,
    ) {
        let Some(raw) = (unsafe { read_jstring(env, files_json) }) else {
            return;
        };
        let Ok(files) = serde_json::from_str::<Vec<(String, String)>>(&raw) else {
            return;
        };
        if let Some(handle) = current_handle() {
            handle.update(move |st, _| st.license_texts = files);
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeDeliverReleasesPage(
        env: *mut JniEnv,
        _class: Jclass,
        page: Jint,
        raw_json: Jstring,
        error: Jstring,
    ) {
        let raw = unsafe { read_jstring(env, raw_json) };
        let err = unsafe { read_jstring(env, error) };
        let p = page.max(1) as u32;
        if let Some(handle) = current_handle() {
            handle.update(move |st, _| {
                if let Some(e) = err
                    && !e.is_empty()
                {
                    st.releases_loading = false;
                    st.releases_error = e;
                    return;
                }
                if let Some(body) = raw {
                    if let Err(parse_err) = apply_releases_page(st, p, &body) {
                        st.releases_loading = false;
                        st.releases_error = parse_err;
                    }
                } else {
                    st.releases_loading = false;
                }
            });
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeShowToast(
        env: *mut JniEnv,
        _class: Jclass,
        msg_key: Jstring,
        arg: Jstring,
    ) {
        let Some(key) = (unsafe { read_jstring(env, msg_key) }) else {
            return;
        };
        let arg_s = unsafe { read_jstring(env, arg) }.unwrap_or_default();
        let msg = parse_msg(&key);
        if let Some(handle) = current_handle() {
            show_toast(&handle, msg, arg_s);
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeSyncCheckResult(
        env: *mut JniEnv,
        _class: Jclass,
        target: Jstring,
        check_code: Jstring,
    ) {
        let target_s = unsafe { read_jstring(env, target) }.unwrap_or_default();
        let code_s = unsafe { read_jstring(env, check_code) }.unwrap_or_default();
        let check = parse_sync_check(&code_s);
        if let Some(handle) = current_handle() {
            handle.update(move |st, _| {
                if target_s == "setup" {
                    st.setup.sync_busy = false;
                    st.setup.sync_check = check;
                    if check == SyncCheck::Connected {
                        st.setup.sync_check = SyncCheck::None;
                        st.setup.edit_sync_password = sebtype_ui::rune::SecretInput::new("");
                        st.setup.android_sync_passed = true;
                    }
                } else {
                    st.login_check = check;
                    if check == SyncCheck::Connected {
                        st.sync_check = SyncCheck::Connected;
                        st.login_check = SyncCheck::None;
                        st.edit_login_password = sebtype_ui::rune::SecretInput::new("");
                        st.sub = SubPage::None;
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pick_ca_cert_dir;

    #[test]
    fn pick_ca_cert_dir_selects_first_populated() {
        let base = std::env::temp_dir().join(format!(
            "sebtype_android_settings_ca_{}",
            std::process::id()
        ));
        let empty = base.join("empty");
        let full = base.join("full");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("ca.0"), b"pem").unwrap();

        let missing_s = base.join("missing").to_string_lossy().into_owned();
        let empty_s = empty.to_string_lossy().into_owned();
        let full_s = full.to_string_lossy().into_owned();

        assert_eq!(
            pick_ca_cert_dir(&[&missing_s, &empty_s, &full_s]),
            Some(full_s.as_str())
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
