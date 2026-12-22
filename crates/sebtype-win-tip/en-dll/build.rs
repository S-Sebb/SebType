// Generates sebtype-en.res (IDI_EN tray icon from pc/icons) and passes sebtype-en.def +
// sebtype-en.res to link.exe when targeting Windows. Apache-2.0, SebType.

#[allow(dead_code)]
#[path = "../src/res_writer.rs"]
mod res_writer;
#[allow(dead_code)]
#[path = "../src/resource.rs"]
mod resource;

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=sebtype-en.def");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let repo_root = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let icons_dir = repo_root.join("pc").join("icons");

    let mut owned: Vec<(u32, Vec<u8>)> = Vec::with_capacity(resource::ICON_SIZES.len());
    for &sz in resource::ICON_SIZES {
        let p = icons_dir.join(sz.to_string()).join("en.png");
        println!("cargo:rerun-if-changed={}", p.display());
        let data = fs::read(&p)
            .unwrap_or_else(|e| panic!("failed to read English tray icon {}: {e}", p.display()));
        owned.push((sz, data));
    }
    let slices: Vec<(u32, &[u8])> = owned.iter().map(|(s, d)| (*s, d.as_slice())).collect();

    let mut writer = res_writer::ResWriter::new();
    writer.add_icon_group(resource::IDI_EN, &slices);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_path = out_dir.join("sebtype-en.res");
    fs::write(&res_path, writer.into_bytes()).expect("failed to write sebtype-en.res");

    let def_path = manifest_dir.join("sebtype-en.def");
    println!("cargo:rustc-link-arg-cdylib=/DEF:{}", def_path.display());
    println!("cargo:rustc-link-arg-cdylib={}", res_path.display());
}
