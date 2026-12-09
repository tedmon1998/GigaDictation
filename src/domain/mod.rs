#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: String,
}

impl Shortcut {
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Vec<_> = text.trim().split('+').map(str::trim).collect();
        let mut shortcut = Self {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            key: parts.last()?.to_string(),
        };
        for token in &parts[..parts.len() - 1] {
            let flag = match *token {
                "Ctrl" => &mut shortcut.ctrl,
                "Alt" => &mut shortcut.alt,
                "Shift" => &mut shortcut.shift,
                "Win" => &mut shortcut.win,
                _ => return None,
            };
            if *flag {
                return None;
            }
            *flag = true;
        }
        shortcut.validate().ok()?;
        Some(shortcut)
    }

    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !(self.ctrl || self.alt || self.win) {
            return Err("Добавьте Ctrl, Alt или Win к сочетанию.");
        }
        let letter_or_digit = self.key.len() == 1
            && self
                .key
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        let function = self
            .key
            .strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n) && n != 12);
        if letter_or_digit
            || function
            || [
                "Space", "Left", "Right", "Up", "Down", "Home", "End", "PgUp", "PgDown", "Insert",
                "Delete",
            ]
            .contains(&self.key.as_str())
        {
            Ok(())
        } else {
            Err("Используйте букву, цифру, пробел, клавишу навигации или F1–F24 (кроме F12).")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub recording: Shortcut,
    pub port: Shortcut,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            recording: Shortcut::parse("Ctrl+Space").unwrap(),
            port: Shortcut::parse("Ctrl+Shift+P").unwrap(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Loading,
    Recording,
    Processing,
    Pasting,
    Recovery,
    Error,
}

pub fn validate_port(value: &str) -> Result<u16, &'static str> {
    value
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or("Введите номер порта от 1 до 65535.")
}

pub fn process_name(value: &str) -> Result<String, &'static str> {
    let value = value.trim();
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
    {
        return Err("Укажите имя программы, например notepad.exe, без пути и масок.");
    }
    let mut name = value.to_lowercase();
    if !name.ends_with(".exe") {
        name.push_str(".exe");
    }
    if name == ".exe"
        || name.encode_utf16().count() > 255
        || name.starts_with('.')
        || value.ends_with('.')
    {
        return Err("Некорректное имя программы.");
    }
    Ok(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessSuggestion {
    pub name: String,
    pub instances: usize,
}

pub fn suggest_processes(
    names: impl IntoIterator<Item = String>,
    query: &str,
) -> Vec<ProcessSuggestion> {
    let query = query.trim().to_lowercase();
    let mut grouped = std::collections::BTreeMap::new();
    for name in names {
        let name = name.to_lowercase();
        if name.contains(&query) {
            *grouped.entry(name).or_insert(0) += 1;
        }
    }
    let mut items: Vec<_> = grouped
        .into_iter()
        .map(|(name, instances)| ProcessSuggestion { name, instances })
        .collect();
    items.sort_by(|a, b| {
        (!a.name.starts_with(&query), &a.name).cmp(&(!b.name.starts_with(&query), &b.name))
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn suggestions_match_parts_ignore_case_and_group_instances() {
        let names = [
            "mychrome.exe",
            "chrome.exe",
            "Chrome.EXE",
            "chromedriver.exe",
            "firefox.exe",
        ];
        let results = suggest_processes(names.into_iter().map(str::to_string), " CHR ");
        assert_eq!(
            results.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["chrome.exe", "chromedriver.exe", "mychrome.exe"]
        );
        assert_eq!(results[0].instances, 2);
    }
    #[test]
    fn empty_query_lists_running_names_and_absent_query_returns_none() {
        assert_eq!(
            suggest_processes(["b.exe".into(), "a.exe".into()], "").len(),
            2
        );
        assert!(suggest_processes(["a.exe".into()], "missing").is_empty());
    }
    #[test]
    fn process_names_are_exact_executable_names_not_paths_or_patterns() {
        assert_eq!(process_name(" notepad ").unwrap(), "notepad.exe");
        assert_eq!(process_name("NOTEPAD.EXE").unwrap(), "notepad.exe");
        assert_eq!(process_name("Моя программа").unwrap(), "моя программа.exe");
        for invalid in [
            "",
            " ",
            "*.exe",
            "note?.exe",
            "C:\\notepad.exe",
            "a/b",
            "a\"b",
            ".exe",
            "a\nb",
        ] {
            assert!(process_name(invalid).is_err(), "{invalid}");
        }
    }
    #[test]
    fn requested_defaults_and_strict_shortcut_parsing() {
        let settings = Settings::default();
        assert_eq!(settings.recording.label(), "Ctrl+Space");
        assert_eq!(settings.port.label(), "Ctrl+Shift+P");
        for invalid in ["Ctrl+Ctrl+P", "Ctrl+Unknown+P", "Ctrl+A+B", "Ctrl+"] {
            assert!(Shortcut::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn shortcuts_reject_unsupported_keys_and_missing_modifiers() {
        assert!(Shortcut::parse("Ctrl+Alt+Space").is_some());
        assert!(Shortcut::parse("Ctrl+Shift+F24").is_some());
        assert!(Shortcut::parse("Shift+A").is_none());
        assert!(Shortcut::parse("Ctrl+F12").is_none());
        assert!(Shortcut::parse("Ctrl+F25").is_none());
    }

    #[test]
    fn port_boundaries_are_checked_without_performing_an_operation() {
        for value in ["", "0", "65536", "-1", "3000x"] {
            assert!(validate_port(value).is_err());
        }
        assert_eq!(validate_port("1"), Ok(1));
        assert_eq!(validate_port(" 65535 "), Ok(65535));
    }
}
