//! OS system proxy detection for Configurator update checks and downloads (#862).
//!
//! `curl` only honors proxy environment variables (`HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`,
//! `http_proxy`, `ALL_PROXY`, `all_proxy`, `NO_PROXY`, `no_proxy`) and ignores OS proxy settings.
//! This module resolves the OS system proxy when no explicit proxy environment variable is set for
//! the target URL's scheme:
//! - **Windows:** WinHTTP (`WinHttpGetIEProxyConfigForCurrentUser`, `WinHttpGetProxyForUrl` for
//!   PAC / WPAD, and `WinHttpGetDefaultProxyConfiguration` fallback) via direct FFI (`winhttp.dll`).
//! - **Linux:** KDE (`kioslaverc`), GNOME (`gsettings org.gnome.system.proxy`), and D-Bus
//!   (`org.freedesktop.portal.ProxyResolver` / `org.pacrunner`, checked with `NameHasOwner` first
//!   so headless sessions never trigger D-Bus activation).
//!
//! Explicit proxy environment variables always take precedence, and loopback URLs (`127.0.0.1`,
//! `localhost`, `::1`) are never auto-routed through an OS system proxy so local tests continue to
//! talk directly to `127.0.0.1`.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    process::Command,
};

/// Parsed scheme, host, and port of a target HTTP/HTTPS URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlTarget {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

/// Proxy settings to inject into a child `curl` process.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ResolvedProxy {
    /// Proxy URL for curl (e.g. `http://127.0.0.1:7890`, `socks5h://127.0.0.1:7891`).
    pub proxy_url: Option<String>,
    /// Comma-separated `NO_PROXY` list passed alongside `proxy_url` so redirects also respect
    /// bypass rules.
    pub no_proxy: Option<String>,
}

/// Outcome of deciding how `curl` should reach a target URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyDecision {
    /// Explicit proxy environment variables are already set for this scheme; let `curl` use them
    /// untouched.
    UseEnvironment,
    /// Connect directly (no proxy configured, target is loopback, or target matched bypass rules).
    Direct,
    /// Inject these OS-detected proxy settings into `curl`'s child environment.
    UseSystem(ResolvedProxy),
}

/// Parsed desktop proxy configuration (shared representation for GNOME and KDE).
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopProxyConfig {
    None,
    Manual {
        proxy_url: Option<String>,
        bypass_rules: Vec<String>,
        reversed_bypass: bool,
    },
    Auto {
        #[allow(dead_code)]
        pac_url: Option<String>,
    },
    EnvVars {
        http_var: Option<String>,
        https_var: Option<String>,
        socks_var: Option<String>,
        no_proxy_var: Option<String>,
    },
}

/// Resolves OS system proxy settings for `url` and applies them to `cmd`'s child environment when
/// no explicit proxy environment variable is set for `url`'s scheme.
pub fn apply_to_curl(cmd: &mut Command, url: &str) {
    if let ProxyDecision::UseSystem(resolved) = resolve_for_url(url) {
        apply_resolved_to_curl(cmd, url, &resolved);
    }
}

/// Applies a resolved system proxy to `cmd` via child process environment variables so proxy
/// credentials never appear on the process command line.
pub fn apply_resolved_to_curl(cmd: &mut Command, url: &str, resolved: &ResolvedProxy) {
    let Some(proxy_url) = resolved.proxy_url.as_deref() else {
        return;
    };
    if url.starts_with("https://") {
        #[cfg(not(windows))]
        cmd.env("https_proxy", proxy_url);
        cmd.env("HTTPS_PROXY", proxy_url);
    } else if url.starts_with("http://") {
        #[cfg(not(windows))]
        cmd.env("http_proxy", proxy_url);
        cmd.env("HTTP_PROXY", proxy_url);
    } else {
        return;
    }
    if let Some(no_proxy) = resolved.no_proxy.as_deref() {
        if !no_proxy.is_empty() {
            #[cfg(not(windows))]
            cmd.env("no_proxy", no_proxy);
            cmd.env("NO_PROXY", no_proxy);
        }
    }
}

/// Redacts embedded URL credentials (`scheme://user:pass@host` -> `scheme://***@host`) from error
/// messages so proxy passwords are never shown in UI errors or logs.
pub fn sanitize_error(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(sep) = rest.find("://") {
        let after_sep = sep + 3;
        out.push_str(&rest[..after_sep]);
        let tail = &rest[after_sep..];
        // Authority ends at the first path/query/fragment delimiter, quote, or whitespace.
        let auth_end = tail
            .find(|c: char| {
                matches!(
                    c,
                    '/' | '?' | '#' | '\'' | '"' | '`' | '<' | '>' | ')' | ','
                ) || c.is_whitespace()
            })
            .unwrap_or(tail.len());
        let auth = &tail[..auth_end];
        if let Some(at) = auth.rfind('@') {
            out.push_str("***");
            out.push_str(&auth[at..]);
        } else {
            out.push_str(auth);
        }
        rest = &tail[auth_end..];
    }
    out.push_str(rest);
    out
}

/// Parses `http://` or `https://` target URLs into lowercase scheme, host (without IPv6 brackets),
/// and port.
pub fn parse_url_target(url: &str) -> Option<UrlTarget> {
    let (raw_scheme, rest) = url.split_once("://")?;
    let scheme = raw_scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hp)| hp)
        .trim();
    if host_port.is_empty() {
        return None;
    }
    let (host, port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let (addr, tail) = after_open.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        let port = if tail.is_empty() {
            default_port
        } else {
            let p = tail.strip_prefix(':')?;
            p.parse::<u16>().ok()?
        };
        (addr.to_ascii_lowercase(), port)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        if !h.contains(':') {
            let port = p.parse::<u16>().ok()?;
            if h.is_empty() {
                return None;
            }
            (h.to_ascii_lowercase(), port)
        } else {
            (host_port.to_ascii_lowercase(), default_port)
        }
    } else {
        (host_port.to_ascii_lowercase(), default_port)
    };
    Some(UrlTarget { scheme, host, port })
}

/// True for `localhost`, `*.localhost`, `127.0.0.0/8`, and `::1`.
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if h == "localhost" || h.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = h.parse::<Ipv4Addr>() {
        return ip.is_loopback();
    }
    if let Ok(ip) = h.parse::<Ipv6Addr>() {
        return ip.is_loopback();
    }
    false
}

/// Resolves the proxy decision for `url` using the process environment and OS proxy settings.
pub fn resolve_for_url(url: &str) -> ProxyDecision {
    resolve_for_url_with(url, |k| std::env::var(k).ok(), detect_os_proxy)
}

/// Core proxy resolution logic parameterized by environment lookup and OS proxy provider so unit
/// tests can verify precedence, bypass rules, and OS integration without mutating global env vars.
pub fn resolve_for_url_with<E, O>(url: &str, get_env: E, detect_os: O) -> ProxyDecision
where
    E: Fn(&str) -> Option<String>,
    O: Fn(&UrlTarget, &str, &dyn Fn(&str) -> Option<String>) -> Option<ResolvedProxy>,
{
    let Some(target) = parse_url_target(url) else {
        return ProxyDecision::Direct;
    };
    if has_explicit_env_proxy(&target.scheme, &get_env) {
        return ProxyDecision::UseEnvironment;
    }
    if is_loopback_host(&target.host) {
        return ProxyDecision::Direct;
    }
    let env_no_proxy = env_no_proxy_value(&get_env);
    if let Some(ref np) = env_no_proxy {
        let rules = split_bypass_list(np);
        if matches_bypass_list(&target, &rules) {
            return ProxyDecision::Direct;
        }
    }
    match detect_os(&target, url, &get_env) {
        Some(mut resolved) if resolved.proxy_url.is_some() => {
            if let Some(ref np) = env_no_proxy {
                resolved.no_proxy = merge_no_proxy(Some(np.as_str()), resolved.no_proxy.as_deref());
            }
            ProxyDecision::UseSystem(resolved)
        }
        _ => ProxyDecision::Direct,
    }
}

/// Returns true if an explicit proxy environment variable applies to `scheme`.
pub fn has_explicit_env_proxy(scheme: &str, get_env: impl Fn(&str) -> Option<String>) -> bool {
    let vars: &[&str] = match scheme {
        "https" => &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"],
        "http" => &["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"],
        _ => &["all_proxy", "ALL_PROXY"],
    };
    vars.iter()
        .any(|k| get_env(k).is_some_and(|v| !v.trim().is_empty()))
}

fn env_no_proxy_value(get_env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    for k in ["no_proxy", "NO_PROXY"] {
        if let Some(v) = get_env(k) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Splits a comma-, semicolon-, or whitespace-separated bypass list into trimmed non-empty rules.
pub fn split_bypass_list(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Returns true if `target` matches any entry in `rules` (Windows `ProxyOverride`, GNOME
/// `ignore-hosts`, KDE `NoProxyFor`, or `NO_PROXY`).
pub fn matches_bypass_list(target: &UrlTarget, rules: &[String]) -> bool {
    rules.iter().any(|r| matches_bypass_rule(target, r))
}

fn matches_bypass_rule(target: &UrlTarget, raw_rule: &str) -> bool {
    let rule = raw_rule.trim();
    if rule.is_empty() {
        return false;
    }
    if rule == "*" {
        return true;
    }
    // Windows WinINET special token "do not bypass loopback" is not a positive bypass rule.
    if rule.eq_ignore_ascii_case("<-loopback>") {
        return false;
    }
    // Windows WinINET `<local>` bypasses dotless hostnames (intranet) and loopback addresses.
    if rule.eq_ignore_ascii_case("<local>") {
        return !target.host.contains('.') || is_loopback_host(&target.host);
    }

    // Optional scheme prefix (e.g. `http://*.internal` or `https://example.com`).
    let rule = if let Some((scheme, rest)) = rule.split_once("://") {
        if !scheme.eq_ignore_ascii_case(&target.scheme) {
            return false;
        }
        // Strip any trailing path if someone wrote `http://example.com/`.
        rest.split('/').next().unwrap_or("")
    } else {
        rule
    };
    if rule.is_empty() {
        return false;
    }

    // Optional `:port` suffix (careful with IPv6 literals and CIDR blocks).
    let (pattern_host, rule_port) = split_rule_host_port(rule);
    if let Some(port) = rule_port {
        if target.port != port {
            return false;
        }
    }
    let pattern = pattern_host.to_ascii_lowercase();
    if pattern.is_empty() {
        return false;
    }

    // CIDR block (IPv4 or IPv6): e.g. `127.0.0.0/8`, `10.0.0.0/8`, `fe80::/10`.
    if let Some((net_str, prefix_str)) = pattern.split_once('/') {
        return matches_cidr(&target.host, net_str, prefix_str);
    }

    // Wildcard pattern (e.g. `*.github.com`, `127.*`, `192.168.*`).
    if pattern.contains('*') {
        return glob_match(&pattern, &target.host);
    }

    // Leading dot domain suffix (`.example.com` matches `example.com` and `a.example.com`).
    if let Some(domain) = pattern.strip_prefix('.') {
        return !domain.is_empty()
            && (target.host == domain || target.host.ends_with(&format!(".{domain}")));
    }

    // Exact host or canonical IP equality.
    if target.host == pattern {
        return true;
    }
    if let (Ok(t_ip), Ok(p_ip)) = (target.host.parse::<IpAddr>(), pattern.parse::<IpAddr>()) {
        return t_ip == p_ip;
    }
    // Plain hostname suffix match (e.g. `github.com` matches `api.github.com`), never for IPs.
    if pattern.parse::<IpAddr>().is_err() && target.host.ends_with(&format!(".{pattern}")) {
        return true;
    }
    false
}

fn split_rule_host_port(rule: &str) -> (&str, Option<u16>) {
    if let Some(after_open) = rule.strip_prefix('[') {
        if let Some((addr, tail)) = after_open.split_once(']') {
            let port = tail.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
            return (addr, port);
        }
    }
    if !rule.contains('/') {
        if let Some((h, p)) = rule.rsplit_once(':') {
            if !h.contains(':') {
                if let Ok(port) = p.parse::<u16>() {
                    return (h, Some(port));
                }
            }
        }
    }
    (rule, None)
}

fn matches_cidr(target_host: &str, net_str: &str, prefix_str: &str) -> bool {
    let Ok(prefix) = prefix_str.parse::<u32>() else {
        return false;
    };
    let net_clean = net_str.trim_matches(['[', ']']);
    match (target_host.parse::<IpAddr>(), net_clean.parse::<IpAddr>()) {
        (Ok(IpAddr::V4(target_ip)), Ok(IpAddr::V4(net_ip))) => {
            if prefix > 32 {
                return false;
            }
            if prefix == 0 {
                return true;
            }
            let mask = !0u32 << (32 - prefix);
            (u32::from(target_ip) & mask) == (u32::from(net_ip) & mask)
        }
        (Ok(IpAddr::V6(target_ip)), Ok(IpAddr::V6(net_ip))) => {
            if prefix > 128 {
                return false;
            }
            if prefix == 0 {
                return true;
            }
            let mask = !0u128 << (128 - prefix);
            (u128::from(target_ip) & mask) == (u128::from(net_ip) & mask)
        }
        _ => false,
    }
}

/// Linear-time wildcard matcher for `*` in bypass patterns (case-normalized by caller).
fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_p: Option<usize> = None;
    let mut star_t = 0usize;
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Converts OS bypass rules to a curl-compatible comma-separated `NO_PROXY` string so HTTP
/// redirects to other hosts also respect bypass rules.
pub fn to_curl_no_proxy(rules: &[String]) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |item: String| {
        if !item.is_empty() && !out.iter().any(|existing| existing.eq_ignore_ascii_case(&item)) {
            out.push(item);
        }
    };
    for raw in rules {
        let r = raw.trim();
        if r.is_empty() || r.eq_ignore_ascii_case("<-loopback>") {
            continue;
        }
        if r == "*" {
            return Some("*".to_string());
        }
        if r.eq_ignore_ascii_case("<local>") {
            push_unique("localhost".to_string());
            push_unique("127.0.0.1".to_string());
            push_unique("::1".to_string());
            continue;
        }
        // Strip optional scheme prefix.
        let r = r
            .split_once("://")
            .map_or(r, |(_, rest)| rest.split('/').next().unwrap_or(""));
        // curl's NO_PROXY does not support CIDR blocks.
        if r.contains('/') {
            continue;
        }
        if let Some(suffix) = r.strip_prefix("*.") {
            if !suffix.is_empty() && !suffix.contains('*') {
                push_unique(format!(".{suffix}"));
            }
            continue;
        }
        // Skip arbitrary globs like `127.*` that curl does not expand.
        if r.contains('*') {
            continue;
        }
        push_unique(r.to_string());
    }
    (!out.is_empty()).then(|| out.join(","))
}

fn merge_no_proxy(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for src in [a, b].into_iter().flatten() {
        for item in src.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if item == "*" {
                return Some("*".to_string());
            }
            if !out.iter().any(|e| e.eq_ignore_ascii_case(item)) {
                out.push(item.to_string());
            }
        }
    }
    (!out.is_empty()).then(|| out.join(","))
}

/// Normalizes a raw proxy endpoint into a curl-compatible URL (`http://`, `https://`,
/// `socks5h://`, or `socks4a://`), rejecting unknown schemes, port 0, and control characters.
pub fn normalize_proxy_url(raw: &str, default_scheme: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }

    let (scheme, authority) = if let Some((raw_scheme, rest)) = trimmed.split_once("://") {
        let mapped = match raw_scheme.to_ascii_lowercase().as_str() {
            "http" => "http",
            "https" => "https",
            "socks" | "socks5" | "socks5h" => "socks5h",
            "socks4" | "socks4a" => "socks4a",
            _ => return None,
        };
        (mapped, rest.trim_end_matches('/'))
    } else {
        (default_scheme, trimmed)
    };

    if authority.is_empty() || authority.contains(['/', '?', '#']) {
        return None;
    }

    let (userinfo, host_port) = match authority.rsplit_once('@') {
        Some((u, hp)) => (Some(u), hp),
        None => (None, authority),
    };
    if host_port.is_empty() {
        return None;
    }

    let formatted_host_port = validate_and_format_host_port(host_port)?;
    match userinfo {
        Some(u) if !u.is_empty() => Some(format!("{scheme}://{u}@{formatted_host_port}")),
        _ => Some(format!("{scheme}://{formatted_host_port}")),
    }
}

fn validate_and_format_host_port(host_port: &str) -> Option<String> {
    if let Some(after_open) = host_port.strip_prefix('[') {
        let (addr, tail) = after_open.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        if tail.is_empty() {
            return Some(format!("[{addr}]"));
        }
        let port = tail.strip_prefix(':')?.parse::<u16>().ok()?;
        if port == 0 {
            return None;
        }
        return Some(format!("[{addr}]:{port}"));
    }
    let colons = host_port.bytes().filter(|&b| b == b':').count();
    if colons == 0 {
        return Some(host_port.to_string());
    }
    if colons == 1 {
        let (host, port_str) = host_port.split_once(':')?;
        if host.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        if port == 0 {
            return None;
        }
        return Some(format!("{host}:{port}"));
    }
    // Bare IPv6 address without brackets (e.g. `::1`).
    if host_port.parse::<Ipv6Addr>().is_ok() {
        return Some(format!("[{host_port}]"));
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn format_host_and_port(host: &str, port: u16) -> Option<String> {
    if host.chars().any(char::is_control) {
        return None;
    }
    let host = host.trim();
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return None;
    }
    if host.contains("://") {
        // Host already includes a scheme; append port only if missing and non-zero.
        let (scheme, rest) = host.split_once("://")?;
        let rest = rest.trim_end_matches('/');
        if rest.is_empty() {
            return None;
        }
        let hp = rest.rsplit_once('@').map_or(rest, |(_, hp)| hp);
        let has_port = if let Some(after_open) = hp.strip_prefix('[') {
            after_open.split_once(']').is_some_and(|(_, t)| t.starts_with(':'))
        } else {
            hp.bytes().filter(|&b| b == b':').count() == 1
        };
        if has_port || port == 0 {
            return Some(format!("{scheme}://{rest}"));
        }
        let formatted = if hp.parse::<Ipv6Addr>().is_ok() {
            match rest.rsplit_once('@') {
                Some((u, _)) => format!("{u}@[{hp}]:{port}"),
                None => format!("[{hp}]:{port}"),
            }
        } else {
            format!("{rest}:{port}")
        };
        return Some(format!("{scheme}://{formatted}"));
    }

    // Bare host (possibly already `host:port` or `[ipv6]:port`).
    let has_port = if let Some(after_open) = host.strip_prefix('[') {
        after_open.split_once(']').is_some_and(|(_, t)| t.starts_with(':'))
    } else {
        host.bytes().filter(|&b| b == b':').count() == 1
    };
    if has_port {
        return Some(host.to_string());
    }
    if port == 0 {
        return None;
    }
    if host.starts_with('[') || !host.contains(':') {
        Some(format!("{host}:{port}"))
    } else {
        Some(format!("[{host}]:{port}"))
    }
}

#[cfg(any(target_os = "linux", test))]
fn percent_encode_userinfo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

/// Parses a PAC `FindProxyForURL` result string (e.g. `"PROXY 127.0.0.1:7890; DIRECT"`,
/// `"SOCKS5 127.0.0.1:1080"`, `"DIRECT"`).
///
/// Returns:
/// - `Some(Some(proxy_url))` when a proxy directive is selected
/// - `Some(None)` when `DIRECT` is selected
/// - `None` when the string contains no valid directive
pub fn parse_pac_result(pac: &str) -> Option<Option<String>> {
    for part in pac.split(';') {
        let entry = part.trim();
        if entry.is_empty() {
            continue;
        }
        if entry.eq_ignore_ascii_case("DIRECT") {
            return Some(None);
        }
        let mut words = entry.split_whitespace();
        let Some(kind) = words.next() else {
            continue;
        };
        let Some(addr) = words.next() else {
            continue;
        };
        let default_scheme = match kind.to_ascii_uppercase().as_str() {
            "PROXY" | "HTTP" => "http",
            "HTTPS" => "https",
            "SOCKS" | "SOCKS5" => "socks5h",
            "SOCKS4" => "socks4a",
            _ => continue,
        };
        if let Some(url) = normalize_proxy_url(addr, default_scheme) {
            return Some(Some(url));
        }
    }
    None
}

/// Parses Windows WinINET / WinHTTP `ProxyServer` strings for `target_scheme` (`"https"` or
/// `"http"`).
///
/// Handles:
/// - Single proxy: `"127.0.0.1:7890"`, `"http://127.0.0.1:7890"`, `"socks5://127.0.0.1:7891"`
/// - Protocol-specific lists: `"http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891"`
///   (note: `https=host:port` uses HTTP CONNECT `http://host:port`, NOT TLS-to-proxy, unless the
///   value explicitly specifies `https://`)
/// - Fallback proxy lists from `WinHttpGetProxyForUrl`: `"127.0.0.1:7890;127.0.0.1:7891"` or
///   space-separated `"127.0.0.1:7890 127.0.0.1:7891"`
#[cfg(any(windows, test))]
pub fn parse_windows_proxy_server(proxy_server: &str, target_scheme: &str) -> Option<String> {
    let trimmed = proxy_server.trim();
    if trimmed.is_empty() {
        return None;
    }

    // If WinHTTP returned a PAC-style directive string (e.g. `PROXY 127.0.0.1:7890; DIRECT`),
    // parse it with PAC semantics.
    let first_word = trimmed
        .split([';', ' ', '\t'])
        .find(|s| !s.is_empty())
        .unwrap_or("");
    if matches!(
        first_word.to_ascii_uppercase().as_str(),
        "DIRECT" | "PROXY" | "HTTPS" | "SOCKS" | "SOCKS4" | "SOCKS5"
    ) && !trimmed.contains('=')
    {
        return parse_pac_result(trimmed).flatten();
    }

    let mut http_proxy: Option<String> = None;
    let mut https_proxy: Option<String> = None;
    let mut socks_proxy: Option<String> = None;
    let mut default_proxy: Option<String> = None;

    for token in trimmed.split(|c: char| c == ';' || c.is_whitespace()) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        // Distinguish `scheme=value` from URLs containing `=` in userinfo/query.
        if let Some((key, val)) = token.split_once('=') {
            if !key.is_empty() && !key.contains([':', '/', '@']) {
                match key.to_ascii_lowercase().as_str() {
                    "http" => {
                        if http_proxy.is_none() {
                            http_proxy = normalize_proxy_url(val, "http");
                        }
                    }
                    "https" => {
                        if https_proxy.is_none() {
                            https_proxy = normalize_proxy_url(val, "http");
                        }
                    }
                    "socks" | "socks5" | "socks5h" => {
                        if socks_proxy.is_none() {
                            socks_proxy = normalize_proxy_url(val, "socks5h");
                        }
                    }
                    "socks4" | "socks4a" => {
                        if socks_proxy.is_none() {
                            socks_proxy = normalize_proxy_url(val, "socks4a");
                        }
                    }
                    _ => {}
                }
                continue;
            }
        }
        if default_proxy.is_none() {
            default_proxy = normalize_proxy_url(token, "http");
        }
    }

    match target_scheme {
        "https" => https_proxy.or(default_proxy).or(socks_proxy),
        "http" => http_proxy.or(default_proxy).or(socks_proxy),
        _ => default_proxy.or(socks_proxy),
    }
}

/// Evaluates Windows `ProxyServer` + `ProxyOverride` for `target`.
#[cfg(any(windows, test))]
pub fn resolve_windows_manual(
    target: &UrlTarget,
    proxy_server: &str,
    proxy_bypass: Option<&str>,
) -> Option<ResolvedProxy> {
    let bypass_rules = proxy_bypass.map(split_bypass_list).unwrap_or_default();
    if matches_bypass_list(target, &bypass_rules) {
        return None;
    }
    let proxy_url = parse_windows_proxy_server(proxy_server, &target.scheme)?;
    Some(ResolvedProxy {
        proxy_url: Some(proxy_url),
        no_proxy: to_curl_no_proxy(&bypass_rules),
    })
}

/// Parses `gsettings list-recursively org.gnome.system.proxy` output into a `DesktopProxyConfig`.
#[cfg(any(target_os = "linux", test))]
pub fn parse_gsettings_output(stdout: &str, target_scheme: &str) -> DesktopProxyConfig {
    let mut mode = String::new();
    let mut autoconfig_url = String::new();
    let mut ignore_hosts: Vec<String> = Vec::new();
    let mut use_same_proxy = false;

    let mut http_host = String::new();
    let mut http_port: u16 = 0;
    let mut http_use_auth = false;
    let mut http_user = String::new();
    let mut http_pass = String::new();

    let mut https_host = String::new();
    let mut https_port: u16 = 0;

    let mut socks_host = String::new();
    let mut socks_port: u16 = 0;

    for line in stdout.lines() {
        let line = line.trim();
        let Some((schema, rest)) = line.split_once(' ') else {
            continue;
        };
        let Some((key, val)) = rest.trim_start().split_once(' ') else {
            continue;
        };
        let val = val.trim();
        match (schema, key) {
            ("org.gnome.system.proxy", "mode") => {
                mode = parse_gvariant_string(val).unwrap_or_default();
            }
            ("org.gnome.system.proxy", "autoconfig-url") => {
                autoconfig_url = parse_gvariant_string(val).unwrap_or_default();
            }
            ("org.gnome.system.proxy", "ignore-hosts") => {
                ignore_hosts = parse_gvariant_string_array(val);
            }
            ("org.gnome.system.proxy", "use-same-proxy") => {
                use_same_proxy = val == "true";
            }
            ("org.gnome.system.proxy.http", "host") => {
                http_host = parse_gvariant_string(val).unwrap_or_default();
            }
            ("org.gnome.system.proxy.http", "port") => {
                http_port = val.parse().unwrap_or(0);
            }
            ("org.gnome.system.proxy.http", "use-authentication") => {
                http_use_auth = val == "true";
            }
            ("org.gnome.system.proxy.http", "authentication-user") => {
                http_user = parse_gvariant_string(val).unwrap_or_default();
            }
            ("org.gnome.system.proxy.http", "authentication-password") => {
                http_pass = parse_gvariant_string(val).unwrap_or_default();
            }
            ("org.gnome.system.proxy.https", "host") => {
                https_host = parse_gvariant_string(val).unwrap_or_default();
            }
            ("org.gnome.system.proxy.https", "port") => {
                https_port = val.parse().unwrap_or(0);
            }
            ("org.gnome.system.proxy.socks", "host") => {
                socks_host = parse_gvariant_string(val).unwrap_or_default();
            }
            ("org.gnome.system.proxy.socks", "port") => {
                socks_port = val.parse().unwrap_or(0);
            }
            _ => {}
        }
    }

    match mode.as_str() {
        "manual" => {
            let build_http = || -> Option<String> {
                let hp = format_host_and_port(&http_host, http_port)?;
                let mut url = normalize_proxy_url(&hp, "http")?;
                if http_use_auth && !http_user.is_empty() {
                    if let Some((scheme, rest)) = url.split_once("://") {
                        if !rest.contains('@') {
                            let user = percent_encode_userinfo(&http_user);
                            let auth = if http_pass.is_empty() {
                                user
                            } else {
                                format!("{user}:{}", percent_encode_userinfo(&http_pass))
                            };
                            url = format!("{scheme}://{auth}@{rest}");
                        }
                    }
                }
                Some(url)
            };
            let build_https = || -> Option<String> {
                let hp = format_host_and_port(&https_host, https_port)?;
                normalize_proxy_url(&hp, "http")
            };
            let build_socks = || -> Option<String> {
                let hp = format_host_and_port(&socks_host, socks_port)?;
                normalize_proxy_url(&hp, "socks5h")
            };

            let proxy_url = match target_scheme {
                "https" => {
                    if use_same_proxy {
                        build_http().or_else(build_https).or_else(build_socks)
                    } else {
                        build_https().or_else(build_socks)
                    }
                }
                "http" => build_http().or_else(build_socks),
                _ => build_socks(),
            };
            DesktopProxyConfig::Manual {
                proxy_url,
                bypass_rules: ignore_hosts,
                reversed_bypass: false,
            }
        }
        "auto" => {
            let trimmed = autoconfig_url.trim();
            DesktopProxyConfig::Auto {
                pac_url: (!trimmed.is_empty()).then(|| trimmed.to_string()),
            }
        }
        _ => DesktopProxyConfig::None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_gvariant_string(input: &str) -> Option<String> {
    let s = input.trim();
    let quote = s.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let inner = s.strip_prefix(quote)?.strip_suffix(quote)?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

#[cfg(any(target_os = "linux", test))]
fn parse_gvariant_string_array(input: &str) -> Vec<String> {
    let s = input.trim();
    let s = s.strip_prefix("@as").map_or(s, str::trim);
    let Some(inner) = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == '\'' || c == '"' {
            let quote = c;
            chars.next();
            let mut item = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        item.push(esc);
                    }
                } else if ch == quote {
                    break;
                } else {
                    item.push(ch);
                }
            }
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        } else {
            chars.next();
        }
    }
    out
}

/// Parses KDE's `kioslaverc` `[Proxy Settings]` section into a `DesktopProxyConfig`.
#[cfg(any(target_os = "linux", test))]
pub fn parse_kioslaverc(content: &str, target_scheme: &str) -> DesktopProxyConfig {
    let mut in_proxy_section = false;
    let mut proxy_type: i32 = 0;
    let mut http_raw = String::new();
    let mut https_raw = String::new();
    let mut socks_raw = String::new();
    let mut no_proxy_raw = String::new();
    let mut reversed = false;
    let mut pac_script = String::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = &line[1..line.len() - 1];
            // KDE may append `[$i]` for immutable system-wide config groups.
            in_proxy_section = section == "Proxy Settings"
                || section.starts_with("Proxy Settings][");
            continue;
        }
        if !in_proxy_section {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "ProxyType" => proxy_type = val.parse().unwrap_or(0),
            "httpProxy" => http_raw = val.to_string(),
            "httpsProxy" => https_raw = val.to_string(),
            "socksProxy" => socks_raw = val.to_string(),
            "NoProxyFor" => no_proxy_raw = val.to_string(),
            "ReversedException" => {
                reversed = val.eq_ignore_ascii_case("true") || val == "1";
            }
            "Proxy Config Script" => pac_script = val.to_string(),
            _ => {}
        }
    }

    match proxy_type {
        1 => {
            let http = parse_kde_proxy_value(&http_raw, "http");
            let https = parse_kde_proxy_value(&https_raw, "http");
            let socks = parse_kde_proxy_value(&socks_raw, "socks5h");
            let proxy_url = match target_scheme {
                "https" => https.or(socks),
                "http" => http.or(socks),
                _ => socks,
            };
            DesktopProxyConfig::Manual {
                proxy_url,
                bypass_rules: split_bypass_list(&no_proxy_raw),
                reversed_bypass: reversed,
            }
        }
        2 => {
            let trimmed = pac_script.trim();
            DesktopProxyConfig::Auto {
                pac_url: (!trimmed.is_empty()).then(|| trimmed.to_string()),
            }
        }
        3 => DesktopProxyConfig::Auto { pac_url: None },
        4 => {
            let non_empty = |s: String| {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_string())
            };
            DesktopProxyConfig::EnvVars {
                http_var: non_empty(http_raw),
                https_var: non_empty(https_raw),
                socks_var: non_empty(socks_raw),
                no_proxy_var: non_empty(no_proxy_raw),
            }
        }
        _ => DesktopProxyConfig::None,
    }
}

/// Parses a single KDE `kioslaverc` proxy entry, handling both space-separated (`http://127.0.0.1 7890`)
/// and colon-separated (`http://127.0.0.1:7890`, `127.0.0.1:7890`) host/port formats.
#[cfg(any(target_os = "linux", test))]
pub fn parse_kde_proxy_value(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // KDE Plasma commonly writes `http://127.0.0.1 7890` or `socks://127.0.0.1 7891`.
    if let Some((host_part, port_part)) = trimmed.rsplit_once(char::is_whitespace) {
        let host_part = host_part.trim();
        let port_part = port_part.trim();
        if host_part.is_empty() || host_part.ends_with("://") {
            return None;
        }
        let port: u16 = port_part.parse().ok()?;
        if port == 0 {
            return None;
        }
        let combined = format_host_and_port(host_part, port)?;
        return normalize_proxy_url(&combined, default_scheme);
    }
    normalize_proxy_url(trimmed, default_scheme)
}

/// Parses the URI list returned by `org.freedesktop.portal.ProxyResolver.Lookup`.
///
/// Returns `Some(None)` for `direct://`, `Some(Some(proxy_url))` for a usable proxy URI, or `None`
/// when empty/unusable.
#[cfg(any(target_os = "linux", test))]
pub fn parse_portal_proxy_uris(uris: &[String]) -> Option<Option<String>> {
    for raw in uris {
        let uri = raw.trim();
        if uri.is_empty() {
            continue;
        }
        if uri.eq_ignore_ascii_case("direct://") {
            return Some(None);
        }
        if let Some(url) = normalize_proxy_url(uri, "http") {
            return Some(Some(url));
        }
    }
    None
}

/// Evaluates a parsed `DesktopProxyConfig` against `target` and `get_env` (for KDE `ProxyType=4`),
/// calling `resolve_auto` when the desktop is in PAC/WPAD auto mode.
#[cfg(any(target_os = "linux", test))]
pub fn eval_desktop_config<F>(
    cfg: &DesktopProxyConfig,
    target: &UrlTarget,
    get_env: &dyn Fn(&str) -> Option<String>,
    resolve_auto: F,
) -> Option<Option<ResolvedProxy>>
where
    F: FnOnce() -> Option<Option<String>>,
{
    match cfg {
        DesktopProxyConfig::None => None,
        DesktopProxyConfig::Manual {
            proxy_url,
            bypass_rules,
            reversed_bypass,
        } => {
            let matched = matches_bypass_list(target, bypass_rules);
            let bypassed = if *reversed_bypass { !matched } else { matched };
            if bypassed {
                return Some(None);
            }
            let Some(url) = proxy_url.clone() else {
                return Some(None);
            };
            // Never pass an inverted KDE exception list as curl's NO_PROXY.
            let no_proxy = if *reversed_bypass {
                None
            } else {
                to_curl_no_proxy(bypass_rules)
            };
            Some(Some(ResolvedProxy {
                proxy_url: Some(url),
                no_proxy,
            }))
        }
        DesktopProxyConfig::Auto { .. } => match resolve_auto() {
            Some(Some(url)) => Some(Some(ResolvedProxy {
                proxy_url: Some(url),
                no_proxy: None,
            })),
            Some(None) => Some(None),
            None => None,
        },
        DesktopProxyConfig::EnvVars {
            http_var,
            https_var,
            socks_var,
            no_proxy_var,
        } => {
            let no_proxy_rules = no_proxy_var
                .as_deref()
                .and_then(get_env)
                .map(|v| split_bypass_list(&v))
                .unwrap_or_default();
            if matches_bypass_list(target, &no_proxy_rules) {
                return Some(None);
            }
            let primary_var = match target.scheme.as_str() {
                "https" => https_var.as_deref(),
                "http" => http_var.as_deref(),
                _ => None,
            };
            let proxy_url = primary_var
                .and_then(get_env)
                .and_then(|v| normalize_proxy_url(&v, "http"))
                .or_else(|| {
                    socks_var
                        .as_deref()
                        .and_then(get_env)
                        .and_then(|v| normalize_proxy_url(&v, "socks5h"))
                });
            match proxy_url {
                Some(url) => Some(Some(ResolvedProxy {
                    proxy_url: Some(url),
                    no_proxy: to_curl_no_proxy(&no_proxy_rules),
                })),
                None => None,
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn detect_os_proxy(
    target: &UrlTarget,
    full_url: &str,
    get_env: &dyn Fn(&str) -> Option<String>,
) -> Option<ResolvedProxy> {
    linux_proxy::detect(target, full_url, get_env)
}

#[cfg(windows)]
fn detect_os_proxy(
    target: &UrlTarget,
    full_url: &str,
    _get_env: &dyn Fn(&str) -> Option<String>,
) -> Option<ResolvedProxy> {
    windows_proxy::detect(target, full_url)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn detect_os_proxy(
    _target: &UrlTarget,
    _full_url: &str,
    _get_env: &dyn Fn(&str) -> Option<String>,
) -> Option<ResolvedProxy> {
    None
}

#[cfg(target_os = "linux")]
mod linux_proxy {
    use super::*;
    use std::{fs, path::PathBuf, time::Duration};
    use zbus::blocking::Connection;

    pub fn detect(
        target: &UrlTarget,
        full_url: &str,
        get_env: &dyn Fn(&str) -> Option<String>,
    ) -> Option<ResolvedProxy> {
        let prefer_kde = is_kde_desktop(get_env);
        let configs = if prefer_kde {
            [read_kde(&target.scheme, get_env), read_gnome(&target.scheme)]
        } else {
            [read_gnome(&target.scheme), read_kde(&target.scheme, get_env)]
        };

        let mut portal_queried = false;
        for cfg in &configs {
            if let Some(res) = eval_desktop_config(cfg, target, get_env, || {
                portal_queried = true;
                query_auto_proxy(full_url, &target.host)
            }) {
                return res;
            }
        }

        // Last resort when neither desktop config file is active: ask the portal if it is already
        // running on the session bus.
        if !portal_queried {
            if let Some(Some(url)) = query_portal_proxy_resolver(full_url) {
                return Some(ResolvedProxy {
                    proxy_url: Some(url),
                    no_proxy: None,
                });
            }
        }
        None
    }

    fn is_kde_desktop(get_env: &dyn Fn(&str) -> Option<String>) -> bool {
        if get_env("KDE_FULL_SESSION").is_some_and(|v| !v.is_empty()) {
            return true;
        }
        get_env("XDG_CURRENT_DESKTOP")
            .map(|v| v.to_ascii_lowercase())
            .is_some_and(|d| d.contains("kde") || d.contains("plasma"))
    }

    fn read_kde(scheme: &str, get_env: &dyn Fn(&str) -> Option<String>) -> DesktopProxyConfig {
        let config_dir = get_env("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| get_env("HOME").map(|h| PathBuf::from(h).join(".config")));
        let Some(path) = config_dir.map(|d| d.join("kioslaverc")) else {
            return DesktopProxyConfig::None;
        };
        let Ok(content) = fs::read_to_string(path) else {
            return DesktopProxyConfig::None;
        };
        parse_kioslaverc(&content, scheme)
    }

    fn read_gnome(scheme: &str) -> DesktopProxyConfig {
        let Ok(out) = Command::new("gsettings")
            .args(["list-recursively", "org.gnome.system.proxy"])
            .output()
        else {
            return DesktopProxyConfig::None;
        };
        if !out.status.success() {
            return DesktopProxyConfig::None;
        }
        parse_gsettings_output(&String::from_utf8_lossy(&out.stdout), scheme)
    }

    fn has_owner(conn: &Connection, name: &str) -> bool {
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(name,),
        )
        .ok()
        .and_then(|r| r.body().deserialize::<bool>().ok())
        .unwrap_or(false)
    }

    fn query_auto_proxy(full_url: &str, host: &str) -> Option<Option<String>> {
        query_portal_proxy_resolver(full_url).or_else(|| query_pacrunner(full_url, host))
    }

    /// Queries `org.freedesktop.portal.ProxyResolver.Lookup` over the session bus only when
    /// `org.freedesktop.portal.Desktop` already has an owner (never triggering activation).
    fn query_portal_proxy_resolver(full_url: &str) -> Option<Option<String>> {
        let conn = zbus::blocking::connection::Builder::session()
            .ok()?
            .method_timeout(Duration::from_secs(2))
            .build()
            .ok()?;
        if !has_owner(&conn, "org.freedesktop.portal.Desktop") {
            return None;
        }
        let reply = conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.ProxyResolver"),
                "Lookup",
                &(full_url,),
            )
            .ok()?;
        let uris: Vec<String> = reply.body().deserialize().ok()?;
        parse_portal_proxy_uris(&uris)
    }

    /// Queries `org.pacrunner.Client.FindProxyForURL` on the system or session bus when already
    /// running.
    fn query_pacrunner(full_url: &str, host: &str) -> Option<Option<String>> {
        for builder in [
            zbus::blocking::connection::Builder::system().ok(),
            zbus::blocking::connection::Builder::session().ok(),
        ]
        .into_iter()
        .flatten()
        {
            let Ok(conn) = builder.method_timeout(Duration::from_secs(2)).build() else {
                continue;
            };
            if !has_owner(&conn, "org.pacrunner") {
                continue;
            }
            if let Ok(reply) = conn.call_method(
                Some("org.pacrunner"),
                "/org/pacrunner/client",
                Some("org.pacrunner.Client"),
                "FindProxyForURL",
                &(full_url, host),
            ) {
                if let Ok(pac) = reply.body().deserialize::<String>() {
                    if let Some(res) = parse_pac_result(&pac) {
                        return Some(res);
                    }
                }
            }
        }
        None
    }
}

#[cfg(windows)]
mod windows_proxy {
    use super::*;
    use std::{ffi::c_void, ptr};

    const WINHTTP_ACCESS_TYPE_NO_PROXY: u32 = 1;
    const WINHTTP_ACCESS_TYPE_NAMED_PROXY: u32 = 3;

    const WINHTTP_AUTOPROXY_AUTO_DETECT: u32 = 0x0000_0001;
    const WINHTTP_AUTOPROXY_CONFIG_URL: u32 = 0x0000_0002;
    const WINHTTP_AUTO_DETECT_TYPE_DHCP: u32 = 0x0000_0001;
    const WINHTTP_AUTO_DETECT_TYPE_DNS_A: u32 = 0x0000_0002;

    #[repr(C)]
    struct WinHttpCurrentUserIeProxyConfig {
        f_auto_detect: i32,
        lpsz_auto_config_url: *mut u16,
        lpsz_proxy: *mut u16,
        lpsz_proxy_bypass: *mut u16,
    }

    #[repr(C)]
    struct WinHttpAutoProxyOptions {
        dw_flags: u32,
        dw_auto_detect_flags: u32,
        lpsz_auto_config_url: *const u16,
        lpv_reserved: *mut c_void,
        dw_reserved: u32,
        f_auto_logon_if_challenged: i32,
    }

    #[repr(C)]
    struct WinHttpProxyInfo {
        dw_access_type: u32,
        lpsz_proxy: *mut u16,
        lpsz_proxy_bypass: *mut u16,
    }

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> *mut c_void;
        fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
        fn WinHttpSetTimeouts(
            h_internet: *mut c_void,
            resolve_timeout: i32,
            connect_timeout: i32,
            send_timeout: i32,
            receive_timeout: i32,
        ) -> i32;
        fn WinHttpGetIEProxyConfigForCurrentUser(
            p_proxy_config: *mut WinHttpCurrentUserIeProxyConfig,
        ) -> i32;
        fn WinHttpGetProxyForUrl(
            h_session: *mut c_void,
            lpcwsz_url: *const u16,
            p_auto_proxy_options: *mut WinHttpAutoProxyOptions,
            p_proxy_info: *mut WinHttpProxyInfo,
        ) -> i32;
        fn WinHttpGetDefaultProxyConfiguration(p_proxy_info: *mut WinHttpProxyInfo) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    struct IeProxyConfigGuard(WinHttpCurrentUserIeProxyConfig);
    impl Drop for IeProxyConfigGuard {
        fn drop(&mut self) {
            // SAFETY: Pointers returned by `WinHttpGetIEProxyConfigForCurrentUser` are owned by
            // the caller and must be freed with `GlobalFree` when non-null.
            unsafe {
                if !self.0.lpsz_auto_config_url.is_null() {
                    GlobalFree(self.0.lpsz_auto_config_url.cast());
                }
                if !self.0.lpsz_proxy.is_null() {
                    GlobalFree(self.0.lpsz_proxy.cast());
                }
                if !self.0.lpsz_proxy_bypass.is_null() {
                    GlobalFree(self.0.lpsz_proxy_bypass.cast());
                }
            }
        }
    }

    struct ProxyInfoGuard(WinHttpProxyInfo);
    impl Drop for ProxyInfoGuard {
        fn drop(&mut self) {
            // SAFETY: Pointers returned by `WinHttpGetProxyForUrl` and
            // `WinHttpGetDefaultProxyConfiguration` are freed with `GlobalFree` when non-null.
            unsafe {
                if !self.0.lpsz_proxy.is_null() {
                    GlobalFree(self.0.lpsz_proxy.cast());
                }
                if !self.0.lpsz_proxy_bypass.is_null() {
                    GlobalFree(self.0.lpsz_proxy_bypass.cast());
                }
            }
        }
    }

    struct SessionGuard(*mut c_void);
    impl Drop for SessionGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Handle was opened by `WinHttpOpen`.
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// SAFETY: `ptr` must be null or point to a valid NUL-terminated UTF-16 string.
    unsafe fn read_wide_ptr(ptr: *const u16) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        // SAFETY: Caller guarantees `ptr` is NUL-terminated UTF-16.
        unsafe {
            while *ptr.add(len) != 0 {
                len += 1;
            }
        }
        if len == 0 {
            return None;
        }
        // SAFETY: `ptr` has `len` readable `u16` elements before its NUL terminator.
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(String::from_utf16_lossy(slice))
    }

    enum AutoProxyOutcome {
        Named(String, Option<String>),
        Direct,
        Failed,
    }

    fn query_autoproxy(full_url: &str, pac_url: Option<&str>) -> AutoProxyOutcome {
        let agent = to_wide_z("SebType-Configurator");
        // SAFETY: Valid NUL-terminated UTF-16 agent string, no proxy for the session itself.
        let session = SessionGuard(unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        });
        if session.0.is_null() {
            return AutoProxyOutcome::Failed;
        }
        // Keep PAC/WPAD probes bounded so a missing WPAD server cannot stall update checks.
        let timeout_ms = if pac_url.is_some() { 5000 } else { 1500 };
        // SAFETY: Valid WinHTTP session handle.
        unsafe {
            WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);
        }

        let wide_url = to_wide_z(full_url);
        let wide_pac = pac_url.map(to_wide_z);
        let mut opts = match &wide_pac {
            Some(pac) => WinHttpAutoProxyOptions {
                dw_flags: WINHTTP_AUTOPROXY_CONFIG_URL,
                dw_auto_detect_flags: 0,
                lpsz_auto_config_url: pac.as_ptr(),
                lpv_reserved: ptr::null_mut(),
                dw_reserved: 0,
                f_auto_logon_if_challenged: 1,
            },
            None => WinHttpAutoProxyOptions {
                dw_flags: WINHTTP_AUTOPROXY_AUTO_DETECT,
                dw_auto_detect_flags: WINHTTP_AUTO_DETECT_TYPE_DHCP
                    | WINHTTP_AUTO_DETECT_TYPE_DNS_A,
                lpsz_auto_config_url: ptr::null(),
                lpv_reserved: ptr::null_mut(),
                dw_reserved: 0,
                f_auto_logon_if_challenged: 1,
            },
        };
        let mut info = ProxyInfoGuard(WinHttpProxyInfo {
            dw_access_type: 0,
            lpsz_proxy: ptr::null_mut(),
            lpsz_proxy_bypass: ptr::null_mut(),
        });
        // SAFETY: Valid session handle, NUL-terminated URL and PAC strings, valid out-struct.
        let ok = unsafe {
            WinHttpGetProxyForUrl(session.0, wide_url.as_ptr(), &mut opts, &mut info.0)
        };
        if ok == 0 {
            return AutoProxyOutcome::Failed;
        }
        if info.0.dw_access_type == WINHTTP_ACCESS_TYPE_NAMED_PROXY {
            // SAFETY: Pointers populated by `WinHttpGetProxyForUrl` are NUL-terminated UTF-16.
            let proxy = unsafe { read_wide_ptr(info.0.lpsz_proxy) };
            let bypass = unsafe { read_wide_ptr(info.0.lpsz_proxy_bypass) };
            if let Some(p) = proxy {
                return AutoProxyOutcome::Named(p, bypass);
            }
        }
        AutoProxyOutcome::Direct
    }

    pub fn detect(target: &UrlTarget, full_url: &str) -> Option<ResolvedProxy> {
        let mut ie = IeProxyConfigGuard(WinHttpCurrentUserIeProxyConfig {
            f_auto_detect: 0,
            lpsz_auto_config_url: ptr::null_mut(),
            lpsz_proxy: ptr::null_mut(),
            lpsz_proxy_bypass: ptr::null_mut(),
        });
        // SAFETY: Valid mutable pointer to zero-initialized `WINHTTP_CURRENT_USER_IE_PROXY_CONFIG`.
        if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut ie.0) } != 0 {
            // SAFETY: Pointers populated by WinHTTP are NUL-terminated UTF-16 or null.
            let pac_url = unsafe { read_wide_ptr(ie.0.lpsz_auto_config_url) };
            let manual_proxy = unsafe { read_wide_ptr(ie.0.lpsz_proxy) };
            let manual_bypass = unsafe { read_wide_ptr(ie.0.lpsz_proxy_bypass) };

            // 1. Explicit PAC URL (`AutoConfigURL`) takes priority; if PAC evaluation fails, fall
            //    back to any manual proxy below.
            if let Some(ref pac) = pac_url {
                match query_autoproxy(full_url, Some(pac)) {
                    AutoProxyOutcome::Named(p, b) => {
                        return resolve_windows_manual(target, &p, b.as_deref());
                    }
                    AutoProxyOutcome::Direct => return None,
                    AutoProxyOutcome::Failed => {}
                }
            }

            // 2. Manual WinINET proxy (`ProxyEnable=1` + `ProxyServer` + `ProxyOverride`).
            if let Some(ref p) = manual_proxy {
                return resolve_windows_manual(target, p, manual_bypass.as_deref());
            }

            // 3. WPAD (`fAutoDetect`) only when neither PAC URL nor manual proxy is set.
            if ie.0.f_auto_detect != 0 {
                match query_autoproxy(full_url, None) {
                    AutoProxyOutcome::Named(p, b) => {
                        return resolve_windows_manual(target, &p, b.as_deref());
                    }
                    AutoProxyOutcome::Direct => return None,
                    AutoProxyOutcome::Failed => {}
                }
            }
        }

        // 4. Machine-wide WinHTTP default proxy (`netsh winhttp set proxy`).
        let mut def = ProxyInfoGuard(WinHttpProxyInfo {
            dw_access_type: 0,
            lpsz_proxy: ptr::null_mut(),
            lpsz_proxy_bypass: ptr::null_mut(),
        });
        // SAFETY: Valid mutable pointer to zero-initialized `WINHTTP_PROXY_INFO`.
        if unsafe { WinHttpGetDefaultProxyConfiguration(&mut def.0) } != 0
            && def.0.dw_access_type == WINHTTP_ACCESS_TYPE_NAMED_PROXY
        {
            // SAFETY: Pointers populated by WinHTTP are NUL-terminated UTF-16 or null.
            let proxy = unsafe { read_wide_ptr(def.0.lpsz_proxy) };
            let bypass = unsafe { read_wide_ptr(def.0.lpsz_proxy_bypass) };
            if let Some(p) = proxy {
                return resolve_windows_manual(target, &p, bypass.as_deref());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn parses_url_targets_and_detects_loopback() {
        assert_eq!(
            parse_url_target("https://API.GitHub.com/repos/S-Sebb/SebType/releases/latest"),
            Some(UrlTarget {
                scheme: "https".into(),
                host: "api.github.com".into(),
                port: 443,
            })
        );
        assert_eq!(
            parse_url_target("http://127.0.0.1:8123/latest.json"),
            Some(UrlTarget {
                scheme: "http".into(),
                host: "127.0.0.1".into(),
                port: 8123,
            })
        );
        assert_eq!(
            parse_url_target("https://[::1]:8443/path"),
            Some(UrlTarget {
                scheme: "https".into(),
                host: "::1".into(),
                port: 8443,
            })
        );
        assert_eq!(parse_url_target("ftp://example.com/file"), None);

        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("foo.localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.42.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("api.github.com"));
        assert!(!is_loopback_host("192.168.1.1"));
    }

    #[test]
    fn normalizes_proxy_urls_and_rejects_unsafe_inputs() {
        assert_eq!(
            normalize_proxy_url("127.0.0.1:7890", "http").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            normalize_proxy_url("127.0.0.1:7891", "socks5h").as_deref(),
            Some("socks5h://127.0.0.1:7891")
        );
        assert_eq!(
            normalize_proxy_url("socks://127.0.0.1:7891/", "http").as_deref(),
            Some("socks5h://127.0.0.1:7891")
        );
        assert_eq!(
            normalize_proxy_url("socks5://127.0.0.1:7891", "http").as_deref(),
            Some("socks5h://127.0.0.1:7891")
        );
        assert_eq!(
            normalize_proxy_url("socks4://127.0.0.1:1080", "http").as_deref(),
            Some("socks4a://127.0.0.1:1080")
        );
        assert_eq!(
            normalize_proxy_url("https://proxy.corp:8443", "http").as_deref(),
            Some("https://proxy.corp:8443")
        );
        assert_eq!(
            normalize_proxy_url("[::1]:7890", "http").as_deref(),
            Some("http://[::1]:7890")
        );
        assert_eq!(normalize_proxy_url("file:///etc/passwd", "http"), None);
        assert_eq!(normalize_proxy_url("http://127.0.0.1:0", "http"), None);
        assert_eq!(normalize_proxy_url("http://127.0.0.1:7890\n", "http"), None);
        assert_eq!(normalize_proxy_url("http://bad host:7890", "http"), None);
        assert_eq!(
            format_host_and_port("http://user:pass@[::1]:7890", 8080).as_deref(),
            Some("http://user:pass@[::1]:7890")
        );
        assert_eq!(
            format_host_and_port("http://user:pass@::1", 7890).as_deref(),
            Some("http://user:pass@[::1]:7890")
        );
    }

    #[test]
    fn parses_windows_proxy_server_and_override_lists() {
        // Un-prefixed proxy applies to both http and https.
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7890", "https").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7890", "http").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        // `https=host:port` is an HTTP CONNECT proxy (NOT TLS-to-proxy) unless `https://` is explicit.
        let multi = "http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080";
        assert_eq!(
            parse_windows_proxy_server(multi, "https").as_deref(),
            Some("http://127.0.0.1:8443")
        );
        assert_eq!(
            parse_windows_proxy_server(multi, "http").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            parse_windows_proxy_server("https=https://tls-proxy.corp:8443", "https").as_deref(),
            Some("https://tls-proxy.corp:8443")
        );
        // SOCKS-only applies to HTTPS and HTTP; HTTP-only does not apply to HTTPS.
        assert_eq!(
            parse_windows_proxy_server("socks=127.0.0.1:7891", "https").as_deref(),
            Some("socks5h://127.0.0.1:7891")
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:8080", "https"),
            None
        );
        // Multiple fallback proxies from WinHttpGetProxyForUrl.
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7890;127.0.0.1:7891", "https").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        // PAC directive format.
        assert_eq!(
            parse_pac_result("PROXY 127.0.0.1:7890; DIRECT"),
            Some(Some("http://127.0.0.1:7890".into()))
        );
        assert_eq!(
            parse_pac_result("SOCKS5 127.0.0.1:1080; DIRECT"),
            Some(Some("socks5h://127.0.0.1:1080".into()))
        );
        assert_eq!(
            parse_pac_result("HTTPS secure.corp:443"),
            Some(Some("https://secure.corp:443".into()))
        );
        assert_eq!(parse_pac_result("DIRECT; PROXY 127.0.0.1:7890"), Some(None));

        // Bypass matching with Windows ProxyOverride.
        let gh = parse_url_target("https://api.github.com/repos/S-Sebb/SebType/releases/latest")
            .unwrap();
        let res = resolve_windows_manual(
            &gh,
            "127.0.0.1:7890",
            Some("localhost;127.*;10.*;*.corp.local;<local>"),
        )
        .unwrap();
        assert_eq!(res.proxy_url.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(
            res.no_proxy.as_deref(),
            Some("localhost,.corp.local,127.0.0.1,::1")
        );
        assert_eq!(
            resolve_windows_manual(&gh, "127.0.0.1:7890", Some("*.github.com;<local>")),
            None
        );
    }

    #[test]
    fn bypass_matching_covers_wildcards_cidrs_ports_and_local() {
        let gh = parse_url_target("https://api.github.com/releases").unwrap();
        let intranet = parse_url_target("https://intranet/releases").unwrap();
        let lan = parse_url_target("http://192.168.1.42:8080/x").unwrap();
        let local6 = parse_url_target("http://[::1]:8080/x").unwrap();

        assert!(matches_bypass_list(&gh, &split_bypass_list("*")));
        assert!(matches_bypass_list(&gh, &split_bypass_list("github.com")));
        assert!(matches_bypass_list(&gh, &split_bypass_list(".github.com")));
        assert!(matches_bypass_list(&gh, &split_bypass_list("*.github.com")));
        assert!(matches_bypass_list(
            &gh,
            &split_bypass_list("api.github.com:443")
        ));
        assert!(!matches_bypass_list(
            &gh,
            &split_bypass_list("api.github.com:8443")
        ));
        assert!(!matches_bypass_list(
            &gh,
            &split_bypass_list("http://api.github.com")
        ));
        assert!(matches_bypass_list(
            &gh,
            &split_bypass_list("https://*.github.com")
        ));
        assert!(!matches_bypass_list(
            &gh,
            &split_bypass_list("notgithub.com")
        ));

        assert!(matches_bypass_list(&intranet, &split_bypass_list("<local>")));
        assert!(!matches_bypass_list(&gh, &split_bypass_list("<local>")));
        assert!(matches_bypass_list(&lan, &split_bypass_list("192.168.*")));
        assert!(matches_bypass_list(
            &lan,
            &split_bypass_list("192.168.0.0/16")
        ));
        assert!(!matches_bypass_list(&lan, &split_bypass_list("10.0.0.0/8")));
        assert!(matches_bypass_list(&local6, &split_bypass_list("::1/128")));
        assert!(!matches_bypass_list(
            &local6,
            &split_bypass_list("<-loopback>")
        ));
    }

    #[test]
    fn parses_gnome_gsettings_manual_auth_socks_and_auto() {
        let manual = "\
org.gnome.system.proxy autoconfig-url ''
org.gnome.system.proxy ignore-hosts ['localhost', '127.0.0.0/8', '::1', '*.corp.local']
org.gnome.system.proxy mode 'manual'
org.gnome.system.proxy use-same-proxy false
org.gnome.system.proxy.http authentication-password \"p@ss'word\"
org.gnome.system.proxy.http authentication-user 'alice'
org.gnome.system.proxy.http host '127.0.0.1'
org.gnome.system.proxy.http port 7890
org.gnome.system.proxy.http use-authentication true
org.gnome.system.proxy.https host '127.0.0.1'
org.gnome.system.proxy.https port 7891
org.gnome.system.proxy.socks host '127.0.0.1'
org.gnome.system.proxy.socks port 7892
";
        assert_eq!(
            parse_gsettings_output(manual, "https"),
            DesktopProxyConfig::Manual {
                proxy_url: Some("http://127.0.0.1:7891".into()),
                bypass_rules: vec![
                    "localhost".into(),
                    "127.0.0.0/8".into(),
                    "::1".into(),
                    "*.corp.local".into(),
                ],
                reversed_bypass: false,
            }
        );
        assert_eq!(
            parse_gsettings_output(manual, "http"),
            DesktopProxyConfig::Manual {
                proxy_url: Some("http://alice:p%40ss%27word@127.0.0.1:7890".into()),
                bypass_rules: vec![
                    "localhost".into(),
                    "127.0.0.0/8".into(),
                    "::1".into(),
                    "*.corp.local".into(),
                ],
                reversed_bypass: false,
            }
        );

        // `use-same-proxy true` applies HTTP proxy (with auth) to HTTPS; falls back to SOCKS when
        // HTTP/HTTPS are unset.
        let socks_only = "\
org.gnome.system.proxy ignore-hosts @as []
org.gnome.system.proxy mode 'manual'
org.gnome.system.proxy use-same-proxy true
org.gnome.system.proxy.http host ''
org.gnome.system.proxy.http port 8080
org.gnome.system.proxy.https host ''
org.gnome.system.proxy.https port 0
org.gnome.system.proxy.socks host '::1'
org.gnome.system.proxy.socks port 1080
";
        assert_eq!(
            parse_gsettings_output(socks_only, "https"),
            DesktopProxyConfig::Manual {
                proxy_url: Some("socks5h://[::1]:1080".into()),
                bypass_rules: vec![],
                reversed_bypass: false,
            }
        );

        let auto = "\
org.gnome.system.proxy mode 'auto'
org.gnome.system.proxy autoconfig-url 'http://127.0.0.1:7890/pac'
";
        assert_eq!(
            parse_gsettings_output(auto, "https"),
            DesktopProxyConfig::Auto {
                pac_url: Some("http://127.0.0.1:7890/pac".into()),
            }
        );
    }

    #[test]
    fn parses_kde_kioslaverc_manual_reversed_pac_and_env() {
        let kde_manual = "\
[Other]
Key=Value

[Proxy Settings]
ProxyType=1
httpProxy=http://127.0.0.1 7890
httpsProxy=http://127.0.0.1 7890
socksProxy=socks://127.0.0.1 7891
NoProxyFor=localhost,127.0.0.1,.internal.corp
ReversedException=false
";
        assert_eq!(
            parse_kioslaverc(kde_manual, "https"),
            DesktopProxyConfig::Manual {
                proxy_url: Some("http://127.0.0.1:7890".into()),
                bypass_rules: vec![
                    "localhost".into(),
                    "127.0.0.1".into(),
                    ".internal.corp".into(),
                ],
                reversed_bypass: false,
            }
        );

        // SOCKS fallback when httpsProxy is unset/port 0.
        let kde_socks = "\
[Proxy Settings][$i]
ProxyType=1
httpsProxy=http:// 0
socksProxy=socks://127.0.0.1 1080
NoProxyFor=github.com
ReversedException=true
";
        let cfg = parse_kioslaverc(kde_socks, "https");
        let gh = parse_url_target("https://api.github.com/releases").unwrap();
        let other = parse_url_target("https://example.com/releases").unwrap();
        let empty_env = env_from(&[]);
        // With ReversedException=true, ONLY github.com uses the proxy, and NoProxyFor is NOT
        // forwarded as curl's NO_PROXY.
        assert_eq!(
            eval_desktop_config(&cfg, &gh, &empty_env, || None),
            Some(Some(ResolvedProxy {
                proxy_url: Some("socks5h://127.0.0.1:1080".into()),
                no_proxy: None,
            }))
        );
        assert_eq!(
            eval_desktop_config(&cfg, &other, &empty_env, || None),
            Some(None)
        );

        // ProxyType=4 reads custom env var names instead of treating var names as hostnames.
        let kde_env = "\
[Proxy Settings]
ProxyType=4
httpsProxy=CORP_HTTPS_PROXY
NoProxyFor=CORP_NO_PROXY
";
        let cfg_env = parse_kioslaverc(kde_env, "https");
        let custom_env = env_from(&[("CORP_HTTPS_PROXY", "http://127.0.0.1:8888")]);
        assert_eq!(
            eval_desktop_config(&cfg_env, &gh, &custom_env, || None),
            Some(Some(ResolvedProxy {
                proxy_url: Some("http://127.0.0.1:8888".into()),
                no_proxy: None,
            }))
        );
        assert_eq!(eval_desktop_config(&cfg_env, &gh, &empty_env, || None), None);

        // ProxyType=2 PAC script.
        let kde_pac = "\
[Proxy Settings]
ProxyType=2
Proxy Config Script=http://127.0.0.1:7890/pac
";
        assert_eq!(
            parse_kioslaverc(kde_pac, "https"),
            DesktopProxyConfig::Auto {
                pac_url: Some("http://127.0.0.1:7890/pac".into()),
            }
        );
    }

    #[test]
    fn env_vars_take_precedence_and_loopback_skips_os_proxy() {
        let os_proxy = |_: &UrlTarget, _: &str, _: &dyn Fn(&str) -> Option<String>| {
            Some(ResolvedProxy {
                proxy_url: Some("http://127.0.0.1:7890".into()),
                no_proxy: Some("localhost".into()),
            })
        };
        let gh = "https://api.github.com/repos/S-Sebb/SebType/releases/latest";

        // Explicit HTTPS_PROXY / https_proxy / ALL_PROXY take precedence.
        for var in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
            assert_eq!(
                resolve_for_url_with(gh, env_from(&[(var, "http://127.0.0.1:9")]), os_proxy),
                ProxyDecision::UseEnvironment,
                "{var}"
            );
        }
        // HTTP_PROXY alone does not override OS proxy for an https:// URL.
        assert_eq!(
            resolve_for_url_with(
                gh,
                env_from(&[("HTTP_PROXY", "http://127.0.0.1:9")]),
                os_proxy
            ),
            ProxyDecision::UseSystem(ResolvedProxy {
                proxy_url: Some("http://127.0.0.1:7890".into()),
                no_proxy: Some("localhost".into()),
            })
        );
        // NO_PROXY bypasses OS proxy, and non-matching NO_PROXY is merged into curl NO_PROXY.
        assert_eq!(
            resolve_for_url_with(gh, env_from(&[("NO_PROXY", "github.com")]), os_proxy),
            ProxyDecision::Direct
        );
        assert_eq!(
            resolve_for_url_with(gh, env_from(&[("NO_PROXY", "internal.corp")]), os_proxy),
            ProxyDecision::UseSystem(ResolvedProxy {
                proxy_url: Some("http://127.0.0.1:7890".into()),
                no_proxy: Some("internal.corp,localhost".into()),
            })
        );
        // Loopback test URLs skip OS proxy auto-detection, while still honoring explicit HTTP_PROXY.
        let local_test = "http://127.0.0.1:8123/latest.json";
        assert_eq!(
            resolve_for_url_with(local_test, env_from(&[]), os_proxy),
            ProxyDecision::Direct
        );
        assert_eq!(
            resolve_for_url_with(
                local_test,
                env_from(&[("HTTP_PROXY", "http://127.0.0.1:9")]),
                os_proxy
            ),
            ProxyDecision::UseEnvironment
        );
    }

    #[test]
    fn sanitizes_credentials_from_error_messages() {
        assert_eq!(
            sanitize_error(
                "curl: (5) Unsupported proxy syntax in 'http://alice:secret123@bad host:9': Malformed"
            ),
            "curl: (5) Unsupported proxy syntax in 'http://***@bad host:9': Malformed"
        );
        assert_eq!(
            sanitize_error("connect socks5h://user:p@ss:123@127.0.0.1:1080/ failed"),
            "connect socks5h://***@127.0.0.1:1080/ failed"
        );
        assert_eq!(
            sanitize_error("curl: (7) Failed to connect to api.github.com port 443"),
            "curl: (7) Failed to connect to api.github.com port 443"
        );
        assert_eq!(
            sanitize_error("contact admin@example.com for help"),
            "contact admin@example.com for help"
        );
    }

    #[test]
    fn portal_proxy_uris_parse_direct_and_proxies() {
        assert_eq!(
            parse_portal_proxy_uris(&["direct://".into()]),
            Some(None)
        );
        assert_eq!(
            parse_portal_proxy_uris(&["socks5://127.0.0.1:7891".into(), "direct://".into()]),
            Some(Some("socks5h://127.0.0.1:7891".into()))
        );
        assert_eq!(parse_portal_proxy_uris(&[]), None);
    }

    /// End-to-end check with real `curl` and a local HTTP forward proxy: verifies that injected
    /// system proxy settings actually route `curl` traffic through the proxy, that `no_proxy`
    /// bypasses a dead proxy to reach a local server directly, and that credential errors are
    /// redacted.
    #[test]
    fn curl_routes_through_injected_http_proxy_and_respects_no_proxy() {
        use std::io::{Read, Write};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        std::thread::spawn(move || {
            for stream in proxy.incoming().take(1) {
                let mut s = stream.unwrap();
                let mut req = [0u8; 2048];
                let n = s.read(&mut req).unwrap_or(0);
                let text = String::from_utf8_lossy(&req[..n]);
                if text.starts_with("GET http://sebtype-proxy-test.invalid/release.json ") {
                    hits_bg.fetch_add(1, Ordering::SeqCst);
                    let body = br#"{"tag_name":"v99.0.0"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.write_all(body);
                }
            }
        });

        let target = "http://sebtype-proxy-test.invalid/release.json";
        let resolved = ResolvedProxy {
            proxy_url: Some(format!("http://127.0.0.1:{proxy_port}")),
            no_proxy: None,
        };
        let mut cmd = Command::new("curl");
        cmd.args([
            "-q",
            "-fsSL",
            "--proto",
            "=http",
            "--proto-redir",
            "=http",
            "--max-time",
            "5",
            target,
        ]);
        apply_resolved_to_curl(&mut cmd, target, &resolved);
        let out = cmd.output().expect("curl must be installed");
        assert!(
            out.status.success(),
            "curl via local proxy failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, br#"{"tag_name":"v99.0.0"}"#);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Verify `no_proxy` bypasses a dead proxy and reaches a local origin server directly.
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = origin.accept() {
                let mut req = [0u8; 1024];
                let _ = s.read(&mut req);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndirect",
                );
            }
        });
        let direct_url = format!("http://127.0.0.1:{origin_port}/direct");
        let bypassed = ResolvedProxy {
            proxy_url: Some("http://127.0.0.1:9".into()),
            no_proxy: Some("127.0.0.1".into()),
        };
        let mut bypass_cmd = Command::new("curl");
        bypass_cmd.args([
            "-q",
            "-fsSL",
            "--proto",
            "=http",
            "--proto-redir",
            "=http",
            "--max-time",
            "5",
            &direct_url,
        ]);
        apply_resolved_to_curl(&mut bypass_cmd, &direct_url, &bypassed);
        let bypass_out = bypass_cmd.output().expect("curl must be installed");
        assert!(
            bypass_out.status.success(),
            "curl with no_proxy failed: {}",
            String::from_utf8_lossy(&bypass_out.stderr)
        );
        assert_eq!(bypass_out.stdout, b"direct");

        // Verify credential redaction on a real curl proxy syntax error.
        let mut bad = Command::new("curl");
        bad.args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "2",
            "https://api.github.com/",
        ]);
        bad.env("HTTPS_PROXY", "http://alice:supersecret@bad host:9");
        #[cfg(not(windows))]
        bad.env("https_proxy", "http://alice:supersecret@bad host:9");
        let bad_out = bad.output().expect("curl must be installed");
        assert!(!bad_out.status.success());
        let sanitized = sanitize_error(String::from_utf8_lossy(&bad_out.stderr).trim());
        assert!(
            !sanitized.contains("supersecret") && !sanitized.contains("alice"),
            "credentials leaked: {sanitized}"
        );
    }
}
