//! Coarse-grained JNI entrypoints for `dev.sebb.sebtype.core.NativeClient`,
//! delegating Android sync, personal-word merge, Rime/LevelDB migration, Japanese user-dict/POS,
//! import detection, and GitHub update-release parsing to pure-Rust `sebtype-client` (#923 Phase 3A).

use std::collections::BTreeMap;
use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;

use sebtype_client::import::{
    detect_import, diff_new_other_words, format_other_words_sync_file, format_personal_words_json,
    parse_personal_words_json, PersonalWordRecord,
};
use sebtype_client::sync::Check;
use sebtype_client::sync_client::{
    android_pull, android_push, check as sync_check_client, drop_old_chinese_copies,
    format_entries, keep_own_learned_id, merge, merge_and_diff_entries, own_learned_all,
    parse_entries, stamp, stamp_and_save_entries, write_file_atomic, AndroidPullPaths, Client,
    ClientError, Entry, HttpResponse, HttpTransport, Key, RemoteFile, TransportError, WordTuple,
};
use sebtype_client::{conf, leveldb, mozc, rime, sha256, sync, update};
use serde::{Deserialize, Serialize};

use crate::env::{GlobalRef, LocalRef};
use crate::jni_sys::{
    JValue, Jboolean, JbyteArray, Jclass, Jint, Jlong, JmethodId, JniEnv, JniNativeMethod, Jobject,
    JobjectArray, Jsize, Jstring, JNI_FALSE, JNI_OK, JNI_TRUE,
};
use crate::marshal::{
    from_jbyte_array, from_jstring, jni_has_exception, to_jbyte_array, to_jstring,
    to_jstring_array, to_jstring_ref,
};

/// Process-global cached handle to `dev.sebb.sebtype.core.NativeHttpTransport.request`.
/// Resolved inside `NativeClient.initNativeClient()` on `NativeClient.<clinit>` (zero cycle with
/// `NativeCore` or `NativeIme`).
struct HttpTransportHandles {
    iface_class: Jclass,
    request_method: JmethodId,
}

// SAFETY: JNI global class ref and `jmethodID` are immutable and thread-safe process-wide.
unsafe impl Send for HttpTransportHandles {}
// SAFETY: Immutable after `OnceLock` publication.
unsafe impl Sync for HttpTransportHandles {}

static HTTP_TRANSPORT: OnceLock<HttpTransportHandles> = OnceLock::new();

fn set_http_transport_handles(env: *mut JniEnv, handles: HttpTransportHandles) {
    if let Err(extra) = HTTP_TRANSPORT.set(handles) {
        // SAFETY: `env` is valid and `extra.iface_class` is an unpublished global ref.
        unsafe {
            let fns = &*(*env).functions;
            (fns.delete_global_ref)(env, extra.iface_class);
        }
    }
}

#[inline]
const fn to_jbool(v: bool) -> Jboolean {
    if v {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// Reads a nullable Java `String` into `Option<Option<String>>`:
/// `None` => pending Java exception; `Some(None)` => Java `null`; `Some(Some(s))` => string value.
unsafe fn from_opt_jstring(env: *mut JniEnv, s: Jstring) -> Option<Option<String>> {
    if s.is_null() {
        return Some(None);
    }
    // SAFETY: Caller guarantees valid `env` and non-null `s`.
    unsafe { from_jstring(env, s).map(Some) }
}

/// Reads a nullable Java `byte[]` into `Option<Option<Vec<u8>>>`.
unsafe fn from_opt_jbyte_array(env: *mut JniEnv, arr: JbyteArray) -> Option<Option<Vec<u8>>> {
    if arr.is_null() {
        return Some(None);
    }
    // SAFETY: Caller guarantees valid `env` and non-null `arr`.
    unsafe { from_jbyte_array(env, arr).map(Some) }
}

/// Reads a Java `String[]` into `Option<Vec<String>>` with RAII local-ref cleanup on every element.
unsafe fn from_jstring_array(env: *mut JniEnv, arr: JobjectArray) -> Option<Vec<String>> {
    if arr.is_null() {
        return Some(Vec::new());
    }
    // SAFETY: Caller guarantees valid `env` and `arr`.
    unsafe {
        let fns = &*(*env).functions;
        let len = (fns.get_array_length)(env, arr);
        if jni_has_exception(env) {
            return None;
        }
        let n = len.max(0) as usize;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let raw = (fns.get_object_array_element)(env, arr, i as Jsize);
            if jni_has_exception(env) {
                if !raw.is_null() {
                    (fns.delete_local_ref)(env, raw);
                }
                return None;
            }
            let local = LocalRef::from_raw(env, raw);
            let s = match local {
                Some(ref r) => from_jstring(env, r.as_raw())?,
                None => String::new(),
            };
            drop(local);
            out.push(s);
        }
        Some(out)
    }
}

/// Allocates a `byte[]` wrapped in a [`LocalRef`] guard (for passing to Java callbacks).
unsafe fn to_jbyte_array_ref(env: *mut JniEnv, data: &[u8]) -> Option<LocalRef> {
    // SAFETY: Caller guarantees valid `env` with no pending exception.
    unsafe {
        let raw = to_jbyte_array(env, data);
        LocalRef::from_raw(env, raw)
    }
}

// ---- JNI-backed HttpTransport for Android HttpURLConnection ----

struct JniHttpTransport {
    env: *mut JniEnv,
    transport_obj: Jobject,
    request_method: JmethodId,
}

impl JniHttpTransport {
    fn new(env: *mut JniEnv, transport_obj: Jobject) -> Option<Self> {
        if transport_obj.is_null() {
            return None;
        }
        let h = HTTP_TRANSPORT.get()?;
        Some(Self {
            env,
            transport_obj,
            request_method: h.request_method,
        })
    }

    fn call_kotlin(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        max_bytes: i64,
    ) -> Result<Option<HttpResponse>, TransportError> {
        // SAFETY: `self.env` is the active thread's `JNIEnv*`, `self.transport_obj` is a valid
        // `NativeHttpTransport` local ref alive for the duration of the native call, and
        // `self.request_method` is a valid process-global `jmethodID`.
        unsafe {
            if jni_has_exception(self.env) {
                return Err(TransportError::Network("pending JNI exception".into()));
            }
            let Some(jmethod) = to_jstring_ref(self.env, method) else {
                return Err(TransportError::Network(
                    "failed to allocate method string".into(),
                ));
            };
            let Some(jpath) = to_jstring_ref(self.env, path) else {
                return Err(TransportError::Network(
                    "failed to allocate path string".into(),
                ));
            };
            let jbody = match body {
                Some(b) => match to_jbyte_array_ref(self.env, b) {
                    Some(arr) => Some(arr),
                    None => {
                        return Err(TransportError::Network(
                            "failed to allocate request body".into(),
                        ))
                    }
                },
                None => None,
            };
            let args: [JValue; 4] = [
                JValue::obj(jmethod.as_raw()),
                JValue::obj(jpath.as_raw()),
                JValue::obj(jbody.as_ref().map_or(ptr::null_mut(), LocalRef::as_raw)),
                JValue::long(max_bytes),
            ];
            let fns = &*(*self.env).functions;
            let raw_resp = (fns.call_object_method_a)(
                self.env,
                self.transport_obj,
                self.request_method,
                args.as_ptr(),
            );
            drop(jbody);
            drop(jpath);
            drop(jmethod);
            if jni_has_exception(self.env) {
                if !raw_resp.is_null() {
                    (fns.delete_local_ref)(self.env, raw_resp);
                }
                return Err(TransportError::Network(
                    "HTTP transport callback threw exception".into(),
                ));
            }
            let Some(resp_ref) = LocalRef::from_raw(self.env, raw_resp) else {
                return Err(TransportError::Network(
                    "HTTP transport returned null".into(),
                ));
            };
            let Some(bytes) = from_jbyte_array(self.env, resp_ref.as_raw()) else {
                return Err(TransportError::Network(
                    "failed to read HTTP transport response".into(),
                ));
            };
            drop(resp_ref);
            let Some(&kind) = bytes.first() else {
                return Err(TransportError::Network(
                    "empty HTTP transport response".into(),
                ));
            };
            match kind {
                0 => {
                    if bytes.len() < 3 {
                        return Err(TransportError::Network(
                            "truncated HTTP response header".into(),
                        ));
                    }
                    let status = u16::from_be_bytes([bytes[1], bytes[2]]);
                    Ok(Some(HttpResponse {
                        status,
                        body: bytes[3..].to_vec(),
                    }))
                }
                1 => Err(TransportError::Tls(
                    String::from_utf8_lossy(&bytes[1..]).into_owned(),
                )),
                2 => Err(TransportError::Network(
                    String::from_utf8_lossy(&bytes[1..]).into_owned(),
                )),
                3 => Ok(None),
                other => Err(TransportError::Network(format!(
                    "unknown transport tag {other}"
                ))),
            }
        }
    }
}

impl HttpTransport for JniHttpTransport {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<HttpResponse, TransportError> {
        match self.call_kotlin(method, path, body, -1)? {
            Some(resp) => Ok(resp),
            None => Err(TransportError::Network("unexpected size limit".into())),
        }
    }

    fn request_bounded(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        max_bytes: u64,
    ) -> Result<Option<HttpResponse>, TransportError> {
        let cap = i64::try_from(max_bytes).unwrap_or(i64::MAX);
        self.call_kotlin(method, path, body, cap)
    }
}

// ---- Binary wire helpers for sync results ----

fn encode_client_error(err: &ClientError) -> Vec<u8> {
    let mut out = Vec::new();
    match err {
        ClientError::Login => out.push(1),
        ClientError::Http(code) => {
            out.push(2);
            out.extend_from_slice(&code.to_be_bytes());
        }
        ClientError::Tls(msg) => {
            out.push(6);
            out.extend_from_slice(msg.as_bytes());
        }
        ClientError::NotSebType => out.push(4),
        ClientError::Network(msg) => {
            out.push(3);
            out.extend_from_slice(msg.as_bytes());
        }
        ClientError::Io(e) => {
            out.push(3);
            out.extend_from_slice(e.to_string().as_bytes());
        }
    }
    out
}

fn encode_status_code(res: Result<(), ClientError>) -> Jint {
    match res {
        Ok(()) => 0,
        Err(ClientError::Login) => -1,
        Err(ClientError::Http(code)) => Jint::from(code),
        Err(ClientError::Tls(_)) => -3,
        Err(ClientError::NotSebType) => -4,
        Err(ClientError::Network(_) | ClientError::Io(_)) => -2,
    }
}

fn push_len_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn unpack_named_blobs(data: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    if data.len() < 4 {
        return None;
    }
    let count = u32::from_be_bytes(data[0..4].try_into().ok()?) as usize;
    let mut pos = 4usize;
    let mut out = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let name_len = u32::from_be_bytes(data.get(pos..pos + 4)?.try_into().ok()?) as usize;
        pos += 4;
        let name_bytes = data.get(pos..pos + name_len)?;
        pos += name_len;
        let name = std::str::from_utf8(name_bytes).ok()?.to_string();
        let body_len = u32::from_be_bytes(data.get(pos..pos + 4)?.try_into().ok()?) as usize;
        pos += 4;
        let body = data.get(pos..pos + body_len)?.to_vec();
        pos += body_len;
        out.push((name, body));
    }
    Some(out)
}

// ---- Sync protocol & helpers ----

/// JNI entrypoint for `NativeClient.normalizeServer`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and string handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_normalizeServer(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(s) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let Some(url) = sync::normalize_server_https_only(&s) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring(env, &url).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.sha256Hex`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and array handles.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_sha256Hex(
    env: *mut JniEnv,
    _cls: Jclass,
    bytes: JbyteArray,
) -> Jstring {
    let Some(data) = (unsafe { from_jbyte_array(env, bytes) }) else {
        return ptr::null_mut();
    };
    let hex = sha256::sha256_bytes(&data);
    unsafe { to_jstring(env, &hex).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.syncCheck`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and transport object.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncCheck(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
) -> Jint {
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return 2; // Unreachable
    };
    let client = Client::with_transport(t);
    match sync_check_client(&client) {
        Check::Connected => 0,
        Check::LoginFailed => 1,
        Check::Unreachable => 2,
        Check::NotSebType => 3,
        Check::Tls => 4,
    }
}

/// JNI entrypoint for `NativeClient.syncListFiles`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and transport object.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncListFiles(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
) -> JbyteArray {
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return unsafe { to_jbyte_array(env, &[3]) };
    };
    let client = Client::with_transport(t);
    let out = match client.files() {
        Ok(files) => {
            let mut buf = vec![0u8];
            if let Ok(json) = serde_json::to_vec(&files) {
                buf.extend_from_slice(&json);
            }
            buf
        }
        Err(e) => encode_client_error(&e),
    };
    if unsafe { jni_has_exception(env) } {
        return ptr::null_mut();
    }
    unsafe { to_jbyte_array(env, &out) }
}

/// JNI entrypoint for `NativeClient.syncDownload`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncDownload(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
    device: Jstring,
    name: Jstring,
    max_bytes: Jlong,
) -> JbyteArray {
    let Some(dev) = (unsafe { from_jstring(env, device) }) else {
        return ptr::null_mut();
    };
    let Some(fname) = (unsafe { from_jstring(env, name) }) else {
        return ptr::null_mut();
    };
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return unsafe { to_jbyte_array(env, &[3]) };
    };
    let client = Client::with_transport(t);
    let path = format!("/v1/files/{dev}/{fname}");
    let out = if max_bytes >= 0 {
        match client.request_bounded("GET", &path, None, max_bytes as u64) {
            Ok(Some(body)) => {
                let mut buf = Vec::with_capacity(1 + body.len());
                buf.push(0);
                buf.extend_from_slice(&body);
                buf
            }
            Ok(None) => vec![5], // exceeded max_bytes
            Err(e) => encode_client_error(&e),
        }
    } else {
        match client.request("GET", &path, None) {
            Ok(body) => {
                let mut buf = Vec::with_capacity(1 + body.len());
                buf.push(0);
                buf.extend_from_slice(&body);
                buf
            }
            Err(e) => encode_client_error(&e),
        }
    };
    if unsafe { jni_has_exception(env) } {
        return ptr::null_mut();
    }
    unsafe { to_jbyte_array(env, &out) }
}

/// JNI entrypoint for `NativeClient.syncUpload`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncUpload(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
    device: Jstring,
    name: Jstring,
    body: JbyteArray,
) -> Jint {
    let Some(dev) = (unsafe { from_jstring(env, device) }) else {
        return -2;
    };
    let Some(fname) = (unsafe { from_jstring(env, name) }) else {
        return -2;
    };
    let Some(data) = (unsafe { from_jbyte_array(env, body) }) else {
        return -2;
    };
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return -2;
    };
    let client = Client::with_transport(t);
    encode_status_code(
        client
            .request("PUT", &format!("/v1/files/{dev}/{fname}"), Some(&data))
            .map(|_| ()),
    )
}

/// JNI entrypoint for `NativeClient.syncUploadCrashReport`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncUploadCrashReport(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
    name: Jstring,
    body: JbyteArray,
) -> Jint {
    let Some(fname) = (unsafe { from_jstring(env, name) }) else {
        return -2;
    };
    let Some(data) = (unsafe { from_jbyte_array(env, body) }) else {
        return -2;
    };
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return -2;
    };
    let client = Client::with_transport(t);
    encode_status_code(client.upload_crash_report(&fname, &data))
}

/// JNI entrypoint for `NativeClient.syncDeleteAll`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and transport object.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncDeleteAll(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
) -> Jint {
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return -2;
    };
    let client = Client::with_transport(t);
    encode_status_code(client.delete_all())
}

/// JNI entrypoint for `NativeClient.syncAndroidPull`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncAndroidPull(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
    user_dir: Jstring,
    ja_dir: Jstring,
    legacy_mozc_dir: Jstring,
    own_zh_sync_file: Jstring,
) -> JbyteArray {
    let Some(u_dir) = (unsafe { from_jstring(env, user_dir) }) else {
        return ptr::null_mut();
    };
    let Some(j_dir) = (unsafe { from_jstring(env, ja_dir) }) else {
        return ptr::null_mut();
    };
    let Some(m_dir) = (unsafe { from_jstring(env, legacy_mozc_dir) }) else {
        return ptr::null_mut();
    };
    let Some(zh_own) = (unsafe { from_jstring(env, own_zh_sync_file) }) else {
        return ptr::null_mut();
    };
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return unsafe { to_jbyte_array(env, &[3]) };
    };
    let client = Client::with_transport(t);
    let out = match android_pull(
        &client,
        &AndroidPullPaths {
            user_dir: Path::new(&u_dir),
            ja_dir: Path::new(&j_dir),
            legacy_mozc_dir: Path::new(&m_dir),
            own_zh_sync_file: Path::new(&zh_own),
        },
    ) {
        Ok(res) => {
            let mut buf = Vec::new();
            buf.push(0); // OK
            let flags = (u8::from(res.zh_changed))
                | (u8::from(res.wb_changed) << 1)
                | (u8::from(res.ja_changed) << 2)
                | (u8::from(res.has_own_remote) << 3)
                | (u8::from(res.has_own_wb_remote) << 4);
            buf.push(flags);
            push_len_bytes(&mut buf, res.own_id.as_bytes());
            let remote_json =
                serde_json::to_vec(&res.remote_files).unwrap_or_else(|_| b"[]".to_vec());
            push_len_bytes(&mut buf, &remote_json);
            buf.extend_from_slice(&(res.pending_dicts.len() as u32).to_be_bytes());
            for d in &res.pending_dicts {
                push_len_bytes(&mut buf, d.name.as_bytes());
                push_len_bytes(&mut buf, d.local_path.as_bytes());
                push_len_bytes(&mut buf, &d.new_bytes);
                match &d.old_bytes {
                    Some(old) => {
                        buf.push(1);
                        push_len_bytes(&mut buf, old);
                    }
                    None => buf.push(0),
                }
            }
            buf
        }
        Err(e) => encode_client_error(&e),
    };
    if unsafe { jni_has_exception(env) } {
        return ptr::null_mut();
    }
    unsafe { to_jbyte_array(env, &out) }
}

/// JNI entrypoint for `NativeClient.syncAndroidPush`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncAndroidPush(
    env: *mut JniEnv,
    _cls: Jclass,
    transport: Jobject,
    own_id: Jstring,
    remote_files_json: Jstring,
    user_dir: Jstring,
    ja_dir: Jstring,
    legacy_mozc_dir: Jstring,
    packed_dict_snapshots: JbyteArray,
) -> Jint {
    let Some(own) = (unsafe { from_jstring(env, own_id) }) else {
        return -2;
    };
    let Some(remote_json) = (unsafe { from_jstring(env, remote_files_json) }) else {
        return -2;
    };
    let Some(u_dir) = (unsafe { from_jstring(env, user_dir) }) else {
        return -2;
    };
    let Some(j_dir) = (unsafe { from_jstring(env, ja_dir) }) else {
        return -2;
    };
    let Some(m_dir) = (unsafe { from_jstring(env, legacy_mozc_dir) }) else {
        return -2;
    };
    let Some(packed) = (unsafe { from_jbyte_array(env, packed_dict_snapshots) }) else {
        return -2;
    };
    let Some(t) = JniHttpTransport::new(env, transport) else {
        return -2;
    };
    let remote: Vec<RemoteFile> = serde_json::from_str(&remote_json).unwrap_or_default();
    let blobs = unpack_named_blobs(&packed).unwrap_or_default();
    let refs: Vec<(&str, &[u8])> = blobs
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    let client = Client::with_transport(t);
    match android_push(
        &client,
        &own,
        &remote,
        Path::new(&u_dir),
        Path::new(&j_dir),
        Path::new(&m_dir),
        &refs,
    ) {
        Ok(n) => n as Jint,
        Err(ClientError::Login) => -1,
        Err(ClientError::Http(code)) => -1000 - Jint::from(code),
        Err(_) => -2,
    }
}

/// JNI entrypoint for `NativeClient.syncOwnLearnedIds`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncOwnLearnedIds(
    env: *mut JniEnv,
    _cls: Jclass,
    dirs: JobjectArray,
) -> JobjectArray {
    let Some(dir_strings) = (unsafe { from_jstring_array(env, dirs) }) else {
        return ptr::null_mut();
    };
    let paths: Vec<PathBuf> = dir_strings.into_iter().map(PathBuf::from).collect();
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let ids: Vec<String> = own_learned_all(&refs)
        .unwrap_or_default()
        .into_iter()
        .collect();
    unsafe { to_jstring_array(env, &ids) }
}

/// JNI entrypoint for `NativeClient.syncKeepOwnLearnedId`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncKeepOwnLearnedId(
    env: *mut JniEnv,
    _cls: Jclass,
    dir: Jstring,
    id: Jstring,
) -> Jboolean {
    let Some(d) = (unsafe { from_jstring(env, dir) }) else {
        return JNI_FALSE;
    };
    let Some(i) = (unsafe { from_jstring(env, id) }) else {
        return JNI_FALSE;
    };
    to_jbool(keep_own_learned_id(Path::new(&d), &i).is_ok())
}

/// JNI entrypoint for `NativeClient.syncDropOldChineseCopies`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncDropOldChineseCopies(
    env: *mut JniEnv,
    _cls: Jclass,
    own_path: Jstring,
    sync_dir: Jstring,
) -> Jboolean {
    let Some(own) = (unsafe { from_jstring(env, own_path) }) else {
        return JNI_FALSE;
    };
    let Some(sync_d) = (unsafe { from_jstring(env, sync_dir) }) else {
        return JNI_FALSE;
    };
    to_jbool(drop_old_chinese_copies(Path::new(&own), Path::new(&sync_d)).is_ok())
}

/// JNI entrypoint for `NativeClient.syncWriteFileAtomic`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_syncWriteFileAtomic(
    env: *mut JniEnv,
    _cls: Jclass,
    path: Jstring,
    bytes: JbyteArray,
) -> Jboolean {
    let Some(p) = (unsafe { from_jstring(env, path) }) else {
        return JNI_FALSE;
    };
    let Some(data) = (unsafe { from_jbyte_array(env, bytes) }) else {
        return JNI_FALSE;
    };
    to_jbool(write_file_atomic(Path::new(&p), &data).is_ok())
}

// ---- 3-way word sync (Mozc & Chinese My words) ----

#[derive(Deserialize)]
struct WordTupleDto {
    reading: String,
    word: String,
    pos: usize,
    #[serde(default)]
    comment: String,
}

fn parse_word_tuples(json: &str) -> Vec<WordTuple> {
    serde_json::from_str::<Vec<WordTupleDto>>(json)
        .unwrap_or_default()
        .into_iter()
        .map(|w| (w.reading, w.word, w.pos, w.comment))
        .collect()
}

fn entries_vec_to_map(entries: Vec<Entry>) -> BTreeMap<Key, Entry> {
    let mut map = BTreeMap::new();
    for e in entries {
        map.insert(e.key(), e);
    }
    map
}

/// JNI entrypoint for `NativeClient.wordSyncParse`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_wordSyncParse(
    env: *mut JniEnv,
    _cls: Jclass,
    bytes: JbyteArray,
) -> Jstring {
    let Some(data) = (unsafe { from_jbyte_array(env, bytes) }) else {
        return ptr::null_mut();
    };
    let entries: Vec<Entry> = parse_entries(&data).into_values().collect();
    let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.wordSyncFormat`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_wordSyncFormat(
    env: *mut JniEnv,
    _cls: Jclass,
    entries_json: Jstring,
) -> JbyteArray {
    let Some(json) = (unsafe { from_jstring(env, entries_json) }) else {
        return ptr::null_mut();
    };
    let entries: Vec<Entry> = serde_json::from_str(&json).unwrap_or_default();
    let bytes = format_entries(&entries_vec_to_map(entries));
    unsafe { to_jbyte_array(env, &bytes) }
}

/// JNI entrypoint for `NativeClient.wordSyncStamp`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_wordSyncStamp(
    env: *mut JniEnv,
    _cls: Jclass,
    own_json: Jstring,
    words_json: Jstring,
    now_ms: Jlong,
) -> Jstring {
    let Some(own_opt) = (unsafe { from_opt_jstring(env, own_json) }) else {
        return ptr::null_mut();
    };
    let Some(w_json) = (unsafe { from_jstring(env, words_json) }) else {
        return ptr::null_mut();
    };
    let own_map = own_opt.map(|j| {
        let list: Vec<Entry> = serde_json::from_str(&j).unwrap_or_default();
        entries_vec_to_map(list)
    });
    let words = parse_word_tuples(&w_json);
    let stamped: Vec<Entry> = stamp(own_map.as_ref(), Some(&words), now_ms.max(0) as u64)
        .into_values()
        .collect();
    let out = serde_json::to_string(&stamped).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

#[derive(Serialize)]
struct WordSyncMergeOut {
    own: Vec<Entry>,
    changes: Vec<Entry>,
}

/// JNI entrypoint for `NativeClient.wordSyncMerge`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_wordSyncMerge(
    env: *mut JniEnv,
    _cls: Jclass,
    own_json: Jstring,
    new_bytes: JbyteArray,
    old_bytes: JbyteArray,
) -> Jstring {
    let Some(o_json) = (unsafe { from_jstring(env, own_json) }) else {
        return ptr::null_mut();
    };
    let Some(new_b) = (unsafe { from_jbyte_array(env, new_bytes) }) else {
        return ptr::null_mut();
    };
    let Some(old_b) = (unsafe { from_opt_jbyte_array(env, old_bytes) }) else {
        return ptr::null_mut();
    };
    let mut own = entries_vec_to_map(serde_json::from_str(&o_json).unwrap_or_default());
    let changes = merge(&mut own, &new_b, old_b.as_deref());
    let out = WordSyncMergeOut {
        own: own.into_values().collect(),
        changes,
    };
    let json = serde_json::to_string(&out).unwrap_or_else(|_| r#"{"own":[],"changes":[]}"#.into());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.wordSyncStampAndSave`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_wordSyncStampAndSave(
    env: *mut JniEnv,
    _cls: Jclass,
    own_path: Jstring,
    words_json: Jstring,
    now_ms: Jlong,
) -> JbyteArray {
    let Some(path) = (unsafe { from_jstring(env, own_path) }) else {
        return ptr::null_mut();
    };
    let Some(w_opt) = (unsafe { from_opt_jstring(env, words_json) }) else {
        return ptr::null_mut();
    };
    let words = w_opt.map(|j| parse_word_tuples(&j));
    let Ok(bytes) =
        stamp_and_save_entries(Path::new(&path), words.as_deref(), now_ms.max(0) as u64)
    else {
        return ptr::null_mut();
    };
    unsafe { to_jbyte_array(env, &bytes) }
}

/// JNI entrypoint for `NativeClient.wordSyncMergeAndDiff`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_wordSyncMergeAndDiff(
    env: *mut JniEnv,
    _cls: Jclass,
    own_path: Jstring,
    have_json: Jstring,
    new_bytes: JbyteArray,
    old_bytes: JbyteArray,
    now_ms: Jlong,
) -> JbyteArray {
    let Some(path) = (unsafe { from_jstring(env, own_path) }) else {
        return ptr::null_mut();
    };
    let Some(h_opt) = (unsafe { from_opt_jstring(env, have_json) }) else {
        return ptr::null_mut();
    };
    let Some(new_b) = (unsafe { from_jbyte_array(env, new_bytes) }) else {
        return ptr::null_mut();
    };
    let Some(old_b) = (unsafe { from_opt_jbyte_array(env, old_bytes) }) else {
        return ptr::null_mut();
    };
    let have = h_opt.map(|j| parse_word_tuples(&j));
    let Ok((changes, merged_bytes)) = merge_and_diff_entries(
        Path::new(&path),
        have.as_deref(),
        &new_b,
        old_b.as_deref(),
        now_ms.max(0) as u64,
    ) else {
        return ptr::null_mut();
    };
    let changes_json = serde_json::to_vec(&changes).unwrap_or_else(|_| b"[]".to_vec());
    let mut out = Vec::with_capacity(8 + changes_json.len() + merged_bytes.len());
    push_len_bytes(&mut out, &changes_json);
    push_len_bytes(&mut out, &merged_bytes);
    unsafe { to_jbyte_array(env, &out) }
}

// ---- Personal words & import detection ----

/// JNI entrypoint for `NativeClient.personalWordsParseJson`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_personalWordsParseJson(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let Ok(words) = parse_personal_words_json(&t) else {
        return ptr::null_mut();
    };
    let out = format_personal_words_json(&words);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.personalWordsOtherFile`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_personalWordsOtherFile(
    env: *mut JniEnv,
    _cls: Jclass,
    words_json: Jstring,
) -> JbyteArray {
    let Some(j) = (unsafe { from_jstring(env, words_json) }) else {
        return ptr::null_mut();
    };
    let words: Vec<PersonalWordRecord> = parse_personal_words_json(&j).unwrap_or_default();
    let bytes = format_other_words_sync_file(&words);
    unsafe { to_jbyte_array(env, &bytes) }
}

/// JNI entrypoint for `NativeClient.personalWordsDiffNew`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_personalWordsDiffNew(
    env: *mut JniEnv,
    _cls: Jclass,
    new_bytes: JbyteArray,
    old_bytes: JbyteArray,
    own_json: Jstring,
) -> Jstring {
    let Some(new_b) = (unsafe { from_jbyte_array(env, new_bytes) }) else {
        return ptr::null_mut();
    };
    let Some(old_b) = (unsafe { from_opt_jbyte_array(env, old_bytes) }) else {
        return ptr::null_mut();
    };
    let Some(o_json) = (unsafe { from_jstring(env, own_json) }) else {
        return ptr::null_mut();
    };
    let own: Vec<PersonalWordRecord> = parse_personal_words_json(&o_json).unwrap_or_default();
    let diff = diff_new_other_words(&new_b, old_b.as_deref(), &own);
    let out = format_personal_words_json(&diff);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.detectImport`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_detectImport(
    env: *mut JniEnv,
    _cls: Jclass,
    bytes: JbyteArray,
    fallback_ja_head: Jstring,
) -> Jstring {
    let Some(data) = (unsafe { from_jbyte_array(env, bytes) }) else {
        return ptr::null_mut();
    };
    let Some(fallback) = (unsafe { from_opt_jstring(env, fallback_ja_head) }) else {
        return ptr::null_mut();
    };
    let Some(kind) = detect_import(&data, fallback.as_deref()) else {
        return ptr::null_mut();
    };
    let Ok(json) = serde_json::to_string(&kind) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

// ---- Chinese / Rime migration, LevelDB, Snappy, fuzzy, INI ----

/// JNI entrypoint for `NativeClient.rimeMigrateUserDir`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeMigrateUserDir(
    env: *mut JniEnv,
    _cls: Jclass,
    user_dir: Jstring,
    legacy_shared_dir: Jstring,
    now_sec: Jlong,
) -> Jstring {
    let Some(u_dir) = (unsafe { from_jstring(env, user_dir) }) else {
        return ptr::null_mut();
    };
    let Some(shared_opt) = (unsafe { from_opt_jstring(env, legacy_shared_dir) }) else {
        return ptr::null_mut();
    };
    let shared_path = shared_opt.as_deref().map(Path::new);
    let res = match rime::migrate_user_dir_in_place(Path::new(&u_dir), shared_path, now_sec) {
        Ok(rime::UserDirMigration::AlreadyDone) => "ALREADY_DONE".to_string(),
        Ok(rime::UserDirMigration::Migrated) => "MIGRATED".to_string(),
        Err(e) => format!("ERR:{e}"),
    };
    unsafe { to_jstring(env, &res).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeEnsureInstallationId`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeEnsureInstallationId(
    env: *mut JniEnv,
    _cls: Jclass,
    user_dir: Jstring,
) -> Jstring {
    let Some(u_dir) = (unsafe { from_jstring(env, user_dir) }) else {
        return ptr::null_mut();
    };
    let Ok(id) = rime::ensure_installation_id_strict(Path::new(&u_dir)) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring(env, &id).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeReadInstallationId`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeReadInstallationId(
    env: *mut JniEnv,
    _cls: Jclass,
    user_dir: Jstring,
) -> Jstring {
    let Some(u_dir) = (unsafe { from_jstring(env, user_dir) }) else {
        return ptr::null_mut();
    };
    let Some(id) = rime::read_installation_id_strict(Path::new(&u_dir)) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring(env, &id).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseLegacyCustomPhrases`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseLegacyCustomPhrases(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let Some(words) = rime::parse_legacy_custom_phrases(&t) else {
        return ptr::null_mut();
    };
    let json = serde_json::to_string(&words).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseMyWordsTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseMyWordsTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let words = rime::parse_my_words_tsv(&t);
    let json = serde_json::to_string(&words).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeFormatMyWords`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeFormatMyWords(
    env: *mut JniEnv,
    _cls: Jclass,
    words_json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, words_json) }) else {
        return ptr::null_mut();
    };
    let words: Vec<rime::Word> = serde_json::from_str(&j).unwrap_or_default();
    let out = rime::format_my_words_marker(&words);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseYamlColumns`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseYamlColumns(
    env: *mut JniEnv,
    _cls: Jclass,
    header_lines: JobjectArray,
) -> JobjectArray {
    let Some(lines) = (unsafe { from_jstring_array(env, header_lines) }) else {
        return ptr::null_mut();
    };
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let Some(cols) = rime::parse_yaml_columns(&refs) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring_array(env, &cols) }
}

/// JNI entrypoint for `NativeClient.rimeConvertWordList`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeConvertWordList(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let out = match rime::convert_word_list(&t) {
        Ok(tsv) => format!("OK:{tsv}"),
        Err(e) => format!("UNSUPPORTED:{e}"),
    };
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseEntry`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseEntry(
    env: *mut JniEnv,
    _cls: Jclass,
    code: Jstring,
    text: Jstring,
    meta: Jstring,
    now_sec: Jlong,
) -> Jstring {
    let Some(c) = (unsafe { from_jstring(env, code) }) else {
        return ptr::null_mut();
    };
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let Some(m) = (unsafe { from_jstring(env, meta) }) else {
        return ptr::null_mut();
    };
    let Some(entry) = rime::parse_rime_entry_at(&c, &t, &m, now_sec) else {
        return ptr::null_mut();
    };
    let Ok(json) = serde_json::to_string(&entry) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseUserdbText`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseUserdbText(
    env: *mut JniEnv,
    _cls: Jclass,
    content: Jstring,
    now_sec: Jlong,
) -> Jstring {
    let Some(c) = (unsafe { from_jstring(env, content) }) else {
        return ptr::null_mut();
    };
    let entries = rime::parse_rime_userdb_text_at(&c, now_sec);
    let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseLearnedTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseLearnedTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    content: Jstring,
) -> Jstring {
    let Some(c) = (unsafe { from_jstring(env, content) }) else {
        return ptr::null_mut();
    };
    let entries = rime::parse_learned_tsv_strict(&c);
    let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeFormatLearnedTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeFormatLearnedTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    entries_json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, entries_json) }) else {
        return ptr::null_mut();
    };
    let entries: Vec<rime::LearnedEntry> = serde_json::from_str(&j).unwrap_or_default();
    let out = rime::format_learned_tsv(&entries);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeFormatUserdbSnapshot`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeFormatUserdbSnapshot(
    env: *mut JniEnv,
    _cls: Jclass,
    entries_json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, entries_json) }) else {
        return ptr::null_mut();
    };
    let entries: Vec<rime::LearnedEntry> = serde_json::from_str(&j).unwrap_or_default();
    let out = rime::format_rime_userdb_snapshot_compat(&entries);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeMergeLearnedEntries`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeMergeLearnedEntries(
    env: *mut JniEnv,
    _cls: Jclass,
    existing_json: Jstring,
    incoming_json: Jstring,
    overwrite_existing: Jboolean,
    now_sec: Jlong,
) -> Jstring {
    let Some(ej) = (unsafe { from_jstring(env, existing_json) }) else {
        return ptr::null_mut();
    };
    let Some(ij) = (unsafe { from_jstring(env, incoming_json) }) else {
        return ptr::null_mut();
    };
    let existing: Vec<rime::LearnedEntry> = serde_json::from_str(&ej).unwrap_or_default();
    let incoming: Vec<rime::LearnedEntry> = serde_json::from_str(&ij).unwrap_or_default();
    let merged = rime::merge_learned_entries(
        &existing,
        &incoming,
        overwrite_existing != JNI_FALSE,
        now_sec,
    );
    let out = serde_json::to_string(&merged).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseWubiLearnedTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseWubiLearnedTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    content: Jstring,
) -> Jstring {
    let Some(c) = (unsafe { from_jstring(env, content) }) else {
        return ptr::null_mut();
    };
    let entries = rime::parse_wubi_learned_tsv_strict(&c);
    let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeFormatWubiLearnedTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeFormatWubiLearnedTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    entries_json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, entries_json) }) else {
        return ptr::null_mut();
    };
    let entries: Vec<rime::LearnedEntry> = serde_json::from_str(&j).unwrap_or_default();
    let out = rime::format_wubi_learned_tsv(&entries);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeNormalizePinyin`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeNormalizePinyin(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let norm = rime::normalize_pinyin(&t);
    unsafe { to_jstring(env, &norm).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeIsValidWord`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeIsValidWord(
    env: *mut JniEnv,
    _cls: Jclass,
    word: Jstring,
    pinyin: Jstring,
) -> Jboolean {
    let Some(w) = (unsafe { from_jstring(env, word) }) else {
        return JNI_FALSE;
    };
    let Some(p) = (unsafe { from_jstring(env, pinyin) }) else {
        return JNI_FALSE;
    };
    to_jbool(rime::valid_word(&w, &p))
}

/// JNI entrypoint for `NativeClient.rimeParseFuzzyNames`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseFuzzyNames(
    env: *mut JniEnv,
    _cls: Jclass,
    names: Jstring,
) -> Jint {
    let Some(n) = (unsafe { from_jstring(env, names) }) else {
        return 0;
    };
    rime::parse_fuzzy_names(&n) as Jint
}

/// JNI entrypoint for `NativeClient.rimeFormatFuzzyNames`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeFormatFuzzyNames(
    env: *mut JniEnv,
    _cls: Jclass,
    mask: Jint,
    uppercase: Jboolean,
) -> Jstring {
    let out = rime::format_fuzzy_names(mask as u32, uppercase != JNI_FALSE);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.rimeParseFuzzyFromYaml`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeParseFuzzyFromYaml(
    env: *mut JniEnv,
    _cls: Jclass,
    yaml: Jstring,
) -> Jint {
    let Some(y) = (unsafe { from_jstring(env, yaml) }) else {
        return 0;
    };
    rime::parse_fuzzy_from_rime_custom_yaml(&y) as Jint
}

/// JNI entrypoint for `NativeClient.rimeResolveMigratedFuzzy`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_rimeResolveMigratedFuzzy(
    env: *mut JniEnv,
    _cls: Jclass,
    user_dir: Jstring,
    conf_fuzzy: Jstring,
    pref_fuzzy: Jstring,
) -> Jint {
    let Some(u_dir) = (unsafe { from_jstring(env, user_dir) }) else {
        return -1;
    };
    let Some(conf_opt) = (unsafe { from_opt_jstring(env, conf_fuzzy) }) else {
        return -1;
    };
    let Some(pref) = (unsafe { from_jstring(env, pref_fuzzy) }) else {
        return -1;
    };
    match rime::resolve_migrated_fuzzy(Path::new(&u_dir), conf_opt.as_deref(), &pref) {
        Some(mask) => mask as Jint,
        None => -1,
    }
}

/// JNI entrypoint for `NativeClient.confIniValue`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_confIniValue(
    env: *mut JniEnv,
    _cls: Jclass,
    ini: Jstring,
    section: Jstring,
    key: Jstring,
) -> Jstring {
    let Some(i) = (unsafe { from_jstring(env, ini) }) else {
        return ptr::null_mut();
    };
    let Some(s) = (unsafe { from_jstring(env, section) }) else {
        return ptr::null_mut();
    };
    let Some(k) = (unsafe { from_jstring(env, key) }) else {
        return ptr::null_mut();
    };
    let Some(val) = conf::raw_value(&i, &s, &k) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring(env, val).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.leveldbReadDb`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_leveldbReadDb(
    env: *mut JniEnv,
    _cls: Jclass,
    db_dir: Jstring,
) -> Jstring {
    let Some(d) = (unsafe { from_jstring(env, db_dir) }) else {
        return ptr::null_mut();
    };
    let out = match leveldb::read_db_strict(Path::new(&d)) {
        Ok(pairs) => {
            let map: BTreeMap<String, String> = pairs
                .into_iter()
                .map(|(k, v)| {
                    (
                        String::from_utf8_lossy(&k).into_owned(),
                        String::from_utf8_lossy(&v).into_owned(),
                    )
                })
                .collect();
            format!(
                "OK:{}",
                serde_json::to_string(&map).unwrap_or_else(|_| "{}".into())
            )
        }
        Err(e) => format!("ERR:{e}"),
    };
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.leveldbSnappyUncompress`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_leveldbSnappyUncompress(
    env: *mut JniEnv,
    _cls: Jclass,
    src: JbyteArray,
) -> JbyteArray {
    let Some(data) = (unsafe { from_jbyte_array(env, src) }) else {
        return ptr::null_mut();
    };
    let Ok(out) = leveldb::snappy_decompress(&data) else {
        return ptr::null_mut();
    };
    unsafe { to_jbyte_array(env, &out) }
}

/// JNI entrypoint for `NativeClient.leveldbCrc32c`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_leveldbCrc32c(
    env: *mut JniEnv,
    _cls: Jclass,
    data: JbyteArray,
    offset: Jint,
    length: Jint,
) -> Jint {
    let Some(buf) = (unsafe { from_jbyte_array(env, data) }) else {
        return 0;
    };
    let start = offset.max(0) as usize;
    let len = length.max(0) as usize;
    let end = start.saturating_add(len).min(buf.len());
    let slice = buf.get(start..end).unwrap_or(&[]);
    leveldb::crc32c(slice) as Jint
}

/// JNI entrypoint for `NativeClient.leveldbMaskCrc`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_leveldbMaskCrc(
    _env: *mut JniEnv,
    _cls: Jclass,
    crc: Jint,
) -> Jint {
    leveldb::mask_crc(crc as u32) as Jint
}

// ---- Japanese data & POS ----

/// JNI entrypoint for `NativeClient.jaPosOf`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaPosOf(
    env: *mut JniEnv,
    _cls: Jclass,
    name: Jstring,
) -> Jint {
    let Some(n) = (unsafe { from_jstring(env, name) }) else {
        return 1;
    };
    mozc::parse_pos_type_full(&n) as Jint
}

/// JNI entrypoint for `NativeClient.jaPosName`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaPosName(
    env: *mut JniEnv,
    _cls: Jclass,
    pos: Jint,
) -> Jstring {
    let label = if pos < 0 {
        mozc::pos_name(usize::MAX)
    } else {
        mozc::pos_name(pos as usize)
    };
    unsafe { to_jstring(env, label).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaKatakanaToHiragana`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaKatakanaToHiragana(
    env: *mut JniEnv,
    _cls: Jclass,
    s: Jstring,
) -> Jstring {
    let Some(text) = (unsafe { from_jstring(env, s) }) else {
        return ptr::null_mut();
    };
    let out = mozc::katakana_to_hiragana_str(&text);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaTrimIncompleteUtf8Tail`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaTrimIncompleteUtf8Tail(
    env: *mut JniEnv,
    _cls: Jclass,
    raw: JbyteArray,
    start: Jint,
) -> Jint {
    let Some(buf) = (unsafe { from_jbyte_array(env, raw) }) else {
        return 0;
    };
    mozc::trim_incomplete_utf8_tail(&buf, start.max(0) as usize) as Jint
}

/// JNI entrypoint for `NativeClient.jaDecodeUserDictUnicode`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaDecodeUserDictUnicode(
    env: *mut JniEnv,
    _cls: Jclass,
    raw: JbyteArray,
    truncated: Jboolean,
) -> Jstring {
    let Some(buf) = (unsafe { from_jbyte_array(env, raw) }) else {
        return ptr::null_mut();
    };
    let Some(decoded) = mozc::decode_user_dict_unicode(&buf, truncated != JNI_FALSE) else {
        return ptr::null_mut();
    };
    unsafe { to_jstring(env, &decoded).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaParseCsvLine`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaParseCsvLine(
    env: *mut JniEnv,
    _cls: Jclass,
    line: Jstring,
) -> JobjectArray {
    let Some(l) = (unsafe { from_jstring(env, line) }) else {
        return ptr::null_mut();
    };
    let fields = mozc::parse_csv_line(&l);
    unsafe { to_jstring_array(env, &fields) }
}

/// JNI entrypoint for `NativeClient.jaParseUserDictText`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaParseUserDictText(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let words = mozc::parse_user_dict_text(&t);
    let json = serde_json::to_string(&words).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaFormatUserWordsTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaFormatUserWordsTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    words_json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, words_json) }) else {
        return ptr::null_mut();
    };
    let words: Vec<mozc::UserDictWord> = serde_json::from_str(&j).unwrap_or_default();
    let out = mozc::format_user_words_tsv(&words);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

#[derive(Serialize)]
struct NamedDictDto {
    name: String,
    entries: Vec<mozc::UserDictWord>,
}

/// JNI entrypoint for `NativeClient.jaParseMozcUserDictionaryDb`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaParseMozcUserDictionaryDb(
    env: *mut JniEnv,
    _cls: Jclass,
    bytes: JbyteArray,
) -> Jstring {
    let Some(data) = (unsafe { from_jbyte_array(env, bytes) }) else {
        return ptr::null_mut();
    };
    let dicts: Vec<NamedDictDto> = mozc::parse_mozc_user_dictionary_db_named(&data)
        .into_iter()
        .map(|(name, entries)| NamedDictDto { name, entries })
        .collect();
    let json = serde_json::to_string(&dicts).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaSyncUserWordsFiles`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaSyncUserWordsFiles(
    env: *mut JniEnv,
    _cls: Jclass,
    ja_dir: Jstring,
    personal_ja_words_json: Jstring,
    imported_names: JobjectArray,
    imported_texts: JobjectArray,
    starting: Jboolean,
    legacy_mozc_dir: Jstring,
) -> Jint {
    let Some(j_dir) = (unsafe { from_jstring(env, ja_dir) }) else {
        return -1;
    };
    let Some(pw_json) = (unsafe { from_jstring(env, personal_ja_words_json) }) else {
        return -1;
    };
    let Some(names) = (unsafe { from_jstring_array(env, imported_names) }) else {
        return -1;
    };
    let Some(texts) = (unsafe { from_jstring_array(env, imported_texts) }) else {
        return -1;
    };
    let Some(legacy_opt) = (unsafe { from_opt_jstring(env, legacy_mozc_dir) }) else {
        return -1;
    };
    let personal_words: Vec<mozc::UserDictWord> =
        serde_json::from_str(&pw_json).unwrap_or_default();
    let sources: Vec<(String, String)> = names.into_iter().zip(texts).collect();
    match mozc::sync_user_words_files(
        Path::new(&j_dir),
        &personal_words,
        &sources,
        starting != JNI_FALSE,
        legacy_opt.as_deref().map(Path::new),
    ) {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(_) => -1,
    }
}

/// JNI entrypoint for `NativeClient.jaParseLearnedTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaParseLearnedTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let entries = mozc::parse_ja_learned_tsv(&t);
    let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaParseMozcLearnedTxt`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaParseMozcLearnedTxt(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let entries = mozc::parse_mozc_learned_txt(&t);
    let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaFormatLearnedTsv`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaFormatLearnedTsv(
    env: *mut JniEnv,
    _cls: Jclass,
    entries_json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, entries_json) }) else {
        return ptr::null_mut();
    };
    let entries: Vec<mozc::JaLearnedEntry> = serde_json::from_str(&j).unwrap_or_default();
    let out = mozc::format_ja_learned_tsv_sorted(&entries);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaFormatMozcLearnedTxt`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaFormatMozcLearnedTxt(
    env: *mut JniEnv,
    _cls: Jclass,
    entries_json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, entries_json) }) else {
        return ptr::null_mut();
    };
    let entries: Vec<mozc::JaLearnedEntry> = serde_json::from_str(&j).unwrap_or_default();
    let out = mozc::format_mozc_learned_txt_sorted(&entries);
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaParseForgotten`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaParseForgotten(
    env: *mut JniEnv,
    _cls: Jclass,
    text: Jstring,
) -> Jstring {
    let Some(t) = (unsafe { from_jstring(env, text) }) else {
        return ptr::null_mut();
    };
    let state = mozc::parse_ja_forgotten(&t);
    let json =
        serde_json::to_string(&state).unwrap_or_else(|_| r#"{"here":0,"devices":{}}"#.into());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

/// JNI entrypoint for `NativeClient.jaReadOwnLearned`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_jaReadOwnLearned(
    env: *mut JniEnv,
    _cls: Jclass,
    ja_dir: Jstring,
    legacy_mozc_dir: Jstring,
) -> Jstring {
    let Some(j_dir) = (unsafe { from_jstring(env, ja_dir) }) else {
        return ptr::null_mut();
    };
    let Some(legacy_opt) = (unsafe { from_opt_jstring(env, legacy_mozc_dir) }) else {
        return ptr::null_mut();
    };
    let entries = mozc::read_own_ja_learned_with_fallback(
        Path::new(&j_dir),
        legacy_opt.as_deref().map(Path::new),
    )
    .unwrap_or_default();
    let json = serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

// ---- GitHub updates & release notes ----

/// JNI entrypoint for `NativeClient.updateNewerAndroid`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_updateNewerAndroid(
    env: *mut JniEnv,
    _cls: Jclass,
    version: Jstring,
    version_name: Jstring,
) -> Jboolean {
    let Some(v) = (unsafe { from_jstring(env, version) }) else {
        return JNI_FALSE;
    };
    let Some(cur) = (unsafe { from_jstring(env, version_name) }) else {
        return JNI_FALSE;
    };
    to_jbool(update::newer_android_version(&v, &cur))
}

#[derive(Serialize)]
struct AndroidReleaseDto {
    version: String,
    apk: String,
    notes: Option<String>,
}

/// JNI entrypoint for `NativeClient.updateParseAndroidRelease`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_updateParseAndroidRelease(
    env: *mut JniEnv,
    _cls: Jclass,
    json: Jstring,
    version_name: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, json) }) else {
        return ptr::null_mut();
    };
    let Some(cur) = (unsafe { from_jstring(env, version_name) }) else {
        return ptr::null_mut();
    };
    match update::parse_android_release(j.as_bytes(), &cur) {
        Ok(Some(avail)) => {
            let Some(asset) = avail.assets.into_iter().next() else {
                return ptr::null_mut();
            };
            let dto = AndroidReleaseDto {
                version: avail.version,
                apk: asset.browser_download_url,
                notes: (!avail.notes.is_empty()).then_some(avail.notes),
            };
            let out = serde_json::to_string(&dto).unwrap_or_default();
            unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
        }
        Ok(None) => ptr::null_mut(),
        Err(e) => {
            let msg = format!("ERR:{e}");
            unsafe { to_jstring(env, &msg).unwrap_or(ptr::null_mut()) }
        }
    }
}

/// JNI entrypoint for `NativeClient.updateParseNotes`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_updateParseNotes(
    env: *mut JniEnv,
    _cls: Jclass,
    markdown: Jstring,
) -> Jstring {
    let Some(md) = (unsafe { from_jstring(env, markdown) }) else {
        return ptr::null_mut();
    };
    let lines = update::parse_notes(&md);
    let json = serde_json::to_string(&lines).unwrap_or_else(|_| "[]".to_string());
    unsafe { to_jstring(env, &json).unwrap_or(ptr::null_mut()) }
}

#[derive(Serialize)]
struct ReleasesPageDto {
    raw_count: usize,
    entries: Vec<update::ReleaseEntry>,
}

/// JNI entrypoint for `NativeClient.updateParseReleasesPage`.
///
/// # Safety
/// Standard JNI entrypoint called by the JVM with valid `env` and arguments.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_updateParseReleasesPage(
    env: *mut JniEnv,
    _cls: Jclass,
    json: Jstring,
) -> Jstring {
    let Some(j) = (unsafe { from_jstring(env, json) }) else {
        return ptr::null_mut();
    };
    let out = match update::parse_releases_page(j.as_bytes()) {
        Ok((entries, raw_count)) => serde_json::to_string(&ReleasesPageDto { raw_count, entries })
            .unwrap_or_else(|_| r#"{"raw_count":0,"entries":[]}"#.into()),
        Err(e) => format!("ERR:{e}"),
    };
    unsafe { to_jstring(env, &out).unwrap_or(ptr::null_mut()) }
}

// ---- NativeClient.<clinit> DAG-ordered registration ----

/// Resolves `NativeHttpTransport.request` and registers all `NativeClient` native methods on `cls`.
/// Called exclusively from `NativeClient`'s own `<clinit>` so it can never deadlock with
/// `NativeCore.<clinit>` or `NativeIme.<clinit>`.
///
/// # Safety
/// Standard JNI entrypoint called by `NativeClient.<clinit>` with valid `env` and `cls`.
#[no_mangle]
pub unsafe extern "C" fn Java_dev_sebb_sebtype_core_NativeClient_initNativeClient(
    env: *mut JniEnv,
    cls: Jclass,
) -> Jboolean {
    // SAFETY: `env` and `cls` are valid JNI handles supplied by the JVM during `NativeClient.<clinit>`.
    to_jbool(unsafe { register_native_client_with_class(env, cls) })
}

pub(crate) unsafe fn register_native_client_with_class(env: *mut JniEnv, cls: Jclass) -> bool {
    if cls.is_null() {
        return false;
    }

    // Resolve `NativeHttpTransport.request` once (pure interface with zero `<clinit>`).
    if HTTP_TRANSPORT.get().is_none() {
        // SAFETY: `env` is a valid `JNIEnv*` with no pending exception.
        unsafe {
            let fns = &*(*env).functions;
            let raw_iface =
                (fns.find_class)(env, c"dev/sebb/sebtype/core/NativeHttpTransport".as_ptr());
            let Some(iface_local) = LocalRef::from_raw(env, raw_iface) else {
                return false;
            };
            if jni_has_exception(env) {
                return false;
            }
            let req_mid = (fns.get_method_id)(
                env,
                iface_local.as_raw(),
                c"request".as_ptr(),
                c"(Ljava/lang/String;Ljava/lang/String;[BJ)[B".as_ptr(),
            );
            if req_mid.is_null() || jni_has_exception(env) {
                return false;
            }
            let raw_global = (fns.new_global_ref)(env, iface_local.as_raw());
            drop(iface_local);
            let Some(iface_global) = GlobalRef::from_raw(env, raw_global) else {
                return false;
            };
            if jni_has_exception(env) {
                return false;
            }
            set_http_transport_handles(
                env,
                HttpTransportHandles {
                    iface_class: iface_global.into_raw(),
                    request_method: req_mid,
                },
            );
        }
    }

    let m = |name: &'static CStr, sig: &'static CStr, fp: *const c_void| JniNativeMethod {
        name: name.as_ptr(),
        signature: sig.as_ptr(),
        fn_ptr: fp,
    };

    let methods = [
        m(
            c"normalizeServer",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_normalizeServer as *const c_void,
        ),
        m(
            c"sha256Hex",
            c"([B)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_sha256Hex as *const c_void,
        ),
        m(
            c"syncCheck",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;)I",
            Java_dev_sebb_sebtype_core_NativeClient_syncCheck as *const c_void,
        ),
        m(
            c"syncListFiles",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;)[B",
            Java_dev_sebb_sebtype_core_NativeClient_syncListFiles as *const c_void,
        ),
        m(
            c"syncDownload",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;Ljava/lang/String;Ljava/lang/String;J)[B",
            Java_dev_sebb_sebtype_core_NativeClient_syncDownload as *const c_void,
        ),
        m(
            c"syncUpload",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;Ljava/lang/String;Ljava/lang/String;[B)I",
            Java_dev_sebb_sebtype_core_NativeClient_syncUpload as *const c_void,
        ),
        m(
            c"syncUploadCrashReport",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;Ljava/lang/String;[B)I",
            Java_dev_sebb_sebtype_core_NativeClient_syncUploadCrashReport as *const c_void,
        ),
        m(
            c"syncDeleteAll",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;)I",
            Java_dev_sebb_sebtype_core_NativeClient_syncDeleteAll as *const c_void,
        ),
        m(
            c"syncAndroidPull",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)[B",
            Java_dev_sebb_sebtype_core_NativeClient_syncAndroidPull as *const c_void,
        ),
        m(
            c"syncAndroidPush",
            c"(Ldev/sebb/sebtype/core/NativeHttpTransport;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;[B)I",
            Java_dev_sebb_sebtype_core_NativeClient_syncAndroidPush as *const c_void,
        ),
        m(
            c"syncOwnLearnedIds",
            c"([Ljava/lang/String;)[Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_syncOwnLearnedIds as *const c_void,
        ),
        m(
            c"syncKeepOwnLearnedId",
            c"(Ljava/lang/String;Ljava/lang/String;)Z",
            Java_dev_sebb_sebtype_core_NativeClient_syncKeepOwnLearnedId as *const c_void,
        ),
        m(
            c"syncDropOldChineseCopies",
            c"(Ljava/lang/String;Ljava/lang/String;)Z",
            Java_dev_sebb_sebtype_core_NativeClient_syncDropOldChineseCopies as *const c_void,
        ),
        m(
            c"syncWriteFileAtomic",
            c"(Ljava/lang/String;[B)Z",
            Java_dev_sebb_sebtype_core_NativeClient_syncWriteFileAtomic as *const c_void,
        ),
        m(
            c"wordSyncParse",
            c"([B)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_wordSyncParse as *const c_void,
        ),
        m(
            c"wordSyncFormat",
            c"(Ljava/lang/String;)[B",
            Java_dev_sebb_sebtype_core_NativeClient_wordSyncFormat as *const c_void,
        ),
        m(
            c"wordSyncStamp",
            c"(Ljava/lang/String;Ljava/lang/String;J)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_wordSyncStamp as *const c_void,
        ),
        m(
            c"wordSyncMerge",
            c"(Ljava/lang/String;[B[B)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_wordSyncMerge as *const c_void,
        ),
        m(
            c"wordSyncStampAndSave",
            c"(Ljava/lang/String;Ljava/lang/String;J)[B",
            Java_dev_sebb_sebtype_core_NativeClient_wordSyncStampAndSave as *const c_void,
        ),
        m(
            c"wordSyncMergeAndDiff",
            c"(Ljava/lang/String;Ljava/lang/String;[B[BJ)[B",
            Java_dev_sebb_sebtype_core_NativeClient_wordSyncMergeAndDiff as *const c_void,
        ),
        m(
            c"personalWordsParseJson",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_personalWordsParseJson as *const c_void,
        ),
        m(
            c"personalWordsOtherFile",
            c"(Ljava/lang/String;)[B",
            Java_dev_sebb_sebtype_core_NativeClient_personalWordsOtherFile as *const c_void,
        ),
        m(
            c"personalWordsDiffNew",
            c"([B[BLjava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_personalWordsDiffNew as *const c_void,
        ),
        m(
            c"detectImport",
            c"([BLjava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_detectImport as *const c_void,
        ),
        m(
            c"rimeMigrateUserDir",
            c"(Ljava/lang/String;Ljava/lang/String;J)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeMigrateUserDir as *const c_void,
        ),
        m(
            c"rimeEnsureInstallationId",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeEnsureInstallationId as *const c_void,
        ),
        m(
            c"rimeReadInstallationId",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeReadInstallationId as *const c_void,
        ),
        m(
            c"rimeParseLegacyCustomPhrases",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseLegacyCustomPhrases as *const c_void,
        ),
        m(
            c"rimeParseMyWordsTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseMyWordsTsv as *const c_void,
        ),
        m(
            c"rimeFormatMyWords",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeFormatMyWords as *const c_void,
        ),
        m(
            c"rimeParseYamlColumns",
            c"([Ljava/lang/String;)[Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseYamlColumns as *const c_void,
        ),
        m(
            c"rimeConvertWordList",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeConvertWordList as *const c_void,
        ),
        m(
            c"rimeParseEntry",
            c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;J)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseEntry as *const c_void,
        ),
        m(
            c"rimeParseUserdbText",
            c"(Ljava/lang/String;J)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseUserdbText as *const c_void,
        ),
        m(
            c"rimeParseLearnedTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseLearnedTsv as *const c_void,
        ),
        m(
            c"rimeFormatLearnedTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeFormatLearnedTsv as *const c_void,
        ),
        m(
            c"rimeFormatUserdbSnapshot",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeFormatUserdbSnapshot as *const c_void,
        ),
        m(
            c"rimeMergeLearnedEntries",
            c"(Ljava/lang/String;Ljava/lang/String;ZJ)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeMergeLearnedEntries as *const c_void,
        ),
        m(
            c"rimeParseWubiLearnedTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseWubiLearnedTsv as *const c_void,
        ),
        m(
            c"rimeFormatWubiLearnedTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeFormatWubiLearnedTsv as *const c_void,
        ),
        m(
            c"rimeNormalizePinyin",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeNormalizePinyin as *const c_void,
        ),
        m(
            c"rimeIsValidWord",
            c"(Ljava/lang/String;Ljava/lang/String;)Z",
            Java_dev_sebb_sebtype_core_NativeClient_rimeIsValidWord as *const c_void,
        ),
        m(
            c"rimeParseFuzzyNames",
            c"(Ljava/lang/String;)I",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseFuzzyNames as *const c_void,
        ),
        m(
            c"rimeFormatFuzzyNames",
            c"(IZ)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_rimeFormatFuzzyNames as *const c_void,
        ),
        m(
            c"rimeParseFuzzyFromYaml",
            c"(Ljava/lang/String;)I",
            Java_dev_sebb_sebtype_core_NativeClient_rimeParseFuzzyFromYaml as *const c_void,
        ),
        m(
            c"rimeResolveMigratedFuzzy",
            c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I",
            Java_dev_sebb_sebtype_core_NativeClient_rimeResolveMigratedFuzzy as *const c_void,
        ),
        m(
            c"confIniValue",
            c"(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_confIniValue as *const c_void,
        ),
        m(
            c"leveldbReadDb",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_leveldbReadDb as *const c_void,
        ),
        m(
            c"leveldbSnappyUncompress",
            c"([B)[B",
            Java_dev_sebb_sebtype_core_NativeClient_leveldbSnappyUncompress as *const c_void,
        ),
        m(
            c"leveldbCrc32c",
            c"([BII)I",
            Java_dev_sebb_sebtype_core_NativeClient_leveldbCrc32c as *const c_void,
        ),
        m(
            c"leveldbMaskCrc",
            c"(I)I",
            Java_dev_sebb_sebtype_core_NativeClient_leveldbMaskCrc as *const c_void,
        ),
        m(
            c"jaPosOf",
            c"(Ljava/lang/String;)I",
            Java_dev_sebb_sebtype_core_NativeClient_jaPosOf as *const c_void,
        ),
        m(
            c"jaPosName",
            c"(I)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaPosName as *const c_void,
        ),
        m(
            c"jaKatakanaToHiragana",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaKatakanaToHiragana as *const c_void,
        ),
        m(
            c"jaTrimIncompleteUtf8Tail",
            c"([BI)I",
            Java_dev_sebb_sebtype_core_NativeClient_jaTrimIncompleteUtf8Tail as *const c_void,
        ),
        m(
            c"jaDecodeUserDictUnicode",
            c"([BZ)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaDecodeUserDictUnicode as *const c_void,
        ),
        m(
            c"jaParseCsvLine",
            c"(Ljava/lang/String;)[Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaParseCsvLine as *const c_void,
        ),
        m(
            c"jaParseUserDictText",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaParseUserDictText as *const c_void,
        ),
        m(
            c"jaFormatUserWordsTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaFormatUserWordsTsv as *const c_void,
        ),
        m(
            c"jaParseMozcUserDictionaryDb",
            c"([B)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaParseMozcUserDictionaryDb as *const c_void,
        ),
        m(
            c"jaSyncUserWordsFiles",
            c"(Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;ZLjava/lang/String;)I",
            Java_dev_sebb_sebtype_core_NativeClient_jaSyncUserWordsFiles as *const c_void,
        ),
        m(
            c"jaParseLearnedTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaParseLearnedTsv as *const c_void,
        ),
        m(
            c"jaParseMozcLearnedTxt",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaParseMozcLearnedTxt as *const c_void,
        ),
        m(
            c"jaFormatLearnedTsv",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaFormatLearnedTsv as *const c_void,
        ),
        m(
            c"jaFormatMozcLearnedTxt",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaFormatMozcLearnedTxt as *const c_void,
        ),
        m(
            c"jaParseForgotten",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaParseForgotten as *const c_void,
        ),
        m(
            c"jaReadOwnLearned",
            c"(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_jaReadOwnLearned as *const c_void,
        ),
        m(
            c"updateNewerAndroid",
            c"(Ljava/lang/String;Ljava/lang/String;)Z",
            Java_dev_sebb_sebtype_core_NativeClient_updateNewerAndroid as *const c_void,
        ),
        m(
            c"updateParseAndroidRelease",
            c"(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_updateParseAndroidRelease as *const c_void,
        ),
        m(
            c"updateParseNotes",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_updateParseNotes as *const c_void,
        ),
        m(
            c"updateParseReleasesPage",
            c"(Ljava/lang/String;)Ljava/lang/String;",
            Java_dev_sebb_sebtype_core_NativeClient_updateParseReleasesPage as *const c_void,
        ),
    ];

    // SAFETY: `env` and `cls` are valid JNI handles; `methods` points to a valid array of `JniNativeMethod`.
    unsafe {
        let fns = &*(*env).functions;
        (fns.register_natives)(env, cls, methods.as_ptr(), methods.len() as Jint) == JNI_OK
            && !jni_has_exception(env)
    }
}
