fn main() {
    // The Linux RPM's build (linux/sebtype.spec) packs all sources with mtime 0, so Cargo
    // skips recompiling sebtype-client against a warm configurator-target unless this crate
    // tracks SEBTYPE_SOURCES too (#423, #923).
    println!("cargo:rerun-if-env-changed=SEBTYPE_SOURCES");
}
