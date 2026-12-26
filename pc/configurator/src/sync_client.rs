//! Desktop `curl` + OS-proxy [`HttpTransport`] adapter over [`sebtype_client::sync_client`]
//! (#12, #14, #272, #273, #409, #452, #870, #923).
//!
//! Uses `curl` (built into Linux and Windows 10+) through [`crate::proxy`] so sync honors OS system
//! proxies (WinHTTP/PAC/WPAD on Windows, KDE/GNOME/D-Bus ProxyResolver on Linux) as well as explicit
//! proxy environment variables (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY`) and bypasses
//! loopback directly.

use crate::proxy;
pub use sebtype_client::sync_client::*;
use std::{
    fs,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempFile(PathBuf);

impl TempFile {
    fn create(prefix: &str, contents: Option<&[u8]>) -> io::Result<Self> {
        let dir = std::env::temp_dir();
        fs::create_dir_all(&dir)?;
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("{prefix}-{pid}-{seq}.tmp"));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            match opts.open(&path) {
                Ok(mut file) => {
                    if let Some(bytes) = contents {
                        if let Err(e) = file.write_all(bytes) {
                            drop(file);
                            let _ = fs::remove_file(&path);
                            return Err(e);
                        }
                    }
                    // Close before curl opens it (Windows sharing semantics).
                    drop(file);
                    return Ok(Self(path));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create temporary file",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Native HTTP client backed by system `curl` and [`crate::proxy`]:
/// - Follows zero redirects (`--max-redirs 0`, no `-L`) so credentials never leave the configured URL.
/// - Passes `Authorization` over stdin config (`-K -`) so the login never touches command lines or disk.
/// - Resolves OS system proxy and explicit proxy env vars via [`crate::proxy::resolve_for_url`].
/// - Classifies TLS exit codes separately from network/unreachable failures (#452).
pub struct CurlTransport {
    base: String,
    auth_header: String,
    max_time_secs: Option<u32>,
    #[cfg(test)]
    proxy_override: Option<proxy::ProxyDecision>,
}

impl CurlTransport {
    pub fn new(server: &str, user: &str, password: &str) -> Self {
        let b64 = sebtype_client::base64_encode(format!("{user}:{password}").as_bytes());
        Self {
            base: server.trim_end_matches('/').to_string(),
            auth_header: format!("Authorization: Basic {b64}"),
            max_time_secs: None,
            #[cfg(test)]
            proxy_override: None,
        }
    }

    pub fn with_max_time(mut self, secs: u32) -> Self {
        self.max_time_secs = Some(secs);
        self
    }

    #[cfg(test)]
    fn with_proxy_decision(mut self, decision: proxy::ProxyDecision) -> Self {
        self.proxy_override = Some(decision);
        self
    }
}

/// Builds a [`Client`] backed by [`CurlTransport`].
pub fn curl_client(server: &str, user: &str, password: &str) -> Client<CurlTransport> {
    Client::with_transport(CurlTransport::new(server, user, password))
}

/// Builds a [`Client`] backed by [`CurlTransport`] with an explicit `--max-time` timeout.
pub fn curl_client_with_max_time(
    server: &str,
    user: &str,
    password: &str,
    secs: u32,
) -> Client<CurlTransport> {
    Client::with_transport(CurlTransport::new(server, user, password).with_max_time(secs))
}

fn is_curl_tls_exit_code(code: i32) -> bool {
    matches!(
        code,
        35  // CURLE_SSL_CONNECT_ERROR
        | 51 // CURLE_PEER_FAILED_VERIFICATION (legacy)
        | 58 // CURLE_SSL_CERTPROBLEM
        | 59 // CURLE_SSL_CIPHER
        | 60 // CURLE_PEER_FAILED_VERIFICATION
        | 66 // CURLE_SSL_ENGINE_INITFAILED
        | 77 // CURLE_SSL_CACERT_BADFILE
        | 80 // CURLE_SSL_SHUTDOWN_FAILED
        | 82 // CURLE_SSL_CRL_BADFILE
        | 83 // CURLE_SSL_ISSUER_ERROR
        | 90 // CURLE_SSL_PINNEDPUBKEYNOTMATCH
        | 91 // CURLE_SSL_INVALIDCERTSTATUS
        | 98 // CURLE_SSL_CLIENTCERT / TLS error
    )
}

fn parse_http_status_line(line: &str) -> Option<u16> {
    let mut parts = line.split_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/") {
        return None;
    }
    let code = parts.next()?;
    (code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()))
        .then(|| code.parse::<u16>().ok())
        .flatten()
}

/// Parses final non-1xx HTTP status code from curl's `-D <header_file>` dump.
fn read_final_http_status(path: &Path) -> io::Result<u16> {
    const MAX_HEADER_FILE_BYTES: u64 = 128 * 1024;
    let file = fs::File::open(path)?;
    let mut reader = io::BufReader::new(file.take(MAX_HEADER_FILE_BYTES));
    let mut line = String::new();
    let mut final_status = None;
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let status_line = line.trim_end_matches(['\r', '\n']);
        if status_line.is_empty() {
            continue;
        }
        let status = parse_http_status_line(status_line).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected HTTP status line: {status_line}"),
            )
        })?;
        // Consume headers for this response block until blank line.
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 || line.trim_end_matches(['\r', '\n']).is_empty() {
                break;
            }
        }
        if !(100..200).contains(&status) {
            final_status = Some(status);
            break;
        }
    }
    final_status.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "empty HTTP response"))
}

impl HttpTransport for CurlTransport {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<HttpResponse, TransportError> {
        #[cfg(test)]
        let skip_base_validation = self.proxy_override.is_some();
        #[cfg(not(test))]
        let skip_base_validation = false;
        let base = if skip_base_validation {
            self.base.clone()
        } else {
            crate::sync::normalize_server(&self.base)
                .ok_or_else(|| TransportError::Network("invalid sync server URL".into()))?
        };
        let url = format!("{base}{path}");
        let proto = if url.starts_with("https://") {
            "=https"
        } else if url.starts_with("http://") {
            "=http"
        } else {
            return Err(TransportError::Network(
                "unsupported sync server URL scheme".into(),
            ));
        };

        let header_file = TempFile::create("sebtype-sync-hdr", None).map_err(TransportError::Io)?;
        let body_file = match body {
            Some(bytes) => Some(
                TempFile::create("sebtype-sync-body", Some(bytes)).map_err(TransportError::Io)?,
            ),
            None => None,
        };

        #[cfg(test)]
        let decision = self
            .proxy_override
            .clone()
            .unwrap_or_else(|| proxy::resolve_for_url(&url));
        #[cfg(not(test))]
        let decision = proxy::resolve_for_url(&url);
        let mut cmd = Command::new("curl");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
        cmd.args([
            "-q",
            "-sS",
            "--globoff",
            "--limit-rate",
            "35M",
            "--suppress-connect-headers",
            "--max-redirs",
            "0",
            "--proto",
            proto,
            "-A",
            "SebType-Configurator",
            "-X",
            method,
            "-K",
            "-",
        ]);
        #[cfg(target_os = "windows")]
        cmd.arg("--ssl-revoke-best-effort");
        cmd.arg("-D").arg(header_file.path());

        if let Some(secs) = self.max_time_secs {
            cmd.args(["--max-time", &secs.to_string()]);
        } else {
            cmd.args([
                "--connect-timeout",
                "15",
                "--speed-time",
                "30",
                "--speed-limit",
                "1",
            ]);
        }

        if let Some(ref bf) = body_file {
            let mut arg = std::ffi::OsString::from("@");
            arg.push(bf.path());
            cmd.arg("--data-binary").arg(arg);
            cmd.args([
                "-H",
                "Content-Type: application/octet-stream",
                "-H",
                "Expect:",
            ]);
        }

        let injected_proxy = match &decision {
            proxy::ProxyDecision::UseSystem(resolved) => {
                proxy::apply_resolved_to_curl(&mut cmd, &url, resolved);
                resolved.proxy_url.clone()
            }
            _ => None,
        };

        cmd.arg("--").arg(&url);

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(TransportError::Io)?;

        // Pass the Basic auth header only via curl's stdin config (pure ASCII base64, never argv/disk).
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "header = \"{}\"", self.auth_header);
        }

        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let stderr_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        });

        let mut resp_body = Vec::new();
        let read_res = stdout.read_to_end(&mut resp_body);
        drop(stdout);
        let status = child.wait().map_err(TransportError::Io)?;
        let stderr_text = stderr_thread.join().unwrap_or_default();
        read_res.map_err(TransportError::Io)?;

        if !status.success() {
            let msg = proxy::sanitize_error_with_proxy(&stderr_text, injected_proxy.as_deref());
            if let Some(code) = status.code() {
                if is_curl_tls_exit_code(code) {
                    return Err(TransportError::Tls(msg));
                }
            }
            return Err(TransportError::Network(msg));
        }

        let http_status = read_final_http_status(header_file.path())
            .map_err(|e| TransportError::Network(e.to_string()))?;
        Ok(HttpResponse {
            status: http_status,
            body: resp_body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{proto, sync::Check};
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::{Arc, Mutex},
        time::Duration,
    };

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/sync-client-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn start_server(data: &Path) -> sebtype_sync::ServerHandle {
        sebtype_sync::add_user(data, "alice", "made-up-pass").unwrap();
        let mut opts = sebtype_sync::ServerOptions::new(data.to_path_buf());
        opts.port = 0;
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        sebtype_sync::ServerHandle::start(opts).unwrap()
    }

    fn make_rime_dir(parent: &Path, device: &str) -> PathBuf {
        let d = parent.join(format!("rime-{device}"));
        fs::create_dir_all(d.join("sync").join(device)).unwrap();
        fs::write(
            d.join("installation.yaml"),
            format!("installation_id: \"{device}\"\nrime_version: 1.16.1\n"),
        )
        .unwrap();
        fs::write(
            d.join("sync").join(device).join("rime_ice.userdb.txt"),
            format!("made up word of {device}\n"),
        )
        .unwrap();
        d
    }

    #[test]
    fn pc_client_syncs_two_devices() {
        let root = temp_dir("two-devices");
        let server = start_server(&root.join("server"));
        let client = curl_client(&server.url(), "alice", "made-up-pass");

        let d1 = make_rime_dir(&root, "pc-0001");
        let d2 = make_rime_dir(&root, "phone-0002");

        for d in [&d1, &d2] {
            let (dev, sync_dir) = rime_installation(d).unwrap();
            assert_eq!(push(&client, &dev, &sync_dir, None, None).unwrap(), 1);
            assert_eq!(push(&client, &dev, &sync_dir, None, None).unwrap(), 0);
        }

        let (dev, sync_dir) = rime_installation(&d1).unwrap();
        assert_eq!(
            pull(&client, &dev, &sync_dir, None, None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 0,
                rime_words: 0,
                learned: 0,
            }
        );
        assert_eq!(
            fs::read_to_string(sync_dir.join("phone-0002/rime_ice.userdb.txt")).unwrap(),
            "made up word of phone-0002\n"
        );
        assert_eq!(
            pull(&client, &dev, &sync_dir, None, None).unwrap(),
            PullCounts::default()
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_tells_the_login_from_the_address_and_follows_no_redirects() {
        let root = temp_dir("check");
        let server = start_server(&root.join("server"));

        assert_eq!(
            check(&curl_client_with_max_time(
                &server.url(),
                "alice",
                "made-up-pass",
                5
            )),
            Check::Connected
        );
        assert_eq!(
            check(&curl_client_with_max_time(
                &server.url(),
                "alice",
                "wrong",
                5
            )),
            Check::LoginFailed
        );

        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(
            check(&curl_client_with_max_time(
                &nobody,
                "alice",
                "made-up-pass",
                5
            )),
            Check::Unreachable
        );

        // Redirecting non-SebType server: must return NotSebType and never follow the redirect.
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let other_url = format!("http://{}", other.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_bg = Arc::clone(&seen);
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = other.accept() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() {
                    if let Some(path) = line.split_whitespace().nth(1) {
                        seen_bg.lock().unwrap().push(path.to_string());
                    }
                }
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        assert_eq!(
            check(&curl_client_with_max_time(
                &other_url,
                "alice",
                "made-up-pass",
                5
            )),
            Check::NotSebType
        );
        let _ = handle.join();
        assert_eq!(*seen.lock().unwrap(), vec!["/v1/files".to_string()]);

        // Non-JSON 200 OK server: NotSebType.
        let html = TcpListener::bind("127.0.0.1:0").unwrap();
        let html_url = format!("http://{}", html.local_addr().unwrap());
        let html_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = html.accept() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<html></html>",
                );
            }
        });
        assert_eq!(
            check(&curl_client_with_max_time(
                &html_url,
                "alice",
                "made-up-pass",
                5
            )),
            Check::NotSebType
        );
        let _ = html_handle.join();

        // Untrusted TLS exit-code classification.
        assert!(is_curl_tls_exit_code(60));
        assert!(is_curl_tls_exit_code(35));
        assert!(!is_curl_tls_exit_code(7));

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mozc_dictionary_syncs_and_a_deleted_word_stays_deleted() {
        let root = temp_dir("mozc-sync");
        let server = start_server(&root.join("server"));
        let client = curl_client(&server.url(), "alice", "made-up-pass");

        let rime_dir = make_rime_dir(&root, "pc-0003");
        let (device, sync_dir) = rime_installation(&rime_dir).unwrap();
        let db = root.join("mozc/user_dictionary.db");

        let entry = |reading: &str, word: &str, extra: &[u8]| {
            let mut inner = proto::bytes_field(1, reading.as_bytes());
            inner.extend(proto::bytes_field(2, word.as_bytes()));
            inner.extend_from_slice(extra);
            proto::bytes_field(4, &inner)
        };

        let mut mine = proto::varint_field(1, 7);
        mine.extend(proto::bytes_field(3, "ユーザー辞書 1".as_bytes()));
        let mut extra = proto::varint_field(5, 8);
        extra.extend(proto::bytes_field(4, b"made up"));
        mine.extend(entry("もふりん", "モフリン堂", &extra));
        mine.extend(entry("けした", "消した語", &proto::varint_field(10, 1)));
        mine.extend(entry("じどう", "自動語", &proto::varint_field(11, 1)));

        let mut off = proto::varint_field(1, 9);
        off.extend(proto::varint_field(2, 0));
        off.extend(entry("むこう", "無効語", &[]));

        let mut initial = proto::varint_field(1, 1);
        initial.extend(proto::bytes_field(2, &mine));
        initial.extend(proto::bytes_field(2, &off));
        write_file_atomic(&db, &initial).unwrap();

        assert_eq!(
            push(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            2
        );
        let uploaded = client
            .request("GET", "/v1/files/pc-0003/mozc_dictionary.txt", None)
            .unwrap();
        assert_eq!(
            String::from_utf8(uploaded).unwrap(),
            "もふりん\tモフリン堂\t組織\tmade up\n"
        );

        let phone = "ぷるもに\tプルモニ語\t名詞\nぴよぽん\tピヨポン丸\t品詞なし\n";
        client
            .request(
                "PUT",
                "/v1/files/phone-0004/mozc_dictionary.txt",
                Some(phone.as_bytes()),
            )
            .unwrap();
        client
            .request(
                "PUT",
                "/v1/files/phone-0004/userdictionary.json",
                Some(b"[]"),
            )
            .unwrap();

        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 2,
                rime_words: 0,
                learned: 0,
            }
        );
        let words = mozc_words(&fs::read(&db).unwrap()).unwrap();
        assert!(words.contains(&("ぴよぽん".into(), "ピヨポン丸".into(), 0, "".into())));
        assert!(words.contains(&("ぷるもに".into(), "プルモニ語".into(), 1, "".into())));
        assert!(root
            .join("mozc/user_dictionary.db.sebtype-backup")
            .is_file());

        // Deleted on the PC (its own dictionaries kept as they were), then the phone adds a word.
        let mut reset = proto::bytes_field(2, &mine);
        reset.extend(proto::bytes_field(2, &off));
        write_file_atomic(&db, &reset).unwrap();
        let phone2 = format!("{phone}ぐるみん\tグルミン\t人名\n");
        client
            .request(
                "PUT",
                "/v1/files/phone-0004/mozc_dictionary.txt",
                Some(phone2.as_bytes()),
            )
            .unwrap();
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 1,
                rime_words: 0,
                learned: 0,
            }
        );
        let stored = fs::read(&db).unwrap();
        let mut got_words: Vec<String> = mozc_words(&stored)
            .unwrap()
            .into_iter()
            .map(|(_, w, _, _)| w)
            .collect();
        got_words.sort();
        assert_eq!(got_words, vec!["グルミン", "モフリン堂"]);
        assert!(stored.starts_with(&reset));

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn learned_conversions_sync_as_each_devices_record() {
        let root = temp_dir("learned-sync");
        let server = start_server(&root.join("server"));
        let client = curl_client(&server.url(), "alice", "made-up-pass");

        let rime_dir = make_rime_dir(&root, "pc-0009");
        let (device, sync_dir) = rime_installation(&rime_dir).unwrap();
        let mozc = root.join("mozc");
        fs::create_dir_all(&mozc).unwrap();
        let db = mozc.join("user_dictionary.db");
        let mine = "# SebType mozc_learned 1\nもふしゃ\t模符社\t100\n".as_bytes();
        fs::write(mozc.join(LEARNED_FILE), mine).unwrap();

        assert_eq!(
            push(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            3
        );
        assert_eq!(
            client
                .request("GET", "/v1/files/pc-0009/mozc_learned.txt", None)
                .unwrap(),
            mine
        );
        assert_eq!(
            push(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            0
        );

        let phone = "# SebType mozc_learned 1\nぷるしゃ\t普留社\t90\n".as_bytes();
        client
            .request("PUT", "/v1/files/phone-0010/mozc_learned.txt", Some(phone))
            .unwrap();
        assert_eq!(
            pull(&client, &device, &sync_dir, None, None).unwrap(),
            PullCounts::default()
        );
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 0,
                rime_words: 0,
                learned: 1,
            }
        );
        assert_eq!(
            fs::read(mozc.join(LEARNED_DIR).join("phone-0010.txt")).unwrap(),
            phone
        );
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts::default()
        );

        // One past MAX_LEARNED isn't downloaded at all.
        let mut big = b"# SebType mozc_learned 1\n".to_vec();
        big.extend(std::iter::repeat_n(b'x', MAX_LEARNED as usize));
        client
            .request("PUT", "/v1/files/phone-0011/mozc_learned.txt", Some(&big))
            .unwrap();
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts::default()
        );
        assert!(!mozc.join(LEARNED_DIR).join("phone-0011.txt").exists());

        // Old server from before #409 rejects mozc_learned.txt with 404: push still succeeds.
        let mut updated = mine.to_vec();
        updated.extend_from_slice("もふしゃ\t模府社\t200\n".as_bytes());
        fs::write(mozc.join(LEARNED_FILE), &updated).unwrap();
        struct Pre409Transport(CurlTransport);
        impl HttpTransport for Pre409Transport {
            fn request(
                &self,
                method: &str,
                path: &str,
                body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                if method == "PUT" && path.ends_with(LEARNED_FILE) {
                    return Ok(HttpResponse {
                        status: 404,
                        body: b"not found\n".to_vec(),
                    });
                }
                self.0.request(method, path, body)
            }
        }
        let pre409 = Client::with_transport(Pre409Transport(CurlTransport::new(
            &server.url(),
            "alice",
            "made-up-pass",
        )));
        assert_eq!(
            push(&pre409, &device, &sync_dir, Some(&db), None).unwrap(),
            0
        );
        assert_eq!(
            client
                .request("GET", "/v1/files/pc-0009/mozc_learned.txt", None)
                .unwrap(),
            mine
        );

        // Rime's installation made anew, Mozc's folder kept: old ID in mozc_learned.own is not pulled.
        let rime_new = make_rime_dir(&root, "pc-0012");
        let (dev2, sync2) = rime_installation(&rime_new).unwrap();
        assert_eq!(
            pull(&client, &dev2, &sync2, Some(&db), None)
                .unwrap()
                .learned,
            0
        );
        assert!(!mozc.join(LEARNED_DIR).join("pc-0009.txt").exists());
        push(&client, &dev2, &sync2, Some(&db), None).unwrap();
        assert_eq!(
            fs::read_to_string(mozc.join(OWN_LEARNED)).unwrap(),
            "pc-0009\npc-0012\n"
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_classifies_live_untrusted_https_cert_as_tls() {
        let root = temp_dir("live-tls");
        let cert = root.join("cert.pem");
        let key = root.join("key.pem");
        let ok = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=127.0.0.1",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-keyout",
            ])
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let data = root.join("server");
        sebtype_sync::add_user(&data, "alice", "made-up-pass").unwrap();
        let tls = sebtype_sync::load_tls_config(&cert, &key).unwrap();
        let mut opts = sebtype_sync::ServerOptions::new(data);
        opts.port = 0;
        opts.tls = Some(tls);
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        let server = sebtype_sync::ServerHandle::start(opts).unwrap();

        assert_eq!(
            check(&curl_client_with_max_time(
                &server.url(),
                "alice",
                "made-up-pass",
                5
            )),
            Check::Tls
        );
        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn curl_transport_routes_through_injected_system_proxy() {
        let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let seen_req = Arc::new(Mutex::new(String::new()));
        let seen_bg = Arc::clone(&seen_req);
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = proxy_listener.accept() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() {
                    *seen_bg.lock().unwrap() = line.trim().to_string();
                }
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let body = b"{\"files\":[]}";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let transport = CurlTransport::new("http://sync.invalid", "alice", "made-up-pass")
            .with_max_time(5)
            .with_proxy_decision(proxy::ProxyDecision::UseSystem(proxy::ResolvedProxy {
                proxy_url: Some(format!("http://{proxy_addr}")),
                no_proxy: None,
            }));
        let client = Client::with_transport(transport);
        assert_eq!(check(&client), Check::Connected);
        let _ = handle.join();
        assert!(
            seen_req
                .lock()
                .unwrap()
                .starts_with("GET http://sync.invalid/v1/files HTTP/"),
            "proxy saw: {:?}",
            *seen_req.lock().unwrap()
        );
    }

    #[test]
    fn curl_transport_rejects_unvalidated_saved_server_urls() {
        for bad in [
            "http://127.0.0.1:80@evil.com",
            "http://example.com",
            "https://user:pass@sync.example.com",
            "http://127.0.0.1:0",
        ] {
            let client = curl_client(bad, "alice", "secret-pass");
            assert_eq!(check(&client), Check::Unreachable, "{bad}");
        }
    }
}
