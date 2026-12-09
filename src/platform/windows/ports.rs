use std::{
    collections::BTreeSet,
    mem::{size_of, zeroed},
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::*,
    NetworkManagement::IpHelper::*,
    Networking::WinSock::{AF_INET, AF_INET6},
    System::Threading::*,
    UI::{Shell::*, WindowsAndMessaging::SW_HIDE},
};

pub struct Outcome {
    pub message: String,
    pub needs_admin: bool,
}

fn table_rows(
    data: &[u8],
    row_size: usize,
    port_offset: usize,
    pid_offset: usize,
    port: u16,
) -> Result<BTreeSet<u32>, String> {
    let count = u32::from_ne_bytes(
        data.get(..4)
            .ok_or("Повреждена таблица портов")?
            .try_into()
            .unwrap(),
    ) as usize;
    let required = count
        .checked_mul(row_size)
        .and_then(|n| n.checked_add(4))
        .ok_or("Слишком большая таблица портов")?;
    if data.len() < required {
        return Err("Повреждена таблица портов".into());
    }
    let mut owners = BTreeSet::new();
    for row in data[4..required].chunks_exact(row_size) {
        if u16::from_be_bytes(row[port_offset..port_offset + 2].try_into().unwrap()) == port {
            owners.insert(u32::from_ne_bytes(
                row[pid_offset..pid_offset + 4].try_into().unwrap(),
            ));
        }
    }
    Ok(owners)
}

pub fn owners(port: u16) -> Result<BTreeSet<u32>, String> {
    let mut result = BTreeSet::new();
    for (tcp, family, row, port_offset, pid_offset) in [
        (true, AF_INET, 24, 8, 20),
        (true, AF_INET6, 56, 20, 52),
        (false, AF_INET, 12, 4, 8),
        (false, AF_INET6, 28, 20, 24),
    ] {
        unsafe {
            let mut size = 0;
            for attempt in 0..4 {
                let mut buffer = vec![0u8; size as usize];
                let pointer = if buffer.is_empty() {
                    null_mut()
                } else {
                    buffer.as_mut_ptr().cast()
                };
                let code = if tcp {
                    GetExtendedTcpTable(
                        pointer,
                        &mut size,
                        1,
                        family as u32,
                        TCP_TABLE_OWNER_PID_LISTENER,
                        0,
                    )
                } else {
                    GetExtendedUdpTable(
                        pointer,
                        &mut size,
                        1,
                        family as u32,
                        UDP_TABLE_OWNER_PID,
                        0,
                    )
                };
                if code == ERROR_INSUFFICIENT_BUFFER {
                    if attempt == 3 {
                        return Err("Таблица портов изменилась. Повторите попытку.".into());
                    }
                    continue;
                }
                if code != 0 {
                    return Err(format!("Windows не вернула таблицу портов: {code}"));
                }
                result.extend(table_rows(&buffer, row, port_offset, pid_offset, port)?);
                break;
            }
        }
    }
    Ok(result)
}

pub fn release(port: u16, protected_pid: u32) -> Result<Outcome, String> {
    let initial = owners(port)?;
    if initial.is_empty() {
        return Ok(Outcome {
            message: format!("Порт {port} уже свободен."),
            needs_admin: false,
        });
    }
    let mut denied = false;
    for pid in initial {
        if [0, 4, std::process::id(), protected_pid].contains(&pid) {
            continue;
        }
        unsafe {
            let handle = OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            );
            if handle.is_null() {
                if GetLastError() == ERROR_ACCESS_DENIED {
                    denied = true;
                }
                continue;
            }
            let mut critical = 0;
            let safe = IsProcessCritical(handle, &mut critical) != 0 && critical == 0;
            if safe && owners(port).is_ok_and(|set| set.contains(&pid)) {
                if TerminateProcess(handle, 1) != 0 {
                    WaitForSingleObject(handle, 5000);
                } else if GetLastError() == ERROR_ACCESS_DENIED {
                    denied = true;
                }
            }
            CloseHandle(handle);
        }
    }
    let remaining = owners(port)?;
    let message = if remaining.is_empty() {
        format!("Порт {port} освобождён.")
    } else {
        format!(
            "Порт {port} всё ещё занят (PID: {}). Процесс защищён или перезапустился.",
            remaining
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok(Outcome {
        message,
        needs_admin: denied && !remaining.is_empty(),
    })
}

pub fn release_with_elevation(port: u16) -> String {
    let outcome = match release(port, std::process::id()) {
        Ok(value) => value,
        Err(error) => return error,
    };
    if !outcome.needs_admin {
        return outcome.message;
    }
    elevate(&format!("--release-port {port}"))
}

pub fn stop_process_with_elevation(name: &str) -> String {
    let name = match crate::domain::process_name(name) {
        Ok(name) => name,
        Err(error) => return error.into(),
    };
    let outcome = match super::processes::stop(&name, std::process::id()) {
        Ok(value) => value,
        Err(error) => return error,
    };
    if !outcome.needs_admin {
        return outcome.message;
    }
    let elevated = elevate(&format!("--stop-process \"{name}\""));
    format!("{}\n{elevated}", outcome.message)
}

fn elevate(operation: &str) -> String {
    let dir = crate::storage::data_dir();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return error.to_string();
    }
    let output = dir.join(format!("process-result-{}.json", std::process::id()));
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return error.to_string(),
    };
    let params = format!(
        "{operation} --protect-pid {} --output \"{}\"",
        std::process::id(),
        output.display()
    );
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let exe_wide = wide(&exe.to_string_lossy());
    let params = wide(&params);
    let verb = wide("runas");
    unsafe {
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = exe_wide.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            return if GetLastError() == ERROR_CANCELLED {
                "Запрос администратора отменён.".into()
            } else {
                format!("Не удалось запустить помощник: {}", GetLastError())
            };
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        CloseHandle(info.hProcess);
    }
    let result = std::fs::read_to_string(&output)
        .unwrap_or_else(|e| format!("Не получен результат помощника: {e}"));
    let _ = std::fs::remove_file(output);
    result
}

pub fn helper(args: &[String]) -> Result<(), String> {
    let value = |name: &str| {
        args.iter()
            .position(|s| s == name)
            .and_then(|i| args.get(i + 1))
    };
    let protect = value("--protect-pid")
        .ok_or("Нет PID владельца")?
        .parse()
        .map_err(|_| "Неверный PID")?;
    let output = PathBuf::from(value("--output").ok_or("Нет файла результата")?);
    // An elevated helper may only write its own result into the application's directory.
    if output.parent() != Some(crate::storage::data_dir().as_path())
        || !output
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .starts_with("process-result-")
    {
        return Err("Недопустимый путь результата".into());
    }
    let outcome = if let Some(name) = value("--stop-process") {
        super::processes::stop(name, protect)
    } else {
        let port = crate::domain::validate_port(value("--release-port").ok_or("Нет номера порта")?)
            .map_err(str::to_string)?;
        release(port, protect)
    };
    let result = outcome.map(|v| v.message).unwrap_or_else(|e| e);
    std::fs::write(output, result).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decodes_network_order_ports_and_rejects_truncated_tables() {
        let mut data = vec![0; 28];
        data[..4].copy_from_slice(&1u32.to_ne_bytes());
        data[12..14].copy_from_slice(&3000u16.to_be_bytes());
        data[24..28].copy_from_slice(&1234u32.to_ne_bytes());
        assert_eq!(
            table_rows(&data, 24, 8, 20, 3000).unwrap(),
            BTreeSet::from([1234])
        );
        assert!(table_rows(&data, 24, 8, 20, 3001).unwrap().is_empty());
        assert!(table_rows(&data[..20], 24, 8, 20, 3000).is_err());
    }
}
