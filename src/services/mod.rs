pub mod audio;
pub mod inference;
pub mod streaming;

pub fn project_root() -> std::path::PathBuf {
    std::env::var_os("GIGA_DICTATION_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")))
}
