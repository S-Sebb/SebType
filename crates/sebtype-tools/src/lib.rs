pub mod check_downloads;
pub mod compare_table;
pub mod perf_compare;
pub mod perf_reference;
pub mod rdp_keys;
pub mod sdl_game;
pub mod userdb_to_futo_backup;

#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod candidate_window;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod perf_sebtype;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod private_sebtype;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod setup_wizard;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod test_forget;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod test_game_keys;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod test_learned_sync;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod test_not_ready;
#[cfg(all(target_os = "linux", feature = "linux-tools"))]
pub mod test_update;
