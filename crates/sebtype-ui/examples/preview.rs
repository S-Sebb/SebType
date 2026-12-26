//! Headless preview & snapshot generator for `sebtype-ui`.
//!
//! Render a single scene:
//! ```bash
//! cargo run -p sebtype-ui --example preview --features tooling -- \
//!   --scene desktop-languages-en --snap out.png --size 980x680 --scale 2 --settle
//! ```
//!
//! Or render the complete 8-shot Phase 2 visual preview suite in one command:
//! ```bash
//! cargo run -p sebtype-ui --example preview --features tooling -- \
//!   --all /home/tony/t3-apps/SebType/scratch/issue-923/phase2-previews
//! ```

use std::path::PathBuf;
use std::process::Command;

use sebtype_ui::build_app;
use sebtype_ui::model::UiState;

const ALL_SHOTS: &[(&str, &str, &str)] = &[
    ("desktop-languages-en", "980x700", "2"),
    ("desktop-chinese-zh", "980x700", "2"),
    ("desktop-japanese-ja", "980x700", "2"),
    ("desktop-sync-en", "980x700", "2"),
    ("desktop-about-en", "980x700", "2"),
    ("desktop-setup-picnic", "640x620", "2"),
    ("desktop-setup-plain", "640x620", "2"),
    ("mobile-narrow-en", "412x860", "2"),
];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--all") {
        let out_dir = PathBuf::from(args.get(2).map(|s| s.as_str()).unwrap_or("previews"));
        std::fs::create_dir_all(&out_dir).expect("create preview output dir");
        let exe = std::env::current_exe().expect("current exe");
        for &(scene, size, scale) in ALL_SHOTS {
            let png = out_dir.join(format!("{scene}.png"));
            let status = Command::new(&exe)
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .args([
                    "--scene",
                    scene,
                    "--snap",
                    png.to_str().expect("utf8 path"),
                    "--size",
                    size,
                    "--scale",
                    scale,
                    "--settle",
                ])
                .status()
                .expect("spawn preview shot");
            assert!(status.success(), "preview shot failed for scene {scene}");
            println!("rendered {}", png.display());
        }
        return;
    }

    build_app(UiState::default(), (980.0, 700.0), "sebtype-configurator").run();
}
