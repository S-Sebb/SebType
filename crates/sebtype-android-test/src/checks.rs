use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::adb::{Adb, Error, Result};

/// Preserves Python's `try ... finally` error semantics:
/// if the check body failed, returns the body error; otherwise returns the cleanup error if any.
pub fn finish_with_cleanup<T>(body: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (body, cleanup) {
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(e),
        (Ok(val), Ok(())) => Ok(val),
    }
}

/// Accumulates the first cleanup error across multiple unconditional cleanup steps.
#[derive(Default)]
pub struct CleanupErrors(Option<Error>);

impl CleanupErrors {
    pub fn record<T>(&mut self, res: Result<T>) {
        if let Err(e) = res {
            if self.0.is_none() {
                self.0 = Some(e);
            }
        }
    }

    pub fn into_result(self) -> Result<()> {
        match self.0 {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

fn panic_payload_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected panic".to_string()
    }
}

/// Formats a single result line: `STATUS name` or `STATUS name: detail`.
pub fn format_result_line(status: &str, name: &str, detail: &str) -> String {
    if detail.is_empty() {
        format!("{status} {name}")
    } else {
        format!("{status} {name}: {detail}")
    }
}

/// Prints a result line to stdout and appends it to `results_path`, propagating I/O errors.
pub fn write_result(results_path: &Path, status: &str, name: &str, detail: &str) -> Result<()> {
    let line = format_result_line(status, name, detail);
    println!("{line}");
    let _ = std::io::stdout().flush();
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(results_path)
        .map_err(|e| Error::fail(format!("failed to open {}: {e}", results_path.display())))?;
    writeln!(f, "{line}")
        .map_err(|e| Error::fail(format!("failed to write {}: {e}", results_path.display())))?;
    Ok(())
}

/// Parses `SEBTYPE_CHECKS` into non-empty comma-separated prefixes.
pub fn parse_prefixes(raw: &str) -> Vec<String> {
    raw.split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Metadata for dependency resolution (shared across `chinese` and future `settings`).
#[derive(Debug, Clone)]
pub struct CheckSpec {
    pub name: String,
    pub needs: Vec<String>,
    pub after: Vec<String>,
}

/// Resolves which checks should run given `prefixes` and an `all_alias` (e.g. `"chinese-run"`).
///
/// Returns `None` when all checks should run, or `Some(set)` containing every check whose name
/// starts with a prefix plus all transitive `needs` and `after` dependencies.
pub fn resolve_wanted(
    specs: &[CheckSpec],
    prefixes: &[String],
    all_alias: &str,
) -> Option<HashSet<String>> {
    if prefixes.is_empty() || prefixes.iter().any(|p| p == all_alias) {
        return None;
    }
    let dep_map: HashMap<&str, Vec<&str>> = specs
        .iter()
        .map(|s| {
            let mut deps: Vec<&str> = s.needs.iter().map(String::as_str).collect();
            deps.extend(s.after.iter().map(String::as_str));
            (s.name.as_str(), deps)
        })
        .collect();

    let mut todo: Vec<&str> = specs
        .iter()
        .filter(|s| prefixes.iter().any(|p| s.name.starts_with(p.as_str())))
        .map(|s| s.name.as_str())
        .collect();

    let mut run = HashSet::new();
    while let Some(name) = todo.pop() {
        if run.insert(name.to_string()) {
            if let Some(deps) = dep_map.get(name) {
                todo.extend(deps.iter().copied());
            }
        }
    }
    Some(run)
}

/// Stateful check runner with dependency skipping, `SEBTYPE_CHECKS` filtering, `SEBTYPE_REPEAT`,
/// `check-times.txt` timing, panic containment (`catch_unwind`), and per-failure logcat capture.
pub struct CheckRunner {
    results_path: PathBuf,
    times_path: PathBuf,
    logdir: PathBuf,
    prefixes: Vec<String>,
    repeat: usize,
    wanted: Option<HashSet<String>>,
    passed: HashSet<String>,
}

impl CheckRunner {
    pub fn new(
        results_path: PathBuf,
        times_path: PathBuf,
        logdir: PathBuf,
        prefixes: Vec<String>,
        repeat: usize,
        wanted: Option<HashSet<String>>,
    ) -> Result<Self> {
        // Truncate/create check-times.txt up front, matching chinese.py.
        File::create(&times_path)?;
        Ok(Self {
            results_path,
            times_path,
            logdir,
            prefixes,
            repeat: repeat.max(1),
            wanted,
            passed: HashSet::new(),
        })
    }

    pub fn is_empty_selection(&self) -> bool {
        matches!(&self.wanted, Some(set) if set.is_empty())
    }

    pub fn is_wanted(&self, name: &str) -> bool {
        match &self.wanted {
            None => true,
            Some(set) => set.contains(name),
        }
    }

    pub fn has_passed(&self, name: &str) -> bool {
        self.passed.contains(name)
    }

    pub fn record_result(&self, status: &str, name: &str, detail: &str) -> Result<()> {
        write_result(&self.results_path, status, name, detail)
    }

    fn append_time(&self, text: &str) -> Result<()> {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.times_path)
            .map_err(|e| Error::fail(format!("failed to open {}: {e}", self.times_path.display())))?;
        f.write_all(text.as_bytes())
            .map_err(|e| Error::fail(format!("failed to write {}: {e}", self.times_path.display())))?;
        Ok(())
    }

    /// Runs a single check if selected and its `needs` have passed.
    ///
    /// Check failures and unexpected panics are recorded as `FAIL` (with logcat capture) so
    /// subsequent checks still run. Returns `Err` only if writing results/times fails.
    pub fn run_check<F>(
        &mut self,
        name: &str,
        needs: &[&str],
        adb: Option<&Adb>,
        mut f: F,
    ) -> Result<()>
    where
        F: FnMut(&HashSet<String>) -> Result<String>,
    {
        if !self.is_wanted(name) {
            return Ok(());
        }
        let missing: Vec<&str> = needs
            .iter()
            .copied()
            .filter(|n| !self.passed.contains(*n))
            .collect();
        if !missing.is_empty() {
            self.record_result("SKIP", name, &format!("needs {}", missing.join(", ")))?;
            return Ok(());
        }

        let runs = if self
            .prefixes
            .iter()
            .any(|p| name.starts_with(p.as_str()))
        {
            self.repeat
        } else {
            1
        };

        for run in 1..=runs {
            let of = if runs > 1 {
                format!(" (run {run}/{runs})")
            } else {
                String::new()
            };
            self.append_time(&format!("{name}{of}: "))?;
            let start = Instant::now();
            let outcome = match catch_unwind(AssertUnwindSafe(|| f(&self.passed))) {
                Ok(res) => res,
                Err(payload) => Err(Error::fail(format!(
                    "panic: {}",
                    panic_payload_message(payload)
                ))),
            };
            self.append_time(&format!("{:.0} s\n", start.elapsed().as_secs_f64()))?;

            match outcome {
                Ok(detail) => {
                    self.passed.insert(name.to_string());
                    self.record_result("PASS", name, &format!("{detail}{of}"))?;
                }
                Err(Error::Skip(detail)) => {
                    self.record_result("SKIP", name, &format!("{detail}{of}"))?;
                }
                Err(Error::Fail(msg)) => {
                    self.record_result("FAIL", name, &format!("{msg}{of}"))?;
                    if let Some(adb) = adb {
                        let suffix = if runs > 1 {
                            format!("-{run}")
                        } else {
                            String::new()
                        };
                        let logcat_path = self.logdir.join(format!("{name}{suffix}.logcat"));
                        if let Ok(dump) = adb.logcat_dump() {
                            let _ = std::fs::write(logcat_path, dump);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Sequential runner where any failure skips all subsequent checks (used by `update`).
pub struct SequentialRunner {
    prefix: String,
    results_path: PathBuf,
    logdir: PathBuf,
    first_failed: Option<String>,
}

impl SequentialRunner {
    pub fn new(prefix: impl Into<String>, results_path: PathBuf, logdir: PathBuf) -> Self {
        Self {
            prefix: prefix.into(),
            results_path,
            logdir,
            first_failed: None,
        }
    }

    pub fn run_check<F>(&mut self, name: &str, adb: Option<&Adb>, f: F) -> Result<()>
    where
        F: FnOnce() -> Result<String>,
    {
        let full_name = if self.prefix.is_empty() {
            name.to_string()
        } else {
            format!("{}-{name}", self.prefix)
        };
        if let Some(ref failed) = self.first_failed {
            write_result(
                &self.results_path,
                "SKIP",
                &full_name,
                &format!("after {failed} failed"),
            )?;
            return Ok(());
        }
        let outcome = match catch_unwind(AssertUnwindSafe(f)) {
            Ok(res) => res,
            Err(payload) => Err(Error::fail(format!(
                "panic: {}",
                panic_payload_message(payload)
            ))),
        };
        match outcome {
            Ok(detail) => {
                write_result(&self.results_path, "PASS", &full_name, &detail)?;
            }
            Err(Error::Skip(detail)) => {
                write_result(&self.results_path, "SKIP", &full_name, &detail)?;
            }
            Err(Error::Fail(msg)) => {
                self.first_failed = Some(name.to_string());
                write_result(&self.results_path, "FAIL", &full_name, &msg)?;
                if let Some(adb) = adb {
                    if let Ok(dump) = adb.logcat_dump() {
                        let _ = std::fs::write(self.logdir.join(format!("{name}.logcat")), dump);
                    }
                }
            }
        }
        Ok(())
    }
}
