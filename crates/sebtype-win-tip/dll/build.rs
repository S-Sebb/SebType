// Generates sebtype.res (all 中文/日本語 tray icons from pc/icons + Picnic pig PNG) and passes
// sebtype.def + sebtype.res to link.exe when targeting Windows. Apache-2.0, SebType.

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
    println!("cargo:rerun-if-changed=sebtype.def");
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
    let pig_path = repo_root
        .join("windows")
        .join("data")
        .join("sebtype-logo.png");
    println!("cargo:rerun-if-changed={}", pig_path.display());

    let mut writer = res_writer::ResWriter::new();
    for &(id, name) in resource::SEBTYPE_ICONS {
        let mut owned: Vec<(u32, Vec<u8>)> = Vec::with_capacity(resource::ICON_SIZES.len());
        for &sz in resource::ICON_SIZES {
            let p = icons_dir.join(sz.to_string()).join(format!("{name}.png"));
            println!("cargo:rerun-if-changed={}", p.display());
            let data = fs::read(&p)
                .unwrap_or_else(|e| panic!("failed to read tray icon {}: {e}", p.display()));
            owned.push((sz, data));
        }
        let slices: Vec<(u32, &[u8])> = owned.iter().map(|(s, d)| (*s, d.as_slice())).collect();
        writer.add_icon_group(id, &slices);
    }

    let pig_bytes = fs::read(&pig_path)
        .unwrap_or_else(|e| panic!("failed to read Picnic pig {}: {e}", pig_path.display()));
    writer.add_rcdata(resource::IDR_PIG, &pig_bytes);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_path = out_dir.join("sebtype.res");
    fs::write(&res_path, writer.into_bytes()).expect("failed to write sebtype.res");

    let def_path = manifest_dir.join("sebtype.def");
    println!("cargo:rustc-link-arg-cdylib=/DEF:{}", def_path.display());
    println!("cargo:rustc-link-arg-cdylib={}", res_path.display());
}
