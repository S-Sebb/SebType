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
    HostAction, InitConfigDto, SettingsSnapshotDto, SyncCheckTarget, apply_init_config,
    apply_open_page, apply_releases_page, apply_snapshot, map_ui_event, parse_msg,
    parse_sync_check,
};
#[cfg(target_os = "android")]
use rune::AppHandle;
#[cfg(target_os = "android")]
use sebtype_ui::i18n::Locale;
#[cfg(target_os = "android")]
use sebtype_ui::model::{AppMode, FormFactor, Msg, SubPage, SyncCheck, UiState};

#[cfg(target_os = "android")]
#[derive(Default)]
struct BridgeRuntime {
    handle: Option<AppHandle<UiState>>,
    pending_init: Option<InitConfigDto>,
    pending_snaps: Vec<SettingsSnapshotDto>,
    pending_open_pages: Vec<String>,
}

#[cfg(target_os = "android")]
static RUNTIME: OnceLock<Mutex<BridgeRuntime>> = OnceLock::new();
#[cfg(target_os = "android")]
static TOAST_GEN: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "android")]
fn runtime_lock() -> &'static Mutex<BridgeRuntime> {
    RUNTIME.get_or_init(|| Mutex::new(BridgeRuntime::default()))
}

#[cfg(target_os = "android")]
fn current_handle() -> Option<AppHandle<UiState>> {
    runtime_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .handle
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
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicPtr, Ordering};

    use super::*;
    use crate::jni_raw::{
        JNI_ERR, JNI_TRUE, JValue, JavaVm, Jboolean, Jclass, Jint, JniEnv, JniThreadGuard, Jstring,
        clear_if_exception, new_jstring_ref, read_jstring,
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
        // SAFETY: `vm` is the process-global `JavaVM*` cached in `JNI_OnLoad`; `JniThreadGuard`
        // detaches the thread automatically on drop if it attached it.
        let Some(guard) = (unsafe { JniThreadGuard::attach(vm) }) else {
            return;
        };
        let env = guard.env();

        // SAFETY: `env` is attached for the current thread and `cls` is a live global ref to
        // `SettingsBridge`. `c"..."` literals are static NUL-terminated C strings.
        let mid = *ON_RUST_ACTION_MID.get_or_init(|| unsafe {
            let fns = &*(*env).functions;
            let id = (fns.get_static_method_id)(
                env,
                cls,
                c"onRustAction".as_ptr(),
                c"(Ljava/lang/String;)V".as_ptr(),
            );
            clear_if_exception(env);
            id as usize
        });
        if mid == 0 {
            return;
        }
        // SAFETY: `env` is valid; `LocalRefGuard` deletes `jstr` automatically on drop.
        let Some(jstr) = (unsafe { new_jstring_ref(env, json) }) else {
            return;
        };
        // SAFETY: `mid` is the resolved `SettingsBridge.onRustAction(String)` static method ID
        // and `args` holds one valid `jstring` argument.
        unsafe {
            let fns = &*(*env).functions;
            let args = [JValue::obj(jstr.as_raw())];
            (fns.call_static_void_method_a)(env, cls, mid as *mut c_void, args.as_ptr());
            if clear_if_exception(env) {
                eprintln!("sebtype-android-settings: Java exception in onRustAction");
            }
        }
    }

    pub(crate) fn rune_android_entry() {
        let mut initial = UiState::new(FormFactor::Mobile, Locale::En);
        initial.settings_ready = false;
        let app = {
            let mut rt = runtime_lock().lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cfg) = rt.pending_init.clone() {
                apply_init_config(&mut initial, cfg);
            }
            for snap in std::mem::take(&mut rt.pending_snaps) {
                apply_snapshot(&mut initial, snap);
            }
            for page in std::mem::take(&mut rt.pending_open_pages) {
                apply_open_page(&mut initial, &page);
            }
            let app = sebtype_ui::build_app(initial, (412.0, 915.0), "dev.sebb.sebtype")
                .turn_scope(|_| {}, drain_events_and_dispatch);
            rt.handle = Some(app.handle());
            app
        };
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
    ///
    /// # Safety
    /// Standard JNI entrypoint called by ART with a valid `env`, class handle, and string handle.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeInit(
        env: *mut JniEnv,
        bridge_class: Jclass,
        config_json: Jstring,
    ) -> Jboolean {
        if !env.is_null() && !bridge_class.is_null() {
            // SAFETY: `env` and `bridge_class` are valid JNI handles for this native call.
            unsafe {
                let fns = &*(*env).functions;
                let global = (fns.new_global_ref)(env, bridge_class);
                clear_if_exception(env);
                if !global.is_null() {
                    let prev = BRIDGE_CLASS.swap(global, Ordering::AcqRel);
                    if !prev.is_null() {
                        (fns.delete_global_ref)(env, prev);
                    }
                }
            }
        }
        // SAFETY: `env` and `config_json` are provided by ART per JNI calling conventions.
        let Some(raw) = (unsafe { read_jstring(env, config_json) }) else {
            return JNI_TRUE;
        };
        if let Ok(cfg) = serde_json::from_str::<InitConfigDto>(&raw) {
            let handle = {
                let mut rt = runtime_lock().lock().unwrap_or_else(|p| p.into_inner());
                rt.pending_init = Some(cfg.clone());
                rt.handle.clone()
            };
            if let Some(handle) = handle {
                handle.update(move |st, _| apply_init_config(st, cfg));
            }
        }
        JNI_TRUE
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeClearHandle(
        _env: *mut JniEnv,
        _class: Jclass,
    ) {
        let mut rt = runtime_lock().lock().unwrap_or_else(|p| p.into_inner());
        rt.handle = None;
        rt.pending_snaps.clear();
        rt.pending_open_pages.clear();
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
        let handle = {
            let mut rt = runtime_lock().lock().unwrap_or_else(|p| p.into_inner());
            if let Some(h) = rt.handle.clone() {
                Some(h)
            } else {
                rt.pending_snaps.push(snap);
                return;
            }
        };
        if let Some(handle) = handle {
            handle.update(move |st, _| apply_snapshot(st, snap));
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
        let handle = {
            let mut rt = runtime_lock().lock().unwrap_or_else(|p| p.into_inner());
            if let Some(h) = rt.handle.clone() {
                Some(h)
            } else {
                let mut snap = SettingsSnapshotDto::default();
                snap.setup_enabled = Some(en);
                snap.setup_chosen = Some(ch);
                rt.pending_snaps.push(snap);
                return;
            }
        };
        if let Some(handle) = handle {
            handle.update(move |st, _| {
                st.setup.android_enabled = en;
                st.setup.android_chosen = ch;
            });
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
        let handle = {
            let mut rt = runtime_lock().lock().unwrap_or_else(|p| p.into_inner());
            if let Some(h) = rt.handle.clone() {
                Some(h)
            } else {
                rt.pending_open_pages.push(target);
                return;
            }
        };
        if let Some(handle) = handle {
            handle.update(move |st, _| apply_open_page(st, &target));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn Java_dev_sebb_sebtype_settings_SettingsBridge_nativeCloseImport(
        _env: *mut JniEnv,
        _class: Jclass,
    ) {
        if let Some(handle) = current_handle() {
            handle.update(|st, _| {
                st.import.importing = false;
                st.import.loading = false;
                if st.mode == AppMode::Import {
                    st.mode = AppMode::Configurator;
                }
            });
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
        check_gen: i64,
    ) {
        let target_s = unsafe { read_jstring(env, target) }.unwrap_or_default();
        let code_s = unsafe { read_jstring(env, check_code) }.unwrap_or_default();
        let check_target = SyncCheckTarget::from_wire(&target_s);
        let check = parse_sync_check(&code_s);
        let expected_gen = check_gen as u64;
        if let Some(handle) = current_handle() {
            handle.update(move |st, _| {
                st.track_credential_edits();
                match check_target {
                    SyncCheckTarget::Setup => {
                        if st.setup.sync_check_gen != expected_gen {
                            return;
                        }
                        st.setup.sync_busy = false;
                        st.setup.sync_check = check;
                        if check == SyncCheck::Connected {
                            let server = st.setup.edit_sync_server.text.clone();
                            let user = st.setup.edit_sync_user.text.trim().to_owned();
                            let password = st.setup.sync_password_string();
                            st.setup.sync_check = SyncCheck::None;
                            st.setup.edit_sync_password = sebtype_ui::rune::SecretInput::new("");
                            st.setup.android_sync_passed = true;
                            let action = HostAction::SaveLogin {
                                server,
                                user,
                                password,
                            };
                            if let Ok(json) = serde_json::to_string(&action) {
                                dispatch_action_to_kotlin(&json);
                            }
                        }
                    }
                    SyncCheckTarget::Login => {
                        if st.login_check_gen != expected_gen {
                            return;
                        }
                        st.login_check = check;
                        if check == SyncCheck::Connected {
                            let server = st.edit_login_server.text.clone();
                            let user = st.edit_login_user.text.trim().to_owned();
                            let password = st.edit_login_password.expose_secret(|p| p.to_owned());
                            st.sync_check = SyncCheck::Connected;
                            st.login_check = SyncCheck::None;
                            st.edit_login_password = sebtype_ui::rune::SecretInput::new("");
                            st.sub = SubPage::None;
                            let action = HostAction::SaveLogin {
                                server,
                                user,
                                password,
                            };
                            if let Ok(json) = serde_json::to_string(&action) {
                                dispatch_action_to_kotlin(&json);
                            }
                        }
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
