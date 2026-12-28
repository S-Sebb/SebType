//! A private standalone `sebtype-im` daemon on the session D-Bus, shared by Linux test/perf tools.

use std::env;
use std::fs::File;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};
use zbus::MatchRule;

pub const CTRL_BUS: &str = "dev.sebb.SebType";
pub const CTRL_PATH: &str = "/dev/sebb/SebType";
pub const CTRL_IFACE: &str = "dev.sebb.SebType.Control1";

pub const IBUS_BUS: &str = "org.freedesktop.portal.IBus";
pub const IBUS_PORTAL_PATH: &str = "/org/freedesktop/IBus";
pub const IBUS_PORTAL_IFACE: &str = "org.freedesktop.IBus.Portal";
pub const IBUS_IC_IFACE: &str = "org.freedesktop.IBus.InputContext";

pub const IBUS_RELEASE_MASK: u32 = 1 << 30;
pub const IBUS_SUPER_MASK: u32 = 1 << 26;
/// IBus capabilities: PREEDIT (1<<0) | AUX (1<<1) | LOOKUP (1<<2) | FOCUS (1<<3)
pub const DEFAULT_CAP: u32 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);

pub fn char_to_keysym(ch: char) -> u32 {
    match ch {
        ' ' => 0x20,
        '\n' => 0xFF0D,
        '\x1b' => 0xFF1B,
        '\t' => 0xFF09,
        c => c as u32,
    }
}

pub fn name_has_owner(conn: &Connection, name: &str) -> bool {
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &(name,),
    )
    .ok()
    .and_then(|m| m.body().deserialize::<bool>().ok())
    .unwrap_or(false)
}

pub fn control_state(conn: &Connection) -> Result<(String, bool, bool, String), String> {
    let reply = conn
        .call_method(Some(CTRL_BUS), CTRL_PATH, Some(CTRL_IFACE), "State", &())
        .map_err(|e| e.to_string())?;
    reply
        .body()
        .deserialize::<(String, bool, bool, String)>()
        .map_err(|e| e.to_string())
}

pub fn control_set_language(conn: &Connection, lang: &str) -> Result<(), String> {
    conn.call_method(
        Some(CTRL_BUS),
        CTRL_PATH,
        Some(CTRL_IFACE),
        "SetLanguage",
        &(lang,),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn control_save(conn: &Connection) -> Result<(), String> {
    conn.call_method(Some(CTRL_BUS), CTRL_PATH, Some(CTRL_IFACE), "Save", &())
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn control_forget(conn: &Connection, lang: &str) -> Result<String, zbus::Error> {
    let reply = conn.call_method(
        Some(CTRL_BUS),
        CTRL_PATH,
        Some(CTRL_IFACE),
        "Forget",
        &(lang,),
    )?;
    reply.body().deserialize::<String>()
}

pub fn control_debug_info(conn: &Connection) -> Result<String, String> {
    let reply = conn
        .call_method(
            Some(CTRL_BUS),
            CTRL_PATH,
            Some(CTRL_IFACE),
            "DebugInfo",
            &(),
        )
        .map_err(|e| e.to_string())?;
    reply
        .body()
        .deserialize::<String>()
        .map_err(|e| e.to_string())
}

pub fn control_quit(conn: &Connection) -> Result<(), String> {
    conn.call_method(Some(CTRL_BUS), CTRL_PATH, Some(CTRL_IFACE), "Quit", &())
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn ibus_create_context(conn: &Connection, client: &str) -> Result<OwnedObjectPath, String> {
    let reply = conn
        .call_method(
            Some(IBUS_BUS),
            IBUS_PORTAL_PATH,
            Some(IBUS_PORTAL_IFACE),
            "CreateInputContext",
            &(client,),
        )
        .map_err(|e| e.to_string())?;
    reply
        .body()
        .deserialize::<OwnedObjectPath>()
        .map_err(|e| e.to_string())
}

pub fn ibus_set_capabilities(conn: &Connection, path: &str, cap: u32) -> Result<(), String> {
    conn.call_method(
        Some(IBUS_BUS),
        path,
        Some(IBUS_IC_IFACE),
        "SetCapabilities",
        &(cap,),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn ibus_focus_in(conn: &Connection, path: &str) -> Result<(), String> {
    conn.call_method(Some(IBUS_BUS), path, Some(IBUS_IC_IFACE), "FocusIn", &())
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn ibus_focus_out(conn: &Connection, path: &str) -> Result<(), String> {
    conn.call_method(Some(IBUS_BUS), path, Some(IBUS_IC_IFACE), "FocusOut", &())
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn ibus_set_cursor_location(
    conn: &Connection,
    path: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Result<(), String> {
    conn.call_method(
        Some(IBUS_BUS),
        path,
        Some(IBUS_IC_IFACE),
        "SetCursorLocation",
        &(x, y, w, h),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn ibus_process_key_event(
    conn: &Connection,
    path: &str,
    sym: u32,
    keycode: u32,
    state: u32,
) -> Result<bool, String> {
    let reply = conn
        .call_method(
            Some(IBUS_BUS),
            path,
            Some(IBUS_IC_IFACE),
            "ProcessKeyEvent",
            &(sym, keycode, state),
        )
        .map_err(|e| e.to_string())?;
    reply
        .body()
        .deserialize::<bool>()
        .map_err(|e| e.to_string())
}

/// Extract the text field (index 2) from an IBusText D-Bus Variant `(sa{sv}sv)`.
pub fn extract_ibus_text(val: &Value<'_>) -> Option<String> {
    let s = match val {
        Value::Structure(s) => s,
        Value::Value(inner) => match inner.as_ref() {
            Value::Structure(s) => s,
            _ => return None,
        },
        _ => return None,
    };
    match s.fields().get(2)? {
        Value::Str(text) => Some(text.as_str().to_string()),
        _ => None,
    }
}

pub fn extract_ibus_text_owned(val: OwnedValue) -> Option<String> {
    let s = Structure::try_from(val).ok()?;
    match s.fields().get(2)? {
        Value::Str(text) => Some(text.as_str().to_string()),
        _ => None,
    }
}

struct ChildGuard {
    child: Option<Child>,
    conn: Option<Connection>,
    stop_listener: Option<Arc<AtomicBool>>,
    listener_handle: Option<thread::JoinHandle<()>>,
}

impl ChildGuard {
    fn new(child: Child, conn: Option<Connection>) -> Self {
        Self {
            child: Some(child),
            conn,
            stop_listener: None,
            listener_handle: None,
        }
    }

    fn as_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("child guard still holds child")
    }

    fn set_listener(&mut self, stop_listener: Arc<AtomicBool>, handle: thread::JoinHandle<()>) {
        self.stop_listener = Some(stop_listener);
        self.listener_handle = Some(handle);
    }

    fn disarm(&mut self) -> (Child, Option<thread::JoinHandle<()>>) {
        self.conn = None;
        self.stop_listener = None;
        let child = self.child.take().expect("child guard still holds child");
        let handle = self.listener_handle.take();
        (child, handle)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(stop) = self.stop_listener.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(handle) = self.listener_handle.take() {
            if let Some(conn) = self.conn.take() {
                let _ = conn.close();
            }
            let _ = handle.join();
        }
    }
}

pub struct SebTypeDaemon {
    pub conn: Connection,
    pub child: Child,
    pub ic_path: String,
    pub typed: Arc<Mutex<Vec<String>>>,
    pub epoch: Instant,
    pub last_update_ns: Arc<AtomicU64>,
    stop_listener: Arc<AtomicBool>,
    listener_handle: Option<thread::JoinHandle<()>>,
}

impl SebTypeDaemon {
    pub fn start(log_path: &Path, headless: bool, capability: u32) -> Result<Self, String> {
        let conn = Connection::session().map_err(|e| format!("session D-Bus: {e}"))?;
        let exe = env::var("SEBTYPE_IM").unwrap_or_else(|_| "sebtype-im".to_string());
        let log_file = File::create(log_path)
            .map_err(|e| format!("create log {}: {e}", log_path.display()))?;
        let log_err = log_file
            .try_clone()
            .map_err(|e| format!("clone log fd: {e}"))?;
        let mut cmd = Command::new(&exe);
        if headless {
            cmd.arg("--headless");
        }
        cmd.stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err));
        let mut child_guard = ChildGuard::new(
            cmd.spawn().map_err(|e| format!("spawn {exe}: {e}"))?,
            Some(conn.clone()),
        );

        let mut ready = false;
        for _ in 0..150 {
            if let Some(status) = child_guard.as_mut().try_wait().map_err(|e| e.to_string())? {
                return Err(format!("sebtype-im exited with {status}"));
            }
            if !name_has_owner(&conn, CTRL_BUS) || !name_has_owner(&conn, IBUS_BUS) {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            if control_state(&conn).is_ok() {
                ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if !ready {
            return Err("sebtype-im did not come up on D-Bus".to_string());
        }

        let ic_path = ibus_create_context(&conn, "sebtype-test")?.to_string();
        let typed = Arc::new(Mutex::new(Vec::<String>::new()));
        let epoch = Instant::now();
        let last_update_ns = Arc::new(AtomicU64::new(0));
        let stop_listener = Arc::new(AtomicBool::new(false));

        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(IBUS_IC_IFACE)
            .map_err(|e| e.to_string())?
            .path(ic_path.as_str())
            .map_err(|e| e.to_string())?
            .build();
        let iter =
            MessageIterator::for_match_rule(rule, &conn, Some(256)).map_err(|e| e.to_string())?;
        let typed_bg = Arc::clone(&typed);
        let last_bg = Arc::clone(&last_update_ns);
        let stop_bg = Arc::clone(&stop_listener);
        let listener_handle = thread::spawn(move || {
            for msg in iter {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(msg) = msg else { break };
                let header = msg.header();
                let Some(member) = header.member() else {
                    continue;
                };
                match member.as_str() {
                    "CommitText" => {
                        last_bg.store(epoch.elapsed().as_nanos() as u64, Ordering::Release);
                        if let Ok(val) = msg.body().deserialize::<OwnedValue>() {
                            if let Some(text) = extract_ibus_text_owned(val) {
                                if let Ok(mut guard) = typed_bg.lock() {
                                    guard.push(text);
                                }
                            }
                        }
                    }
                    "UpdateLookupTable" | "UpdatePreeditText" | "UpdatePreeditTextWithMode" => {
                        last_bg.store(epoch.elapsed().as_nanos() as u64, Ordering::Release);
                    }
                    _ => {}
                }
            }
        });
        child_guard.set_listener(Arc::clone(&stop_listener), listener_handle);

        ibus_set_capabilities(&conn, &ic_path, capability)?;
        ibus_focus_in(&conn, &ic_path)?;

        let (child, listener_handle) = child_guard.disarm();
        Ok(Self {
            conn,
            child,
            ic_path,
            typed,
            epoch,
            last_update_ns,
            stop_listener,
            listener_handle,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn focus(&self) -> Result<(), String> {
        ibus_focus_in(&self.conn, &self.ic_path)
    }

    pub fn key(&self, ch: char, state: u32) -> Result<bool, String> {
        self.keysym(char_to_keysym(ch), state)
    }

    pub fn keysym(&self, sym: u32, state: u32) -> Result<bool, String> {
        let taken = ibus_process_key_event(&self.conn, &self.ic_path, sym, 0, state)?;
        let _ =
            ibus_process_key_event(&self.conn, &self.ic_path, sym, 0, state | IBUS_RELEASE_MASK)?;
        Ok(taken)
    }

    pub fn type_keys(&self, keys: &str) -> Result<String, String> {
        thread::sleep(Duration::from_millis(20));
        if let Ok(mut g) = self.typed.lock() {
            g.clear();
        }
        for ch in keys.chars() {
            self.key(ch, 0)?;
            thread::sleep(Duration::from_millis(30));
        }
        thread::sleep(Duration::from_millis(200));
        let out = self.typed.lock().map(|g| g.concat()).unwrap_or_default();
        Ok(out)
    }

    pub fn language(&self, lang: &str) -> Result<bool, String> {
        control_set_language(&self.conn, lang)?;
        let probe = if lang == "zh" { 'n' } else { 'a' };
        for _ in 0..100 {
            let taken = self.key(probe, 0)?;
            let _ = self.key('\x1b', 0);
            if taken {
                return Ok(true);
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(false)
    }

    fn shutdown_listener(&mut self) {
        self.stop_listener.store(true, Ordering::Relaxed);
        if let Some(handle) = self.listener_handle.take() {
            let _ = self.conn.clone().close();
            let _ = handle.join();
        }
    }

    pub fn stop(&mut self) {
        self.stop_listener.store(true, Ordering::Relaxed);
        if self.is_alive() {
            let mut exited = false;
            if control_quit(&self.conn).is_ok() {
                let end = Instant::now() + Duration::from_secs(15);
                while Instant::now() < end {
                    if let Ok(Some(_)) = self.child.try_wait() {
                        exited = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            if !exited {
                unsafe {
                    libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
                }
                let end = Instant::now() + Duration::from_secs(60);
                while Instant::now() < end {
                    if let Ok(Some(_)) = self.child.try_wait() {
                        exited = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            if !exited {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
        self.shutdown_listener();
    }
}

impl Drop for SebTypeDaemon {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zbus::zvariant::StructureBuilder;

    #[test]
    fn extract_ibus_text_from_variant() {
        let empty_dict: HashMap<&str, Value<'_>> = HashMap::new();
        let attrs = Value::from("attrs");
        let st = StructureBuilder::new()
            .add_field("IBusText")
            .add_field(empty_dict)
            .add_field("你好")
            .add_field(attrs)
            .build()
            .unwrap();
        let val = Value::Structure(st);
        assert_eq!(extract_ibus_text(&val).as_deref(), Some("你好"));
    }

    #[test]
    fn child_guard_kills_and_reaps_on_drop() {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id() as libc::pid_t;
        let stop = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let exited_bg = Arc::clone(&exited);
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(5));
            }
            exited_bg.store(true, Ordering::Release);
        });
        {
            let mut guard = ChildGuard::new(child, None);
            guard.set_listener(Arc::clone(&stop), handle);
        }
        assert!(stop.load(Ordering::Relaxed));
        assert!(exited.load(Ordering::Acquire));
        // After kill + wait, kill(pid, 0) must fail with ESRCH.
        let rc = unsafe { libc::kill(pid, 0) };
        assert_eq!(rc, -1);
    }
}
