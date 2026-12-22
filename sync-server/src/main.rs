//! SebType self-hosted sync server CLI (#12, #14, #870).
//!
//! Usage:
//!   sebtype-sync serve   --data DIR [--host H] [--port P] [--tls-cert F --tls-key F]
//!   sebtype-sync adduser --data DIR NAME [--password-stdin]
//!   sebtype-sync deluser --data DIR NAME

use sebtype_sync::{add_user, del_user, load_tls_config, serve_blocking, ServerOptions};
use std::{
    env,
    io::{self, BufRead, Write},
    path::PathBuf,
    process,
};

fn usage() -> ! {
    eprintln!(
        "Usage:\n  \
         sebtype-sync serve   --data DIR [--host H] [--port P] [--tls-cert F --tls-key F]\n  \
         sebtype-sync adduser --data DIR NAME [--password-stdin]\n  \
         sebtype-sync deluser --data DIR NAME"
    );
    process::exit(2);
}

fn next_arg(args: &[String], i: &mut usize, flag: &str) -> String {
    *i += 1;
    args.get(*i).cloned().unwrap_or_else(|| {
        eprintln!("sebtype-sync: {flag} requires a value");
        process::exit(2);
    })
}

fn read_password_prompt() -> io::Result<String> {
    eprint!("Password: ");
    let _ = io::stderr().flush();
    #[cfg(unix)]
    let _echo_guard = DisableEcho::try_new();
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    #[cfg(unix)]
    if _echo_guard.is_some() {
        eprintln!();
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

#[cfg(unix)]
struct DisableEcho;

#[cfg(unix)]
impl DisableEcho {
    fn try_new() -> Option<Self> {
        let status = process::Command::new("stty")
            .arg("-echo")
            .stdin(process::Stdio::inherit())
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status()
            .ok()?;
        status.success().then_some(Self)
    }
}

#[cfg(unix)]
impl Drop for DisableEcho {
    fn drop(&mut self) {
        let _ = process::Command::new("stty")
            .arg("echo")
            .stdin(process::Stdio::inherit())
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status();
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
    };
    let rest = &args[1..];
    match cmd {
        "serve" => {
            let mut data: Option<PathBuf> = None;
            let mut host = "127.0.0.1".to_string();
            let mut port: u16 = 8740;
            let mut tls_cert: Option<PathBuf> = None;
            let mut tls_key: Option<PathBuf> = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--data" => data = Some(PathBuf::from(next_arg(rest, &mut i, "--data"))),
                    "--host" => host = next_arg(rest, &mut i, "--host"),
                    "--port" => {
                        let raw = next_arg(rest, &mut i, "--port");
                        port = raw.parse().unwrap_or_else(|_| {
                            eprintln!("sebtype-sync: invalid --port: {raw}");
                            process::exit(2);
                        });
                    }
                    "--tls-cert" => {
                        tls_cert = Some(PathBuf::from(next_arg(rest, &mut i, "--tls-cert")));
                    }
                    "--tls-key" => {
                        tls_key = Some(PathBuf::from(next_arg(rest, &mut i, "--tls-key")));
                    }
                    "-h" | "--help" => usage(),
                    other => {
                        eprintln!("sebtype-sync: unknown option: {other}");
                        process::exit(2);
                    }
                }
                i += 1;
            }
            let Some(data) = data else {
                eprintln!("sebtype-sync: --data is required");
                process::exit(2);
            };
            let tls = match (tls_cert, tls_key) {
                (Some(cert), Some(key)) => match load_tls_config(&cert, &key) {
                    Ok(cfg) => Some(cfg),
                    Err(e) => {
                        eprintln!("sebtype-sync: {e}");
                        process::exit(1);
                    }
                },
                (None, None) => None,
                _ => {
                    eprintln!("sebtype-sync: --tls-cert and --tls-key must both be given");
                    process::exit(2);
                }
            };
            let mut opts = ServerOptions::new(data);
            opts.host = host;
            opts.port = port;
            opts.tls = tls;
            if let Err(e) = serve_blocking(opts) {
                eprintln!("sebtype-sync: {e}");
                process::exit(1);
            }
        }
        "adduser" => {
            let mut data: Option<PathBuf> = None;
            let mut name: Option<String> = None;
            let mut password_stdin = false;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--data" => data = Some(PathBuf::from(next_arg(rest, &mut i, "--data"))),
                    "--password-stdin" => password_stdin = true,
                    "-h" | "--help" => usage(),
                    other if other.starts_with('-') => {
                        eprintln!("sebtype-sync: unknown option: {other}");
                        process::exit(2);
                    }
                    pos => {
                        if name.is_some() {
                            eprintln!("sebtype-sync: unexpected argument: {pos}");
                            process::exit(2);
                        }
                        name = Some(pos.to_string());
                    }
                }
                i += 1;
            }
            let (Some(data), Some(name)) = (data, name) else {
                usage();
            };
            let password = if password_stdin {
                let mut line = String::new();
                if let Err(e) = io::stdin().lock().read_line(&mut line) {
                    eprintln!("sebtype-sync: {e}");
                    process::exit(1);
                }
                line.trim_end_matches(['\r', '\n']).to_string()
            } else {
                match read_password_prompt() {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("sebtype-sync: {e}");
                        process::exit(1);
                    }
                }
            };
            if let Err(e) = add_user(&data, &name, &password) {
                eprintln!("sebtype-sync: {e}");
                process::exit(1);
            }
        }
        "deluser" => {
            let mut data: Option<PathBuf> = None;
            let mut name: Option<String> = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--data" => data = Some(PathBuf::from(next_arg(rest, &mut i, "--data"))),
                    "-h" | "--help" => usage(),
                    other if other.starts_with('-') => {
                        eprintln!("sebtype-sync: unknown option: {other}");
                        process::exit(2);
                    }
                    pos => {
                        if name.is_some() {
                            eprintln!("sebtype-sync: unexpected argument: {pos}");
                            process::exit(2);
                        }
                        name = Some(pos.to_string());
                    }
                }
                i += 1;
            }
            let (Some(data), Some(name)) = (data, name) else {
                usage();
            };
            if let Err(e) = del_user(&data, &name) {
                eprintln!("sebtype-sync: {e}");
                process::exit(1);
            }
        }
        "-h" | "--help" => usage(),
        other => {
            eprintln!("sebtype-sync: unknown command: {other}");
            usage();
        }
    }
}
