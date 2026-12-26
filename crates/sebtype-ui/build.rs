fn main() {
    // The Linux RPM build (linux/sebtype.spec) unpacks sources with epoch-0 timestamps;
    // re-run whenever SEBTYPE_SOURCES changes so Cargo never reuses a stale UI object.
    println!("cargo:rerun-if-env-changed=SEBTYPE_SOURCES");
}
