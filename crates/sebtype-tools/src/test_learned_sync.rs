//! Japanese learned conversions sync (#409, #565, #789).

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::private_sebtype::{SebTypeDaemon, DEFAULT_CAP};

const PHONE: &str = "sebtype-test-phone";
const HEADER: &str = "# SebType mozc_learned 1\n";

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn http_request(
    server: &str,
    user: &str,
    password: &str,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let stripped = server
        .strip_prefix("http://")
        .ok_or_else(|| format!("only http:// supported, got '{server}'"))?;
    let (host_port, base_path) = match stripped.split_once('/') {
        Some((h, p)) => (h, format!("/{}", p.trim_end_matches('/'))),
        None => (stripped, String::new()),
    };
    let full_path = format!("{base_path}{path}");
    let mut stream =
        TcpStream::connect(host_port).map_err(|e| format!("connect {host_port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let auth = base64_encode(format!("{user}:{password}").as_bytes());
    let payload = body.unwrap_or(&[]);
    let mut req = format!(
        "{method} {full_path} HTTP/1.1\r\n\
         Host: {host_port}\r\n\
         Authorization: Basic {auth}\r\n\
         Connection: close\r\n"
    );
    if body.is_some() {
        req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .and_then(|()| stream.write_all(payload))
        .map_err(|e| format!("write request: {e}"))?;

    let mut resp = Vec::new();
    stream
        .read_to_end(&mut resp)
        .map_err(|e| format!("read response: {e}"))?;

    let sep = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (no header terminator)".to_string())?;
    let header_str = String::from_utf8_lossy(&resp[..sep]);
    let status_line = header_str.lines().next().unwrap_or("");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status_code) {
        return Err(format!("HTTP {status_code} for {method} {full_path}"));
    }

    let is_chunked = header_str.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let raw_body = &resp[sep + 4..];
    if !is_chunked {
        return Ok(raw_body.to_vec());
    }

    let mut decoded = Vec::new();
    let mut pos = 0;
    while pos < raw_body.len() {
        let Some(crlf) = raw_body[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = std::str::from_utf8(&raw_body[pos..pos + crlf])
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_str, 16).unwrap_or(0);
        pos += crlf + 2;
        if size == 0 || pos + size > raw_body.len() {
            break;
        }
        decoded.extend_from_slice(&raw_body[pos..pos + size]);
        pos += size + 2;
    }
    Ok(decoded)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn read_text(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

pub fn run(args: &[String]) -> i32 {
    if args.len() != 3 {
        eprintln!(
            "Usage: sebtype-tools test-learned-sync <out> <configurator-tests-exe> <configurator>"
        );
        return 2;
    }
    let out = &args[0];
    let tests = &args[1];
    let app = &args[2];

    let server = match env::var("SEBTYPE_TEST_SYNC_SERVER") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("test-learned-sync: SEBTYPE_TEST_SYNC_SERVER not set");
            return 1;
        }
    };
    let user = match env::var("SEBTYPE_TEST_SYNC_USER") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("test-learned-sync: SEBTYPE_TEST_SYNC_USER not set");
            return 1;
        }
    };
    let password = match env::var("SEBTYPE_TEST_SYNC_PASSWORD") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("test-learned-sync: SEBTYPE_TEST_SYNC_PASSWORD not set");
            return 1;
        }
    };
    let xdg_data = match env::var("XDG_DATA_HOME") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("test-learned-sync: XDG_DATA_HOME not set");
            return 1;
        }
    };
    let ja_dir = format!("{xdg_data}/sebtype/japanese");

    let mut failed = 0usize;
    let mut result = |name: &str, ok: bool, why: &str| {
        if !ok {
            failed += 1;
        }
        let line = format!("{} {name}: {why}", if ok { "PASS" } else { "FAIL" });
        println!("{line}");
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{out}/learned-sync-results.txt"))
        {
            let _ = writeln!(f, "{line}");
        }
    };

    let mut phone: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut phone_picks = |reading: &str, written: &str, ts: i64| -> Result<(), String> {
        phone.insert((reading.to_string(), written.to_string()), ts);
        let mut items: Vec<(&(String, String), &i64)> = phone.iter().collect();
        items.sort_by_key(|p| *p.1);
        let mut body = String::from(HEADER);
        for ((k, v), t) in items {
            body.push_str(&format!("{k}\t{v}\t{t}\n"));
        }
        http_request(
            &server,
            &user,
            &password,
            "PUT",
            &format!("/v1/files/{PHONE}/mozc_learned.txt"),
            Some(body.as_bytes()),
        )?;
        Ok(())
    };

    let pc_on_server = || -> String {
        let Ok(raw) = http_request(&server, &user, &password, "GET", "/v1/files", None) else {
            return String::new();
        };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            return String::new();
        };
        let Some(files) = v.get("files").and_then(|f| f.as_array()) else {
            return String::new();
        };
        let pc = files.iter().find_map(|f| {
            let dev = f.get("device")?.as_str()?;
            let name = f.get("name")?.as_str()?;
            if name == "mozc_learned.txt" && dev != PHONE {
                Some(dev.to_string())
            } else {
                None
            }
        });
        match pc {
            Some(dev) => http_request(
                &server,
                &user,
                &password,
                "GET",
                &format!("/v1/files/{dev}/mozc_learned.txt"),
                None,
            )
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default(),
            None => String::new(),
        }
    };

    let configurator = |cargs: &[&str]| -> bool {
        let res = Command::new(app).args(cargs).output();
        match res {
            Ok(o) => {
                let rc = o.status.code().unwrap_or(-1);
                if let Ok(mut log) = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(format!("{out}/learned-sync-configurator.log"))
                {
                    let _ = write!(
                        log,
                        "$ {}: exit {rc}\n{}{}",
                        cargs.join(" "),
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    );
                }
                rc == 0
            }
            Err(_) => false,
        }
    };

    let read_own = || -> String {
        format!(
            "{}{}",
            read_text(&format!("{ja_dir}/ja_learned.tsv")),
            read_text(&format!("{ja_dir}/ja_learned.wal"))
        )
    };

    let own_entries = || -> Vec<String> {
        read_own()
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.to_string())
            .collect()
    };

    let sync = || -> bool {
        if !configurator(&["--sync"]) {
            return false;
        }
        let record = format!("{ja_dir}/mozc_learned/{PHONE}.txt");
        for _ in 0..40 {
            if !read_text(&record).is_empty() {
                thread::sleep(Duration::from_secs(6)); // Core::kIdle is 5 s
                return true;
            }
            thread::sleep(Duration::from_millis(250));
        }
        false
    };

    let kisha = "kisha";
    let kanji = "kanji";
    let touki = "touki";
    let seika = "seika";
    let reading: BTreeMap<&str, &str> = BTreeMap::from([
        (kisha, "きしゃ"),
        (kanji, "かんじ"),
        (touki, "とうき"),
        (seika, "せいか"),
    ]);
    let phone_pick: BTreeMap<&str, &str> = BTreeMap::from([
        (kisha, "汽車"),
        (kanji, "幹事"),
        (touki, "冬季"),
        (seika, "聖火"),
    ]);

    let login_rc = Command::new(tests)
        .args(["--ignored", "--exact", "sync::tests::private_login"])
        .output()
        .ok()
        .and_then(|o| o.status.code())
        .unwrap_or(-1);

    let mut f = match SebTypeDaemon::start(
        Path::new(&format!("{out}/learned-sync-sebtype.log")),
        true,
        DEFAULT_CAP,
    ) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("test-learned-sync: {e}");
            return 1;
        }
    };

    let clear_context = |f: &SebTypeDaemon| {
        let _ = f.key('\n', 0);
    };

    let mut ready = login_rc == 0
        && f.language("zh").unwrap_or(false)
        && f.language("ja").unwrap_or(false)
        && configurator(&["--learning", "off"]);
    let mut first = BTreeMap::<&str, String>::new();
    for &w in reading.keys() {
        clear_context(&f);
        first.insert(w, f.type_keys(&format!("{w} \n")).unwrap_or_default());
    }
    ready = ready && configurator(&["--learning", "on"]);
    result(
        "ja-ready",
        ready
            && first.values().all(|v| !v.is_empty())
            && reading.keys().all(|w| first[w] != phone_pick[w]),
        &format!(
            "login exit {login_rc}, first candidates {first:?}, none the phone's {phone_pick:?}"
        ),
    );

    clear_context(&f);
    let picked = f.type_keys(&format!("{kisha}    \n")).unwrap_or_default();
    clear_context(&f);
    let again = f.type_keys(&format!("{kisha} \n")).unwrap_or_default();
    let recorded = read_own().contains(&format!("きしゃ\t{picked}\t"));
    result(
        "pc-learns-and-records",
        !picked.is_empty()
            && picked != first[kisha]
            && picked != phone_pick[kisha]
            && again == picked
            && recorded,
        &format!(
            "4th '{picked}', then first '{again}', {} {ja_dir}",
            if recorded { "in" } else { "not in" }
        ),
    );

    let now = unix_now();
    let _ = phone_picks(reading[kisha], phone_pick[kisha], now - 100);
    let _ = phone_picks(reading[kanji], phone_pick[kanji], now - 50);
    let synced = sync();
    let uploaded = pc_on_server();
    result(
        "pc-pick-reaches-server",
        synced && uploaded.starts_with(HEADER) && uploaded.contains(&format!("きしゃ\t{picked}\t")),
        &format!(
            "{}, the PC's record on the server: {uploaded:?}",
            if synced { "synced" } else { "no sync" }
        ),
    );
    clear_context(&f);
    let now_kanji = f.type_keys(&format!("{kanji} \n")).unwrap_or_default();
    clear_context(&f);
    let now_kisha = f.type_keys(&format!("{kisha} \n")).unwrap_or_default();
    result(
        "phone-pick-reaches-pc",
        now_kanji == phone_pick[kanji],
        &format!("かんじ first '{now_kanji}'"),
    );
    result(
        "same-reading-later-pick-first",
        now_kisha == picked,
        &format!(
            "きしゃ first '{now_kisha}': this PC's pick, later than the phone's {}",
            phone_pick[kisha]
        ),
    );

    let _ = phone_picks(reading[kisha], phone_pick[kisha], unix_now() + 10);
    let synced = sync();
    clear_context(&f);
    let now_kisha = f.type_keys(&format!("{kisha} \n")).unwrap_or_default();
    result(
        "same-reading-phone-later-first",
        synced && now_kisha == phone_pick[kisha],
        &format!(
            "{}, きしゃ first '{now_kisha}'",
            if synced { "synced" } else { "no sync" }
        ),
    );

    let off = configurator(&["--learning", "off"]);
    // Snapshot after ReloadConfig compacts earlier entries so compaction is not misreported as a write.
    let before = read_own();
    clear_context(&f);
    let picked_off = f.type_keys(&format!("{seika}   \n")).unwrap_or_default();
    clear_context(&f);
    let now_seika = f.type_keys(&format!("{seika} \n")).unwrap_or_default();
    let after_off = read_own();
    result(
        "learning-off-records-nothing",
        off && !picked_off.is_empty()
            && picked_off != first[seika]
            && now_seika == first[seika]
            && after_off == before,
        &format!(
            "3rd '{picked_off}', then first '{now_seika}', record {}",
            if after_off == before {
                "unchanged"
            } else {
                "changed"
            }
        ),
    );

    let _ = phone_picks(reading[touki], phone_pick[touki], unix_now() + 20);
    let synced = sync();
    clear_context(&f);
    let now_touki = f.type_keys(&format!("{touki} \n")).unwrap_or_default();
    result(
        "learning-off-still-learns-phone",
        synced && now_touki == phone_pick[touki],
        &format!(
            "{}, とうき first '{now_touki}'",
            if synced { "synced" } else { "no sync" }
        ),
    );
    let on = configurator(&["--learning", "on"]);

    clear_context(&f);
    let picked_kana = {
        thread::sleep(Duration::from_millis(20));
        if let Ok(mut g) = f.typed.lock() {
            g.clear();
        }
        for ch in seika.chars() {
            let _ = f.key(ch, 0);
            thread::sleep(Duration::from_millis(30));
        }
        let _ = f.keysym(0xFFC3, 0); // F6 converts composition to hiragana
        thread::sleep(Duration::from_millis(30));
        let _ = f.key('\n', 0);
        thread::sleep(Duration::from_millis(200));
        f.typed.lock().map(|g| g.concat()).unwrap_or_default()
    };
    let recorded = read_own().contains(&format!("{}\t{}\t", reading[seika], reading[seika]));
    result(
        "kana-pick-recorded",
        on && picked_kana == reading[seika] && recorded,
        &format!(
            "F6 '{picked_kana}', {} the record",
            if recorded { "in" } else { "not in" }
        ),
    );

    let probe_words =
        |f: &SebTypeDaemon, words: &[&'static str]| -> (bool, BTreeMap<&'static str, String>) {
            let mut ok = configurator(&["--learning", "off"]);
            let out = words
                .iter()
                .map(|&w| {
                    clear_context(f);
                    (w, f.type_keys(&format!("{w} \n")).unwrap_or_default())
                })
                .collect();
            ok = configurator(&["--learning", "on"]) && ok;
            (ok, out)
        };

    let forgot = configurator(&["--forget", "ja"]);
    let emptied =
        own_entries().is_empty() && Path::new(&format!("{ja_dir}/ja_learned.forgotten")).is_file();
    let check_words = [kisha, kanji, touki];
    let (probe_ok, back) = probe_words(&f, &check_words);
    let want: BTreeMap<&str, String> = check_words.iter().map(|&w| (w, first[w].clone())).collect();
    result(
        "forget-clears-record",
        on && forgot && emptied && probe_ok && back == want,
        &format!(
            "record {}, first {back:?}, want {want:?}",
            if emptied {
                "empty".to_string()
            } else {
                format!("{:?}", read_own())
            }
        ),
    );

    let synced = sync();
    let uploaded = pc_on_server();
    let (probe_ok, back) = probe_words(&f, &check_words);
    result(
        "forget-stays-after-sync",
        synced && uploaded == HEADER && probe_ok && back == want,
        &format!("the PC's record on the server {uploaded:?}, first {back:?}"),
    );

    let _ = phone_picks(reading[seika], phone_pick[seika], unix_now() + 30);
    let synced = sync();
    let (probe_ok, after) = probe_words(&f, &[seika, kanji]);
    let now_seika = after.get(seika).cloned().unwrap_or_default();
    let now_kanji = after.get(kanji).cloned().unwrap_or_default();
    result(
        "phone-picks-after-forget-come",
        synced && probe_ok && now_seika == phone_pick[seika] && now_kanji == first[kanji],
        &format!("せいか first '{now_seika}', かんじ first '{now_kanji}' (forgotten)"),
    );

    f.stop();
    if failed > 0 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_basic_auth() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }
}
