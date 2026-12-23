//! The setup wizard's window read and driven through AT-SPI (Slint's AccessKit tree), for `test-upgrade.sh`.
//!
//! Port of `pc/linux/setup-wizard.py` to Rust (talks AT-SPI2 over D-Bus via `zbus`).

use std::env;
use std::io::{self, Write};

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const A11Y_BUS: &str = "org.a11y.Bus";
const A11Y_PATH: &str = "/org/a11y/bus";
const REGISTRY_DEST: &str = "org.a11y.atspi.Registry";
const REGISTRY_ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE_IFACE: &str = "org.a11y.atspi.Accessible";
const ACTION_IFACE: &str = "org.a11y.atspi.Action";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";
const ATSPI_ROLE_PUSH_BUTTON: u32 = 43;

#[derive(Clone)]
struct Node {
    dest: String,
    path: String,
}

fn connect_a11y() -> Result<Connection, String> {
    let addr = if let Ok(v) = env::var("AT_SPI_BUS_ADDRESS") {
        if !v.is_empty() {
            v
        } else {
            query_a11y_address()?
        }
    } else {
        query_a11y_address()?
    };
    zbus::blocking::connection::Builder::address(addr.as_str())
        .map_err(|e| format!("AT-SPI bus address '{addr}': {e}"))?
        .build()
        .map_err(|e| format!("AT-SPI bus connect: {e}"))
}

fn query_a11y_address() -> Result<String, String> {
    let session = Connection::session().map_err(|e| format!("session D-Bus: {e}"))?;
    let reply = session
        .call_method(Some(A11Y_BUS), A11Y_PATH, Some(A11Y_BUS), "GetAddress", &())
        .map_err(|e| format!("org.a11y.Bus.GetAddress: {e}"))?;
    reply
        .body()
        .deserialize::<String>()
        .map_err(|e| format!("GetAddress reply: {e}"))
}

fn get_name(conn: &Connection, node: &Node) -> Option<String> {
    let reply = conn
        .call_method(
            Some(node.dest.as_str()),
            node.path.as_str(),
            Some(PROPS_IFACE),
            "Get",
            &(ACCESSIBLE_IFACE, "Name"),
        )
        .ok()?;
    let val: OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(val).ok()
}

fn get_child_count(conn: &Connection, node: &Node) -> i32 {
    let Ok(reply) = conn.call_method(
        Some(node.dest.as_str()),
        node.path.as_str(),
        Some(PROPS_IFACE),
        "Get",
        &(ACCESSIBLE_IFACE, "ChildCount"),
    ) else {
        return 0;
    };
    let Ok(val) = reply.body().deserialize::<OwnedValue>() else {
        return 0;
    };
    i32::try_from(val).unwrap_or(0)
}

fn get_child_at(conn: &Connection, node: &Node, idx: i32) -> Option<Node> {
    let reply = conn
        .call_method(
            Some(node.dest.as_str()),
            node.path.as_str(),
            Some(ACCESSIBLE_IFACE),
            "GetChildAtIndex",
            &(idx,),
        )
        .ok()?;
    let (dest, path): (String, OwnedObjectPath) = reply.body().deserialize().ok()?;
    let path_str = path.to_string();
    if dest.is_empty() || path_str == "/org/a11y/atspi/null" {
        return None;
    }
    Some(Node {
        dest,
        path: path_str,
    })
}

fn get_role(conn: &Connection, node: &Node) -> Option<u32> {
    let reply = conn
        .call_method(
            Some(node.dest.as_str()),
            node.path.as_str(),
            Some(ACCESSIBLE_IFACE),
            "GetRole",
            &(),
        )
        .ok()?;
    reply.body().deserialize::<u32>().ok()
}

fn do_action(conn: &Connection, node: &Node, index: i32) -> Result<(), String> {
    conn.call_method(
        Some(node.dest.as_str()),
        node.path.as_str(),
        Some(ACTION_IFACE),
        "DoAction",
        &(index,),
    )
    .map_err(|e| format!("DoAction: {e}"))?;
    Ok(())
}

fn find_wizard(conn: &Connection) -> Option<Node> {
    let desktop = Node {
        dest: REGISTRY_DEST.to_string(),
        path: REGISTRY_ROOT.to_string(),
    };
    let n_apps = get_child_count(conn, &desktop);
    for i in 0..n_apps {
        let Some(app) = get_child_at(conn, &desktop, i) else {
            continue;
        };
        let n_wins = get_child_count(conn, &app);
        for j in 0..n_wins {
            let Some(w) = get_child_at(conn, &app, j) else {
                continue;
            };
            if get_name(conn, &w).as_deref() == Some("SebType Setup") {
                return Some(w);
            }
        }
    }
    None
}

fn walk(conn: &Connection, node: &Node, out: &mut Vec<Node>) {
    out.push(node.clone());
    let count = get_child_count(conn, node);
    for i in 0..count {
        if let Some(child) = get_child_at(conn, node, i) {
            walk(conn, &child, out);
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        eprintln!("Usage: sebtype-tools setup-wizard <texts | click NAME>");
        return 2;
    };
    let conn = match connect_a11y() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("setup-wizard: {e}");
            return 1;
        }
    };
    let wizard = find_wizard(&conn);
    match cmd {
        "texts" => {
            if let Some(w) = wizard {
                let mut nodes = Vec::new();
                walk(&conn, &w, &mut nodes);
                let mut out = io::stdout().lock();
                for n in nodes {
                    if let Some(name) = get_name(&conn, &n) {
                        if !name.is_empty() {
                            if let Err(e) = writeln!(out, "{name}") {
                                if e.kind() == io::ErrorKind::BrokenPipe {
                                    return 0;
                                }
                                eprintln!("setup-wizard: write stdout: {e}");
                                return 1;
                            }
                        }
                    }
                }
                if let Err(e) = out.flush() {
                    if e.kind() != io::ErrorKind::BrokenPipe {
                        eprintln!("setup-wizard: flush stdout: {e}");
                        return 1;
                    }
                }
            }
            0
        }
        "click" => {
            let Some(target) = args.get(1) else {
                eprintln!("Usage: sebtype-tools setup-wizard click NAME");
                return 2;
            };
            if let Some(w) = wizard {
                let mut nodes = Vec::new();
                walk(&conn, &w, &mut nodes);
                for n in nodes {
                    if get_role(&conn, &n) == Some(ATSPI_ROLE_PUSH_BUTTON)
                        && get_name(&conn, &n).as_deref() == Some(target.as_str())
                    {
                        if let Err(e) = do_action(&conn, &n, 0) {
                            eprintln!("setup-wizard: {e}");
                            return 1;
                        }
                        return 0;
                    }
                }
            }
            1
        }
        _ => {
            eprintln!("Usage: sebtype-tools setup-wizard <texts | click NAME>");
            2
        }
    }
}
