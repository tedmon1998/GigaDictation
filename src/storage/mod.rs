use crate::domain::{Settings, Shortcut};
use std::{fs, io, path::PathBuf};

fn path() -> PathBuf {
    data_dir().join("settings.txt")
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("GigaDictationRust")
}

pub fn load() -> Settings {
    let defaults = Settings::default();
    let Ok(text) = fs::read_to_string(path()) else {
        return defaults;
    };
    let mut lines = text.lines();
    let recording = lines
        .next()
        .and_then(Shortcut::parse)
        .unwrap_or(defaults.recording);
    let port = lines
        .next()
        .and_then(Shortcut::parse)
        .unwrap_or(defaults.port);
    if recording == port {
        return Settings::default();
    }
    Settings { recording, port }
}

pub fn save(settings: &Settings) -> io::Result<()> {
    let path = path();
    fs::create_dir_all(path.parent().unwrap())?;
    let pending = path.with_extension("tmp");
    fs::write(
        &pending,
        format!(
            "{}\n{}\n",
            settings.recording.label(),
            settings.port.label()
        ),
    )?;
    fs::rename(pending, path)
}
