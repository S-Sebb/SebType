//! One run of a private standalone `sebtype-im` for `perf.sh` (#655, #659, #789).

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use crate::private_sebtype::{
    char_to_keysym, ibus_process_key_event, SebTypeDaemon, DEFAULT_CAP, IBUS_RELEASE_MASK,
};

const QUIET_NS: u64 = 250_000_000; // 0.25 s

fn memory(pid: u32) -> Result<(u64, u64), String> {
    let text = fs::read_to_string(format!("/proc/{pid}/status"))
        .map_err(|e| format!("/proc/{pid}/status: {e}"))?;
    let mut rss = None;
    let mut hwm = None;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k == "VmRSS" {
                rss = v
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok());
            } else if k == "VmHWM" {
                hwm = v
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok());
            }
        }
    }
    Ok((
        rss.ok_or_else(|| format!("VmRSS missing in /proc/{pid}/status"))?,
        hwm.ok_or_else(|| format!("VmHWM missing in /proc/{pid}/status"))?,
    ))
}

fn kinds(pid: u32) -> Result<BTreeMap<&'static str, u64>, String> {
    let text = fs::read_to_string(format!("/proc/{pid}/smaps"))
        .map_err(|e| format!("/proc/{pid}/smaps: {e}"))?;
    let mut sums: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut name = String::new();
    for line in text.lines() {
        let head: Vec<&str> = line.split_whitespace().collect();
        if head.is_empty() {
            continue;
        }
        if !head[0].ends_with(':') {
            name = if head.len() > 5 {
                head[5].to_string()
            } else {
                String::new()
            };
        } else if head[0] == "Rss:" && head.len() >= 2 {
            let kind = if name.contains("/sebtype/")
                && (name.ends_with(".dict") || name.ends_with(".sblm"))
            {
                "dict_files"
            } else if name.starts_with('/') {
                "other_files"
            } else {
                "anon"
            };
            let kb: u64 = head[1].parse().unwrap_or(0);
            *sums.entry(kind).or_insert(0) += kb;
        }
    }
    Ok(sums)
}

fn cpu_ms(pid: u32) -> Result<u64, String> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_err(|e| format!("/proc/{pid}/stat: {e}"))?;
    let rest = text
        .rsplit_once(')')
        .ok_or_else(|| format!("malformed /proc/{pid}/stat"))?
        .1;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if fields.len() <= 12 {
        return Err(format!("too few fields in /proc/{pid}/stat"));
    }
    let utime: u64 = fields[11].parse().map_err(|e| format!("utime: {e}"))?;
    let stime: u64 = fields[12].parse().map_err(|e| format!("stime: {e}"))?;
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks <= 0 {
        return Err("invalid SC_CLK_TCK".to_string());
    }
    Ok((utime + stime) * 1000 / ticks as u64)
}

fn timed(daemon: &SebTypeDaemon, keys: &str) -> Result<Vec<u64>, String> {
    let mut times = Vec::with_capacity(keys.chars().count());
    for ch in keys.chars() {
        let sym = char_to_keysym(ch);
        let start = daemon.epoch.elapsed().as_nanos() as u64;
        daemon.last_update_ns.store(start, Ordering::Release);
        let _ = ibus_process_key_event(&daemon.conn, &daemon.ic_path, sym, 0, 0)?;
        let done = daemon.epoch.elapsed().as_nanos() as u64;
        loop {
            let last = daemon.last_update_ns.load(Ordering::Acquire).max(done);
            let now = daemon.epoch.elapsed().as_nanos() as u64;
            if now.saturating_sub(last) >= QUIET_NS {
                times.push(last.saturating_sub(start) / 1000);
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let _ = ibus_process_key_event(&daemon.conn, &daemon.ic_path, sym, 0, IBUS_RELEASE_MASK)?;
    }
    Ok(times)
}

fn typing(
    lang: &str,
    inputs: &[String],
    daemon: &SebTypeDaemon,
    out: &str,
    which: &str,
    run: &str,
) -> Result<(), String> {
    if !daemon.language(lang)? {
        return Err(format!("{lang} didn't take keys"));
    }
    let cpu = cpu_ms(daemon.pid())?;
    let mut keys = String::new();
    for inp in inputs {
        keys.push_str(inp);
        keys.push(' ');
    }
    let times = timed(daemon, &keys)?;
    let rss = memory(daemon.pid())?.0;
    let delta_cpu = cpu_ms(daemon.pid())?.saturating_sub(cpu);
    let times_str: Vec<String> = times.iter().map(|t| t.to_string()).collect();
    println!("{lang}_rss_kb={rss}");
    println!("{lang}_keys_us={}", times_str.join(","));
    println!("{lang}_cpu_ms={delta_cpu}");
    let _ = io::stdout().flush();
    fs::copy(
        format!("/proc/{}/smaps", daemon.pid()),
        format!("{out}/pc-perf-sebtype-{which}-{run}-smaps-{lang}.txt"),
    )
    .map_err(|e| format!("copy smaps: {e}"))?;
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    if args.len() != 5 {
        eprintln!(
            "Usage: sebtype-tools perf-sebtype <out> <sebtype|sebtype-pinyin> <run> <zh-inputs> <ja-inputs>"
        );
        return 2;
    }
    let out = &args[0];
    let which = &args[1];
    let run_id = &args[2];
    let zh_file = &args[3];
    let ja_file = &args[4];

    let res = (|| -> Result<(), String> {
        let zh: Vec<String> = fs::read_to_string(zh_file)
            .map_err(|e| format!("{zh_file}: {e}"))?
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let ja: Vec<String> = fs::read_to_string(ja_file)
            .map_err(|e| format!("{ja_file}: {e}"))?
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();

        let log_prefix = format!("{out}/pc-perf-sebtype-{which}-{run_id}");
        let mut first = SebTypeDaemon::start(
            Path::new(&format!("{log_prefix}-first.log")),
            true,
            DEFAULT_CAP,
        )?;
        if !first.language("zh")? {
            first.stop();
            return Err("zh didn't take keys at the first start".to_string());
        }
        let mut warmup = String::new();
        for inp in zh.iter().take(3) {
            warmup.push_str(inp);
            warmup.push(' ');
        }
        let _ = timed(&first, &warmup)?;
        println!("first_hwm_kb={}", memory(first.pid())?.1);
        let _ = io::stdout().flush();
        first.stop();

        let mut d =
            SebTypeDaemon::start(Path::new(&format!("{log_prefix}.log")), true, DEFAULT_CAP)?;
        println!("start_rss_kb={}", memory(d.pid())?.0);
        let _ = io::stdout().flush();
        typing("zh", &zh, &d, out, which, run_id)?;
        for (kind, kb) in kinds(d.pid())? {
            println!("zh_{kind}_kb={kb}");
        }
        typing("ja", &ja, &d, out, which, run_id)?;
        d.stop();
        Ok(())
    })();

    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
