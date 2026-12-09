//! Exact executable-name matching. No shell, wildcard, or window-title matching.
use super::ports::Outcome;
use std::{
    collections::BTreeSet,
    mem::{size_of, zeroed},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Diagnostics::ToolHelp::*, Threading::*},
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
struct Process {
    pid: u32,
    parent: u32,
    name: String,
}

fn snapshot() -> Result<Vec<Process>, String> {
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(format!(
                "Не удалось получить список процессов: {}",
                GetLastError()
            ));
        }
        let handle = Handle(raw);
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(handle.0, &mut entry) == 0 {
            return Err(format!(
                "Не удалось прочитать список процессов: {}",
                GetLastError()
            ));
        }
        let mut result = Vec::new();
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            result.push(Process {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase(),
            });
            if Process32NextW(handle.0, &mut entry) == 0 {
                if GetLastError() != ERROR_NO_MORE_FILES {
                    return Err(format!("Список процессов изменился: {}", GetLastError()));
                }
                break;
            }
        }
        Ok(result)
    }
}
fn protected_pids(list: &[Process], root: u32) -> BTreeSet<u32> {
    let mut protected = BTreeSet::from([std::process::id(), root]);
    // Include the model worker and other descendants, including in elevated mode.
    loop {
        let previous = protected.len();
        for process in list {
            if process.parent != 0 && protected.contains(&process.parent) {
                protected.insert(process.pid);
            }
        }
        if protected.len() == previous {
            protected.extend([0, 4]);
            return protected;
        }
    }
}
fn handle_matches(handle: HANDLE, expected: &str) -> bool {
    unsafe {
        let mut path = vec![0u16; 32768];
        let mut length = path.len() as u32;
        if QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut length) == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&path[..length as usize]);
        Path::new(&path)
            .file_name()
            .is_some_and(|name| name.to_string_lossy().to_lowercase() == expected)
    }
}

pub fn stop(value: &str, protected_pid: u32) -> Result<Outcome, String> {
    let name = crate::domain::process_name(value).map_err(str::to_string)?;
    let list = snapshot()?;
    let protected = protected_pids(&list, protected_pid);
    let matches: Vec<_> = list.iter().filter(|p| p.name == name).collect();
    if matches.is_empty() {
        return Ok(Outcome {
            message: format!("Программа «{name}» не найдена."),
            needs_admin: false,
        });
    }
    let mut blocked = BTreeSet::new();
    let mut stopped = 0;
    let mut denied = false;
    for process in matches {
        let pid = process.pid;
        if protected.contains(&pid) {
            blocked.insert(pid);
            continue;
        }
        unsafe {
            let raw = OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            );
            if raw.is_null() {
                if GetLastError() == ERROR_ACCESS_DENIED {
                    denied = true;
                }
                continue;
            }
            let handle = Handle(raw);
            // Revalidate the executable on the actual handle to avoid PID-reuse races.
            if !handle_matches(handle.0, &name) {
                continue;
            }
            let mut critical = 0;
            if IsProcessCritical(handle.0, &mut critical) == 0 || critical != 0 {
                blocked.insert(pid);
                continue;
            }
            if TerminateProcess(handle.0, 1) != 0 {
                if WaitForSingleObject(handle.0, 5000) == WAIT_OBJECT_0 {
                    stopped += 1;
                }
            } else if GetLastError() == ERROR_ACCESS_DENIED {
                denied = true;
            }
        }
    }
    let remaining = snapshot()?
        .into_iter()
        .filter(|p| p.name == name && !blocked.contains(&p.pid) && !protected.contains(&p.pid))
        .count();
    Ok(Outcome {
        message: format!(
            "{name}: остановлено {stopped}.\nОсталось: {remaining}. Защищено: {}.",
            blocked.len()
        ),
        needs_admin: denied && remaining != 0,
    })
}

pub fn suggestions(query: &str) -> Result<Vec<crate::domain::ProcessSuggestion>, String> {
    let list = snapshot()?;
    let protected = protected_pids(&list, std::process::id());
    Ok(crate::domain::suggest_processes(
        list.into_iter()
            .filter(|p| p.name.ends_with(".exe") && !protected.contains(&p.pid))
            .map(|p| p.name),
        query,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn own_worker_tree_is_protected_but_unrelated_processes_are_not() {
        let list = vec![
            Process {
                pid: 2000,
                parent: 4,
                name: "unrelated.exe".into(),
            },
            Process {
                pid: 1001,
                parent: 1000,
                name: "python.exe".into(),
            },
            Process {
                pid: 1002,
                parent: 1001,
                name: "child.exe".into(),
            },
            Process {
                pid: 2001,
                parent: 2000,
                name: "python.exe".into(),
            },
        ];
        let protected = protected_pids(&list, 1000);
        assert!(
            protected.contains(&1000) && protected.contains(&1001) && protected.contains(&1002)
        );
        assert!(!protected.contains(&2001));
    }
}
