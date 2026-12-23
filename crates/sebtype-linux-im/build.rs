// Build script for sebtype-linux-im: exposes SEBTYPE_VERSION from ../../VERSION and probes Linux
// system C libraries via pkg-config so portable logic tests also run on hosts without desktop dev
// libraries while RPM builds require all libraries via SEBTYPE_LINUX_IM_REQUIRE_SYSTEM_LIBS=1.
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const REQUIRED_PKGS: &[&str] = &[
    "libsystemd",
    "libpng",
    "wayland-client",
    "xkbcommon",
    "xcb",
    "xcb-randr",
    "cairo",
    "pango",
    "pangocairo",
];

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_system_libs)");
    println!("cargo:rerun-if-env-changed=SEBTYPE_LINUX_IM_REQUIRE_SYSTEM_LIBS");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let version_path = manifest_dir.join("../../VERSION");
    println!("cargo:rerun-if-changed={}", version_path.display());
    let version = fs::read_to_string(&version_path)
        .ok()
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.0.0".to_string());
    println!("cargo:rustc-env=SEBTYPE_VERSION={version}");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let require = env::var("SEBTYPE_LINUX_IM_REQUIRE_SYSTEM_LIBS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    if target_os != "linux" {
        if require {
            panic!("sebtype-linux-im requires target_os = linux when SEBTYPE_LINUX_IM_REQUIRE_SYSTEM_LIBS=1");
        }
        return;
    }

    let output = Command::new("pkg-config")
        .arg("--libs")
        .args(REQUIRED_PKGS)
        .output();

    match output {
        Ok(out) if out.status.success() => {
            println!("cargo:rustc-cfg=has_system_libs");
            let flags = String::from_utf8_lossy(&out.stdout);
            for token in flags.split_whitespace() {
                if let Some(dir) = token.strip_prefix("-L") {
                    if !dir.is_empty() {
                        println!("cargo:rustc-link-search=native={dir}");
                    }
                } else if let Some(lib) = token.strip_prefix("-l") {
                    if !lib.is_empty() {
                        println!("cargo:rustc-link-lib={lib}");
                    }
                }
            }
            // Ensure --as-needed drops unused transitive libs so RPM Requires stay minimal & ABI-stable.
            println!("cargo:rustc-link-arg=-Wl,--as-needed");
        }
        Ok(out) => {
            if require {
                panic!(
                    "pkg-config failed for {:?}: {}",
                    REQUIRED_PKGS,
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
        Err(err) => {
            if require {
                panic!("failed to invoke pkg-config: {err}");
            }
        }
    }
}
