use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::adb::{Adb, AdbRunner, Error, Result};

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
    timing_checks: HashSet<String>,
    perf_run: bool,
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
            timing_checks: HashSet::new(),
            perf_run: false,
        })
    }

    /// Configures checks that only run when `PERF_RUN` is enabled (such as `settings-smooth-scrolling`).
    pub fn set_timing_checks(&mut self, checks: HashSet<String>, perf_run: bool) {
        self.timing_checks = checks;
        self.perf_run = perf_run;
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
            .map_err(|e| {
                Error::fail(format!("failed to open {}: {e}", self.times_path.display()))
            })?;
        f.write_all(text.as_bytes()).map_err(|e| {
            Error::fail(format!(
                "failed to write {}: {e}",
                self.times_path.display()
            ))
        })?;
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
        f: F,
    ) -> Result<()>
    where
        F: FnMut(&HashSet<String>) -> Result<String>,
    {
        let adb_runner: Option<&dyn AdbRunner> = adb.map(|a| a as &dyn AdbRunner);
        self.run_check_with_hooks(name, needs, adb_runner, f, |_, _| String::new())
    }

    /// Generalized check runner accepting any `AdbRunner` and a `warn_fn(name, run_idx)` hook
    /// invoked right after each run to append optional `WARN: ...` details (e.g. #352 recoveries).
    pub fn run_check_with_hooks<F, W>(
        &mut self,
        name: &str,
        needs: &[&str],
        adb: Option<&dyn AdbRunner>,
        mut f: F,
        mut warn_fn: W,
    ) -> Result<()>
    where
        F: FnMut(&HashSet<String>) -> Result<String>,
        W: FnMut(&str, usize) -> String,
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
        if self.timing_checks.contains(name) && !self.perf_run {
            if !self.prefixes.is_empty() {
                self.record_result(
                    "SKIP",
                    name,
                    "timing check, runs only with PERF_RUN=1 (#54)",
                )?;
            }
            return Ok(());
        }

        let runs = if self.prefixes.iter().any(|p| name.starts_with(p.as_str())) {
            self.repeat
        } else {
            1
        };

        let mut all_passed = true;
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
            let warn = warn_fn(name, run);

            match outcome {
                Ok(detail) => {
                    self.record_result("PASS", name, &format!("{detail}{of}{warn}"))?;
                }
                Err(Error::Skip(detail)) => {
                    all_passed = false;
                    self.record_result("SKIP", name, &format!("{detail}{of}{warn}"))?;
                }
                Err(Error::Fail(msg) | Error::Fault(msg)) => {
                    all_passed = false;
                    self.record_result("FAIL", name, &format!("{msg}{of}{warn}"))?;
                    if let Some(adb) = adb {
                        let suffix = if runs > 1 {
                            format!("-{run}")
                        } else {
                            String::new()
                        };
                        let logcat_path = self.logdir.join(format!("{name}{suffix}.logcat"));
                        if let Ok(dump) = adb.run(
                            &["logcat", "-d"],
                            std::time::Duration::from_secs(120),
                            false,
                        ) {
                            let _ = std::fs::write(logcat_path, dump);
                        }
                    }
                }
            }
        }
        if all_passed {
            self.passed.insert(name.to_string());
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
            Err(Error::Fail(msg) | Error::Fault(msg)) => {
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
