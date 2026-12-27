//! Platform-agnostic update-check state, version comparison, GitHub release JSON & release-notes
//! parsing, asset selection, and SHA-256 verification (#422, #428, #764, #765, #766, #923).

pub use crate::sha256::{sha256_bytes, sha256_file, Sha256};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

pub const API: &str = "https://api.github.com/repos/S-Sebb/SebType/releases/latest";
pub const RELEASES_API: &str = "https://api.github.com/repos/S-Sebb/SebType/releases";
pub const DOWNLOADS: &str = "https://github.com/S-Sebb/SebType/releases/download/";

/// Minimum seconds between automatic background update refreshes when opening the About page (#765).
pub const AUTO_REFRESH_SECS: i64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
    /// "Check for updates automatically".
    pub auto: bool,
    /// When the last check went through, in seconds since 1970.
    pub checked: i64,
    /// The newer release it found (`""` when none was newer).
    pub latest: String,
    /// The release notes (GitHub release body) of `latest` (`""` when none).
    pub notes: String,
    /// The release the daily check has notified: each one is offered once.
    pub notified: String,
}

impl Default for Update {
    fn default() -> Self {
        Self {
            auto: true,
            checked: 0,
            latest: String::new(),
            notes: String::new(),
            notified: String::new(),
        }
    }
}

pub fn load_in(path: &Path) -> Update {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_in(path: &Path, u: &Update) -> io::Result<()> {
    crate::write_file(path, serde_json::to_string_pretty(u)?).map(|_| ())
}

pub type Version = (u64, u64, u64);

/// A release tag's version: `v` and plain `MAJOR.MINOR.PATCH` only. The tags from before SebType's
/// own numbers (`v0.1.30-sebtype.N`, FUTO's) and pre-releases are `None`.
pub fn parse(tag: &str) -> Option<Version> {
    let mut n = tag.strip_prefix('v').unwrap_or(tag).split('.').map(|p| {
        (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    });
    let v = (n.next()??, n.next()??, n.next()??);
    n.next().is_none().then_some(v)
}

/// The release's version when it is newer than the installed one (PC semantics).
pub fn newer(installed: &str, tag: &str) -> Option<String> {
    let v = parse(tag)?;
    (parse(installed).is_none_or(|i| v > i)).then(|| format!("{}.{}.{}", v.0, v.1, v.2))
}

/// Parses an exact plain `MAJOR.MINOR.PATCH` version with no leading zeros on non-zero parts
/// (matching Android `Updates.kt`'s `PLAIN` regex: `(0|[1-9]\d{0,8})`).
pub fn parse_plain_strict(version: &str) -> Option<Version> {
    let mut parts = version.split('.').map(|p| {
        let valid = !p.is_empty()
            && p.len() <= 9
            && p.bytes().all(|b| b.is_ascii_digit())
            && (p.len() == 1 || !p.starts_with('0'));
        valid.then(|| p.parse().ok()).flatten()
    });
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// Parses the leading `MAJOR.MINOR.PATCH` prefix of an installed version name (e.g.
/// `"0.1.30-sebtype.412"` -> `Some((0, 1, 30))`, `"dev"` -> `None`), matching Android
/// `Updates.kt`'s `LEADING` regex: `^(\d{1,9})\.(\d{1,9})\.(\d{1,9})`.
pub fn parse_leading(version_name: &str) -> Option<Version> {
    let mut rest = version_name;
    let mut nums = [0u64; 3];
    for (idx, slot) in nums.iter_mut().enumerate() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        *slot = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        if idx < 2 {
            rest = rest.strip_prefix('.')?;
        }
    }
    Some((nums[0], nums[1], nums[2]))
}

/// Android update comparison matching `Updates.kt`:
/// - `tag` must be `v<MAJOR>.<MINOR>.<PATCH>` with no pre-release/build suffix and no leading zeros.
/// - `installed` counts by its leading `x.y.z` (so `0.1.30-sebtype.412` reads as `0.1.30`).
/// - Non-numeric builds like `"dev"` are offered nothing (`None`).
pub fn newer_android(installed: &str, tag: &str) -> Option<String> {
    let raw = tag.strip_prefix('v')?;
    let offered = parse_plain_strict(raw)?;
    let current = parse_leading(installed)?;
    (offered > current).then(|| format!("{}.{}.{}", offered.0, offered.1, offered.2))
}

/// Whether plain `version` (`x.y.z`, without a leading `v`) is strictly newer than `installed`
/// under Android update rules (`parse_plain_strict` vs `parse_leading`).
pub fn newer_android_version(version: &str, installed: &str) -> bool {
    let Some(offered) = parse_plain_strict(version) else {
        return false;
    };
    let Some(current) = parse_leading(installed) else {
        return false;
    };
    offered > current
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    pub browser_download_url: String,
    /// GitHub's checksum of the file, `"sha256:<hex>"`.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// One published release entry for the paginated "What's new" changelog feed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReleaseEntry {
    pub version: String,
    pub notes: String,
}

/// Strips everything from a `<!-- not included -->` marker line onward (matching `android/release.sh`),
/// trimming leading and trailing whitespace.
pub fn strip_internal_notes(markdown: &str) -> &str {
    let mut end = markdown.len();
    let mut offset = 0usize;
    for raw in markdown.split_inclusive('\n') {
        if raw.trim_start().starts_with("<!-- not included -->") {
            end = offset;
            break;
        }
        offset += raw.len();
    }
    markdown[..end].trim()
}

/// Parses a paginated GitHub `/releases?per_page=N&page=P` JSON array into published SebType
/// release entries (skipping drafts, pre-releases, and legacy non-`MAJOR.MINOR.PATCH` tags, and
/// stripping anything from `<!-- not included -->` onward). Also returns the raw array length so
/// callers know whether more pages may exist (`raw_count >= per_page`).
pub fn parse_releases_page(json: &[u8]) -> Result<(Vec<ReleaseEntry>, usize), String> {
    let raw: Vec<Release> =
        serde_json::from_slice(json).map_err(|e| format!("GitHub's answer: {e}"))?;
    let raw_count = raw.len();
    let mut entries = Vec::new();
    for r in raw {
        if r.draft || r.prerelease {
            continue;
        }
        let Some((maj, min, pat)) = parse(&r.tag_name) else {
            continue;
        };
        let notes = r
            .body
            .as_deref()
            .map(strip_internal_notes)
            .unwrap_or("")
            .to_string();
        entries.push(ReleaseEntry {
            version: format!("{maj}.{min}.{pat}"),
            notes,
        });
    }
    Ok((entries, raw_count))
}

/// A newer release found on GitHub, with the files this platform installs and its release notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Available {
    pub version: String,
    pub assets: Vec<Asset>,
    pub notes: String,
}

/// One styled run inside a release-notes line (#428, #764).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NoteSpan {
    pub text: String,
    pub bold: bool,
    pub code: bool,
}

/// One block of a GitHub release's body, parsed without HTML (#428).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum NoteLine {
    Heading(String),
    Bullet(Vec<NoteSpan>),
    Text(Vec<NoteSpan>),
}

/// Parses GitHub release notes markdown into headings (`#`/`##`/`###`), bullets (`- `/` * `),
/// and plain lines with inline `**bold**` and `` `code` `` spans. Strips anything from
/// `<!-- not included -->` onward; untrusted HTML or other markdown stays plain text.
pub fn parse_notes(markdown: &str) -> Vec<NoteLine> {
    let mut out = Vec::new();
    for raw in strip_internal_notes(markdown).lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("## "))
            .or_else(|| line.strip_prefix("# "))
        {
            let text = rest.trim();
            if !text.is_empty() {
                out.push(NoteLine::Heading(text.to_string()));
            }
        } else if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let text = rest.trim();
            if !text.is_empty() {
                out.push(NoteLine::Bullet(parse_inline(text)));
            }
        } else {
            out.push(NoteLine::Text(parse_inline(line)));
        }
    }
    out
}

fn push_span(spans: &mut Vec<NoteSpan>, text: &str, bold: bool, code: bool) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.bold == bold && last.code == code {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(NoteSpan {
        text: text.to_string(),
        bold,
        code,
    });
}

fn parse_inline_code(text: &str, bold: bool, spans: &mut Vec<NoteSpan>) {
    let mut i = 0;
    let mut plain_start = 0;
    while i < text.len() {
        let Some(open_rel) = text[i..].find('`') else {
            break;
        };
        let open = i + open_rel;
        let Some(close_rel) = text[open + 1..].find('`') else {
            break;
        };
        let close = open + 1 + close_rel;
        if close == open + 1 {
            i = close + 1;
            continue;
        }
        push_span(spans, &text[plain_start..open], bold, false);
        push_span(spans, &text[open + 1..close], bold, true);
        i = close + 1;
        plain_start = i;
    }
    if plain_start < text.len() {
        push_span(spans, &text[plain_start..], bold, false);
    }
}

/// Finds the matching `**` for an opening `**` at `start`, skipping over matched `` `...` `` spans.
fn find_bold_close(text: &str, mut i: usize) -> Option<usize> {
    while i < text.len() {
        let next_bold = text[i..].find("**").map(|p| i + p);
        let next_code = text[i..].find('`').map(|p| i + p);
        match (next_bold, next_code) {
            (Some(b), Some(c)) if c < b => {
                if let Some(end_rel) = text[c + 1..].find('`') {
                    i = c + 1 + end_rel + 1;
                } else {
                    return Some(b);
                }
            }
            (Some(b), _) => return Some(b),
            (None, _) => return None,
        }
    }
    None
}

pub fn parse_inline(text: &str) -> Vec<NoteSpan> {
    let mut spans = Vec::new();
    let mut i = 0;
    let mut plain_start = 0;
    while i < text.len() {
        enum NextDelim {
            Code(usize),
            Bold(usize),
        }
        let next_bold = text[i..].find("**").map(|p| i + p);
        let next_code = text[i..].find('`').map(|p| i + p);
        let next = match (next_bold, next_code) {
            (None, None) => break,
            (Some(b), Some(c)) if c < b => NextDelim::Code(c),
            (Some(b), _) => NextDelim::Bold(b),
            (None, Some(c)) => NextDelim::Code(c),
        };
        match next {
            NextDelim::Code(c) => {
                let Some(close_rel) = text[c + 1..].find('`') else {
                    i = c + 1;
                    continue;
                };
                let close = c + 1 + close_rel;
                if close == c + 1 {
                    i = close + 1;
                    continue;
                }
                push_span(&mut spans, &text[plain_start..c], false, false);
                push_span(&mut spans, &text[c + 1..close], false, true);
                i = close + 1;
                plain_start = i;
            }
            NextDelim::Bold(b) => {
                let Some(close) = find_bold_close(text, b + 2) else {
                    i = b + 2;
                    continue;
                };
                if close == b + 2 {
                    i = close + 2;
                    continue;
                }
                push_span(&mut spans, &text[plain_start..b], false, false);
                parse_inline_code(&text[b + 2..close], true, &mut spans);
                i = close + 2;
                plain_start = i;
            }
        }
    }
    if plain_start < text.len() {
        push_span(&mut spans, &text[plain_start..], false, false);
    }
    spans
}

/// The asset's SHA-256 from the release, which the install is bound to: an asset without one isn't
/// installed.
pub fn sha256(a: &Asset) -> Result<String, String> {
    a.digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("{}: the release gives no SHA-256", a.name))
}

/// What a PC installs from a release of `version`, or nothing when the release lacks it.
/// Windows: `SebType-setup-<version>.exe`. Linux: `SebType-setup-<version>-linux-<arch>.sh` (#427).
pub fn wanted(assets: &[Asset], version: &str, windows: bool, arch: &str) -> Vec<Asset> {
    let name = if windows {
        format!("SebType-setup-{version}.exe")
    } else {
        format!("SebType-setup-{version}-linux-{arch}.sh")
    };
    assets
        .iter()
        .filter(|a| !a.name.contains(['/', '\\']) && !a.name.starts_with('.'))
        .find(|a| a.name == name)
        .cloned()
        .into_iter()
        .collect()
}

/// What Android installs from a release of `version`: `SebType-<version>-arm64-v8a.apk`.
pub fn wanted_android_apk(assets: &[Asset], version: &str) -> Vec<Asset> {
    let name = format!("SebType-{version}-arm64-v8a.apk");
    assets
        .iter()
        .filter(|a| !a.name.contains(['/', '\\']) && !a.name.starts_with('.'))
        .find(|a| a.name == name)
        .cloned()
        .into_iter()
        .collect()
}

/// Parses a GitHub release JSON response using caller-supplied version and asset predicates.
pub fn parse_release_with(
    json: &[u8],
    installed: &str,
    is_newer: impl FnOnce(&str, &str) -> Option<String>,
    select_assets: impl FnOnce(&[Asset], &str) -> Vec<Asset>,
) -> Result<Option<Available>, String> {
    let r: Release = serde_json::from_slice(json).map_err(|e| format!("GitHub's answer: {e}"))?;
    let Some(version) = is_newer(installed, &r.tag_name) else {
        return Ok(None);
    };
    let assets = select_assets(&r.assets, &version);
    let notes = r
        .body
        .as_deref()
        .map(strip_internal_notes)
        .unwrap_or("")
        .to_string();
    Ok((!assets.is_empty()).then_some(Available {
        version,
        assets,
        notes,
    }))
}

/// Parses a GitHub release JSON response for a Linux or Windows PC.
pub fn parse_release(
    json: &[u8],
    installed: &str,
    windows: bool,
    arch: &str,
) -> Result<Option<Available>, String> {
    parse_release_with(json, installed, newer, |assets, version| {
        wanted(assets, version, windows, arch)
    })
}

/// Parses a GitHub release JSON response for Android (using [`newer_android`] and [`wanted_android_apk`]).
pub fn parse_android_release(json: &[u8], installed: &str) -> Result<Option<Available>, String> {
    parse_release_with(json, installed, newer_android, wanted_android_apk)
}

/// Formats live download progress as `(fraction 0.0..=1.0, "42% · 32.1 / 76.4 MB")` (#766).
pub fn format_download_progress(downloaded: u64, total: u64) -> (f32, String) {
    if total == 0 {
        return (0.0, String::new());
    }
    let clamped = downloaded.min(total);
    let frac = (clamped as f64 / total as f64).clamp(0.0, 1.0) as f32;
    let pct = (clamped.saturating_mul(100) / total).min(100);
    let mb = |b: u64| b as f64 / 1_048_576.0;
    (
        frac,
        format!("{pct}% · {:.1} / {:.1} MB", mb(clamped), mb(total)),
    )
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Whether opening About should trigger a silent background check against GitHub (#765).
pub fn should_auto_refresh(u: &Update, current_time: i64) -> bool {
    u.auto
        && (u.checked <= 0
            || current_time < u.checked
            || current_time - u.checked >= AUTO_REFRESH_SECS)
}

/// Applies a fresh GitHub check result to cached `Update` metadata in place (#765).
pub fn apply_check(u: &mut Update, found: Option<&Available>, checked: i64) {
    u.checked = checked;
    match found {
        Some(a) => {
            u.latest = a.version.clone();
            u.notes = a.notes.clone();
        }
        None => {
            u.latest.clear();
            u.notes.clear();
        }
    }
}

/// Nothing while the switch is off, also when it was turned off during the check; a newer release is
/// notified once: kept as notified when the notification is shown (`shown`), so one that failed is
/// tried again the next day.
pub fn notify_once(
    load: impl Fn() -> Update,
    save: impl Fn(&Update) -> io::Result<()>,
    check: impl FnOnce() -> Result<Option<String>, String>,
    notify: impl FnOnce(&str, &mut dyn FnMut()) -> Result<(), String>,
) -> Result<(), String> {
    if !load().auto {
        return Ok(());
    }
    let Some(v) = check()? else {
        return Ok(());
    };
    let u = load();
    if !u.auto || u.notified == v {
        return Ok(());
    }
    let mut saved = Ok(());
    notify(&v, &mut || {
        let mut u = load();
        u.notified = v.clone();
        saved = save(&u).map_err(|e| e.to_string());
    })?;
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_plain_version_is_offered() {
        assert_eq!(newer("0.1.0", "v0.2.0").as_deref(), Some("0.2.0"));
        assert_eq!(newer("0.1.9", "v0.1.10").as_deref(), Some("0.1.10"));
        assert_eq!(newer("0.1.0", "v0.1.0"), None);
        assert_eq!(newer("0.2.0", "v0.1.5"), None);
    }

    /// The tags from before SebType's own numbers (#420) are never newer than 0.1.0, nor are pre-releases.
    #[test]
    fn old_sebtype_tags_and_prereleases_are_skipped() {
        assert_eq!(parse("v0.1.30-sebtype.208"), None);
        assert_eq!(newer("0.1.0", "v0.1.30-sebtype.208"), None);
        assert_eq!(newer("0.1.0", "v0.2.0-rc.1"), None);
        assert_eq!(newer("0.1.0", "v0.2"), None);
        assert_eq!(newer("0.1.0", "v0.2.0.1"), None);
        assert_eq!(newer("0.1.0", "v0.+2.0"), None);
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            size: 1,
            browser_download_url: format!("{DOWNLOADS}v0.2.0/{name}"),
            digest: None,
        }
    }

    fn names(a: Vec<Asset>) -> Vec<String> {
        a.into_iter().map(|a| a.name).collect()
    }

    #[test]
    fn each_system_takes_its_own_files() {
        let all: Vec<Asset> = [
            "SebType-0.2.0-arm64-v8a.apk",
            "SebType-setup-0.2.0.exe",
            "SebType-setup-0.2.0-linux-x86_64.sh",
        ]
        .map(asset)
        .into();
        assert_eq!(
            names(wanted(&all, "0.2.0", true, "x86_64")),
            ["SebType-setup-0.2.0.exe"]
        );
        assert_eq!(
            names(wanted(&all, "0.2.0", false, "x86_64")),
            ["SebType-setup-0.2.0-linux-x86_64.sh"]
        );
        assert_eq!(
            names(wanted_android_apk(&all, "0.2.0")),
            ["SebType-0.2.0-arm64-v8a.apk"]
        );
        assert_eq!(
            names(wanted(&all, "0.2.0", false, "aarch64")),
            Vec::<String>::new(),
            "no Linux installer of that arch"
        );
        assert!(wanted(&all, "0.3.0", true, "x86_64").is_empty());
        assert!(wanted(&all, "0.3.0", false, "x86_64").is_empty());
        assert!(wanted_android_apk(&all, "0.3.0").is_empty());
        assert!(wanted(&all[..2], "0.2.0", false, "x86_64").is_empty());
    }

    #[test]
    fn the_release_gives_each_file_a_sha256() {
        let mut a = asset("SebType-setup-0.2.0.exe");
        assert!(sha256(&a).is_err(), "no digest");
        a.digest = Some(format!("sha256:{}", "AB".repeat(32)));
        assert_eq!(sha256(&a).unwrap(), "ab".repeat(32));
        for d in [
            "md5:00",
            "sha256:abc",
            &format!("sha512:{}", "a".repeat(64)),
        ] {
            a.digest = Some(d.into());
            assert!(sha256(&a).is_err(), "{d}");
        }
    }

    /// The daily check's notification: once per release, kept as notified only once it was shown, and
    /// none when the switch went off while the check ran.
    #[test]
    fn a_release_is_notified_once_it_was_shown() {
        use std::cell::{Cell, RefCell};
        let state = RefCell::new(Update::default());
        let loads = Cell::new(0);
        let load = || {
            loads.set(loads.get() + 1);
            state.borrow().clone()
        };
        let save = |u: &Update| {
            *state.borrow_mut() = u.clone();
            Ok(())
        };
        let found = || Ok(Some("0.2.0".to_string()));
        let shown = Cell::new(0);
        let failed = notify_once(load, save, found, |_, _| {
            Err("no notification server".into())
        });
        assert!(failed.is_err());
        assert_eq!(state.borrow().notified, "");
        notify_once(load, save, found, |v, done| {
            assert_eq!(v, "0.2.0");
            done();
            shown.set(shown.get() + 1);
            assert_eq!(state.borrow().notified, "0.2.0");
            Ok(())
        })
        .unwrap();
        notify_once(load, save, found, |_, _| panic!("notified twice")).unwrap();
        assert_eq!(shown.get(), 1);
        state.borrow_mut().notified.clear();
        let before = loads.get();
        let off_after = || {
            loads.set(loads.get() + 1);
            let mut u = state.borrow().clone();
            u.auto = loads.get() == before + 1;
            u
        };
        notify_once(off_after, save, found, |_, _| {
            panic!("notified with the switch off")
        })
        .unwrap();
        state.borrow_mut().auto = false;
        notify_once(
            load,
            save,
            || panic!("checked with the switch off"),
            |_, _| Ok(()),
        )
        .unwrap();
    }

    #[test]
    fn release_parses_body_and_old_cached_state_defaults_notes() {
        let with_body = serde_json::json!({
            "tag_name": "v0.2.0",
            "body": "\n  ### New\n- **Updates.** Checks daily.\n  ",
            "assets": [{
                "name": "SebType-setup-0.2.0-linux-x86_64.sh",
                "size": 1,
                "browser_download_url": format!("{DOWNLOADS}v0.2.0/SebType-setup-0.2.0-linux-x86_64.sh")
            }]
        });
        let avail = parse_release(
            &serde_json::to_vec(&with_body).unwrap(),
            "0.1.0",
            false,
            "x86_64",
        )
        .unwrap()
        .unwrap();
        assert_eq!(avail.version, "0.2.0");
        assert_eq!(avail.notes, "### New\n- **Updates.** Checks daily.");

        for body in [None, Some(serde_json::Value::Null), Some("  \n\t ".into())] {
            let mut obj = with_body.clone();
            match body {
                None => {
                    obj.as_object_mut().unwrap().remove("body");
                }
                Some(v) => {
                    obj["body"] = v;
                }
            }
            let avail = parse_release(&serde_json::to_vec(&obj).unwrap(), "0.1.0", false, "x86_64")
                .unwrap()
                .unwrap();
            assert_eq!(avail.notes, "");
        }

        let old: Update =
            serde_json::from_str(r#"{"auto":true,"checked":123,"latest":"0.2.0","notified":""}"#)
                .unwrap();
        assert_eq!(old.latest, "0.2.0");
        assert_eq!(old.notes, "");
    }

    #[test]
    fn parse_notes_handles_headings_bullets_bold_code_and_edge_cases() {
        let span = |text: &str, bold: bool, code: bool| NoteSpan {
            text: text.into(),
            bold,
            code,
        };
        let md = "\
### New
- **Automatic updates.** Checks GitHub once a day.
* Plain bullet without bold.

## Improved
- Faster **startup** and **prediction** on launch.
- Words like `睡醒` and **`--update`** render without raw backticks.
- Keeps `a **not bold** b` literal inside code.

# Fixed
- Keeps **unclosed bold as plain text.
- Keeps `unclosed code as plain text.
- Ignores **** and `` empty markers.
<b>Raw HTML</b> and `<i>html in code</i>` stay safe.
";
        assert_eq!(
            parse_notes(md),
            vec![
                NoteLine::Heading("New".into()),
                NoteLine::Bullet(vec![
                    span("Automatic updates.", true, false),
                    span(" Checks GitHub once a day.", false, false),
                ]),
                NoteLine::Bullet(vec![span("Plain bullet without bold.", false, false)]),
                NoteLine::Heading("Improved".into()),
                NoteLine::Bullet(vec![
                    span("Faster ", false, false),
                    span("startup", true, false),
                    span(" and ", false, false),
                    span("prediction", true, false),
                    span(" on launch.", false, false),
                ]),
                NoteLine::Bullet(vec![
                    span("Words like ", false, false),
                    span("睡醒", false, true),
                    span(" and ", false, false),
                    span("--update", true, true),
                    span(" render without raw backticks.", false, false),
                ]),
                NoteLine::Bullet(vec![
                    span("Keeps ", false, false),
                    span("a **not bold** b", false, true),
                    span(" literal inside code.", false, false),
                ]),
                NoteLine::Heading("Fixed".into()),
                NoteLine::Bullet(vec![span(
                    "Keeps **unclosed bold as plain text.",
                    false,
                    false
                )]),
                NoteLine::Bullet(vec![span(
                    "Keeps `unclosed code as plain text.",
                    false,
                    false
                )]),
                NoteLine::Bullet(vec![span(
                    "Ignores **** and `` empty markers.",
                    false,
                    false
                )]),
                NoteLine::Text(vec![
                    span("<b>Raw HTML</b> and ", false, false),
                    span("<i>html in code</i>", false, true),
                    span(" stay safe.", false, false),
                ]),
            ]
        );

        assert_eq!(parse_notes(""), Vec::<NoteLine>::new());
        assert_eq!(parse_notes("   \n\t\n  "), Vec::<NoteLine>::new());
    }

    #[test]
    fn apply_check_refreshes_cached_version_notes_and_auto_refresh_window() {
        let mut u = Update {
            auto: true,
            checked: 1000,
            latest: "0.4.0".into(),
            notes: "old notes".into(),
            notified: "0.4.0".into(),
        };
        assert!(!should_auto_refresh(&u, 1030));
        assert!(should_auto_refresh(&u, 1060));
        assert!(should_auto_refresh(&u, 500));
        assert!(should_auto_refresh(&Update::default(), 1000));
        assert!(!should_auto_refresh(
            &Update {
                auto: false,
                ..u.clone()
            },
            2000
        ));

        let fresh = Available {
            version: "0.4.1".into(),
            assets: vec![],
            notes: "### Fixed\n- New notes.".into(),
        };
        apply_check(&mut u, Some(&fresh), 2000);
        assert_eq!(u.checked, 2000);
        assert_eq!(u.latest, "0.4.1");
        assert_eq!(u.notes, "### Fixed\n- New notes.");
        assert_eq!(u.notified, "0.4.0");

        apply_check(&mut u, None, 3000);
        assert_eq!(u.checked, 3000);
        assert_eq!(u.latest, "");
        assert_eq!(u.notes, "");
    }

    #[test]
    fn format_download_progress_formats_percentages_and_sizes() {
        let (frac, text) = format_download_progress(32 * 1024 * 1024, 64 * 1024 * 1024);
        assert!((frac - 0.5).abs() < 1e-6);
        assert_eq!(text, "50% · 32.0 / 64.0 MB");
        assert_eq!(format_download_progress(0, 0), (0.0, String::new()));
    }

    #[test]
    fn android_version_comparison_and_release_parsing_match_updates_kt() {
        assert_eq!(newer_android("0.1.9", "v0.1.10").as_deref(), Some("0.1.10"));
        assert_eq!(newer_android("0.99.99", "v1.0.0").as_deref(), Some("1.0.0"));
        assert_eq!(newer_android("0.1.10", "v0.1.9"), None);
        // Pre-0.1.0 build reads as 0.1.30; debug "dev" build is offered nothing.
        assert_eq!(
            newer_android("0.1.30-sebtype.412", "v0.2.0").as_deref(),
            Some("0.2.0")
        );
        assert_eq!(newer_android("0.1.30-sebtype.412", "v0.1.0"), None);
        assert_eq!(newer_android("dev", "v9.9.9"), None);
        // Rejects pre-releases, build metadata, leading zeros, missing `v` prefix, and bad shapes.
        for bad in [
            "v0.1.30-sebtype.412",
            "v1.0.0-rc.1",
            "v1.0.0+5",
            "v01.2.3",
            "v1.2",
            "v1.2.3.4",
            "0.2.0",
            "latest",
        ] {
            assert_eq!(newer_android("0.1.0", bad), None, "{bad}");
        }

        let release_json = serde_json::json!({
            "tag_name": "v0.2.0",
            "body": "\n  ### New\n- Android APK\n",
            "assets": [
                {
                    "name": "SebType-setup-0.2.0.exe",
                    "browser_download_url": format!("{DOWNLOADS}v0.2.0/SebType-setup-0.2.0.exe")
                },
                {
                    "name": "SebType-0.2.0-arm64-v8a.apk",
                    "browser_download_url": format!("{DOWNLOADS}v0.2.0/SebType-0.2.0-arm64-v8a.apk")
                }
            ]
        });
        let raw = serde_json::to_vec(&release_json).unwrap();
        let avail = parse_android_release(&raw, "0.1.30-sebtype.412")
            .unwrap()
            .unwrap();
        assert_eq!(avail.version, "0.2.0");
        assert_eq!(avail.assets.len(), 1);
        assert_eq!(avail.assets[0].name, "SebType-0.2.0-arm64-v8a.apk");
        assert_eq!(avail.notes, "### New\n- Android APK");

        assert!(parse_android_release(&raw, "dev").unwrap().is_none());
        assert!(parse_android_release(&raw, "0.2.0").unwrap().is_none());

        let old_release = serde_json::json!({
            "tag_name": "v0.1.0",
            "assets": [{
                "name": "SebType-0.1.0-arm64-v8a.apk",
                "browser_download_url": format!("{DOWNLOADS}v0.1.0/SebType-0.1.0-arm64-v8a.apk")
            }]
        });
        assert!(parse_android_release(
            &serde_json::to_vec(&old_release).unwrap(),
            "0.1.30-sebtype.412"
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn strip_internal_notes_and_parse_releases_page_filter_properly() {
        assert_eq!(
            strip_internal_notes(
                "SebType 0.7.0\n\n### New\n- Item\n\n<!-- not included -->\n- Secret internal\n"
            ),
            "SebType 0.7.0\n\n### New\n- Item"
        );
        let page_json = serde_json::json!([
            {
                "tag_name": "v0.8.0",
                "body": "### New\n- **Picnic UI.** Fresh look.\n<!-- not included -->\n- Internal CI change\n",
                "draft": false,
                "prerelease": false
            },
            {
                "tag_name": "v0.8.0-rc1",
                "body": "rc",
                "draft": false,
                "prerelease": true
            },
            {
                "tag_name": "v0.7.5",
                "body": "draft",
                "draft": true,
                "prerelease": false
            },
            {
                "tag_name": "v0.1.30-sebtype.412",
                "body": "legacy",
                "draft": false,
                "prerelease": false
            },
            {
                "tag_name": "v0.7.0",
                "body": "### Fixed\n- Faster startup.\n",
                "draft": false,
                "prerelease": false
            }
        ]);
        let (entries, raw_count) =
            parse_releases_page(&serde_json::to_vec(&page_json).unwrap()).unwrap();
        assert_eq!(raw_count, 5);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].version, "0.8.0");
        assert!(!entries[0].notes.contains("Internal CI change"));
        assert!(entries[0].notes.contains("Fresh look."));
        assert_eq!(entries[1].version, "0.7.0");
    }
}
