//! Learned word-to-word bigram persistence, updates, and next-word lookups for [`JaStore`].
//! Apache-2.0, SebType.

use std::collections::BTreeMap;
use std::path::Path;

use sebtype_core::storage::{
    parse_i32_strict, parse_i64_strict, read_file_bytes, sanitize_tsv_field, ProfileLock,
};

use super::persist::atomic_write_bytes;
use super::{JaNextMatch, JaStore, TransitionUndoRecord, LOCK_NAME};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BigramVal {
    pub(super) commits: i32,
    pub(super) last_time: i64,
}

impl JaStore {
    fn parse_bigrams_bytes(buf: &[u8]) -> BTreeMap<String, BTreeMap<String, BigramVal>> {
        let mut out: BTreeMap<String, BTreeMap<String, BigramVal>> = BTreeMap::new();
        let mut content = buf;
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        for raw_line in content.split(|&b| b == b'\n') {
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if raw_line.is_empty() || raw_line[0] == b'#' {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 || cols[0].is_empty() || cols[1].is_empty() {
                continue;
            }
            let (Some(commits), Some(t)) = (parse_i32_strict(cols[2]), parse_i64_strict(cols[3]))
            else {
                continue;
            };
            out.entry(cols[0].to_owned()).or_default().insert(
                cols[1].to_owned(),
                BigramVal {
                    commits,
                    last_time: t,
                },
            );
        }
        out
    }

    fn prune_surface_from_bigrams(
        bigrams: &mut BTreeMap<String, BTreeMap<String, BigramVal>>,
        surface: &str,
    ) -> bool {
        let mut pruned = bigrams.remove(surface).is_some();
        bigrams.retain(|_, nexts| {
            if nexts.remove(surface).is_some() {
                pruned = true;
            }
            !nexts.is_empty()
        });
        pruned
    }

    pub(super) fn prune_and_reconcile_bigrams_for_surface(&mut self, surface: &str) {
        let mem_pruned = Self::prune_surface_from_bigrams(&mut self.bigrams, surface);
        self.pending_bigram_keys
            .retain(|(p, n)| p != surface && n != surface);
        if mem_pruned {
            self.bigrams_dirty = true;
        }
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(_lock) = ProfileLock::acquire_existing(&self.user_dir, LOCK_NAME) else {
            return;
        };
        let path = Path::new(&self.user_dir).join("ja_bigrams.tsv");
        let Ok(disk_opt) = read_file_bytes(&path) else {
            return;
        };
        let mut disk_pruned = false;
        if let Some(buf) = disk_opt {
            let mut disk_bigrams = Self::parse_bigrams_bytes(&buf);
            disk_pruned = Self::prune_surface_from_bigrams(&mut disk_bigrams, surface);
            for (prev, next) in &self.pending_bigram_keys {
                if let Some(&val) = self.bigrams.get(prev).and_then(|m| m.get(next)) {
                    disk_bigrams
                        .entry(prev.clone())
                        .or_default()
                        .entry(next.clone())
                        .and_modify(|cur| {
                            if val.last_time > cur.last_time
                                || (val.last_time == cur.last_time && val.commits > cur.commits)
                            {
                                *cur = val;
                            }
                        })
                        .or_insert(val);
                }
            }
            self.bigrams = disk_bigrams;
        }
        if disk_pruned || !self.pending_bigram_keys.is_empty() || self.bigrams_dirty {
            self.bigrams_dirty = true;
            self.save_bigrams();
        }
    }

    pub(super) fn load_bigrams(&mut self) {
        self.pending_bigram_keys.clear();
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(Some(buf)) = read_file_bytes(&Path::new(&self.user_dir).join("ja_bigrams.tsv"))
        else {
            return;
        };
        self.bigrams = Self::parse_bigrams_bytes(&buf);
    }

    pub(super) fn save_bigrams(&mut self) {
        if self.user_dir.is_empty() || !self.bigrams_dirty {
            return;
        }
        struct Row {
            prev: String,
            next: String,
            commits: i32,
            last_time: i64,
        }
        let mut rows = Vec::new();
        for (p, mp) in &self.bigrams {
            for (n, val) in mp {
                rows.push(Row {
                    prev: p.clone(),
                    next: n.clone(),
                    commits: val.commits,
                    last_time: val.last_time,
                });
            }
        }
        if rows.len() > Self::MAX_BIGRAMS {
            rows.sort_by(|a, b| {
                b.last_time
                    .cmp(&a.last_time)
                    .then_with(|| b.commits.cmp(&a.commits))
            });
            rows.truncate(Self::MAX_BIGRAMS);
        }
        let mut out = String::from("# SebType ja_bigrams 1\n");
        for r in rows {
            out.push_str(&sanitize_tsv_field(&r.prev));
            out.push('\t');
            out.push_str(&sanitize_tsv_field(&r.next));
            out.push('\t');
            out.push_str(&r.commits.to_string());
            out.push('\t');
            out.push_str(&r.last_time.to_string());
            out.push('\n');
        }
        if atomic_write_bytes(
            &Path::new(&self.user_dir).join("ja_bigrams.tsv"),
            out.as_bytes(),
        ) {
            self.bigrams_dirty = false;
            self.pending_bigram_keys.clear();
        }
    }

    pub fn learn_transition(
        &mut self,
        prev_surface: &str,
        next_surface: &str,
        learning: bool,
        undo_out: Option<&mut TransitionUndoRecord>,
    ) {
        if !learning || prev_surface.is_empty() || next_surface.is_empty() {
            return;
        }
        if let Some(u) = undo_out {
            u.prev_surface = prev_surface.to_owned();
            u.next_surface = next_surface.to_owned();
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut ts = now;
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && ts <= self.forgotten.here {
            ts = self.forgotten.here.saturating_add(1);
        }
        let val = self
            .bigrams
            .entry(prev_surface.to_owned())
            .or_default()
            .entry(next_surface.to_owned())
            .or_default();
        val.commits = val.commits.saturating_add(1);
        val.last_time = ts.min(max_stamp);
        self.pending_bigram_keys
            .insert((prev_surface.to_owned(), next_surface.to_owned()));
        self.bigrams_dirty = true;
    }

    pub fn lookup_next(&self, prev_surface: &str, max_results: usize) -> Vec<JaNextMatch> {
        let mut out = Vec::new();
        if prev_surface.is_empty() || max_results == 0 {
            return out;
        }
        let Some(mp) = self.bigrams.get(prev_surface) else {
            return out;
        };
        out.reserve(mp.len());
        for (next, val) in mp {
            out.push(JaNextMatch {
                surface: next.clone(),
                commits: val.commits,
                last_time: val.last_time,
            });
        }
        out.sort_by(|a, b| {
            b.last_time
                .cmp(&a.last_time)
                .then_with(|| b.commits.cmp(&a.commits))
                .then_with(|| a.surface.cmp(&b.surface))
        });
        out.truncate(max_results);
        out
    }
}
