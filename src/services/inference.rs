use crossbeam_channel::{Receiver, unbounded};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
};

pub struct Inference {
    child: Child,
    input: ChildStdin,
    pub events: Receiver<Value>,
}

impl Inference {
    pub fn spawn() -> Result<Self, String> {
        use std::os::windows::process::CommandExt;
        let root = super::project_root();
        let python = root.join(".venv/Scripts/python.exe");
        if !python.is_file() {
            return Err("Не найдено окружение моделей. Выполните worker/setup.ps1".into());
        }
        let logs = crate::storage::data_dir();
        std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
        let stderr =
            std::fs::File::create(logs.join("inference.log")).map_err(|e| e.to_string())?;
        let mut child = Command::new(python)
            .arg("-u")
            .arg(root.join("worker/inference.py"))
            .arg("--cache-dir")
            .arg(root.join("work/models"))
            .env("PYTHONIOENCODING", "utf-8")
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .map_err(|e| format!("Не удалось запустить модели: {e}"))?;
        let input = child.stdin.take().ok_or("Нет канала команд моделей")?;
        let output = child.stdout.take().ok_or("Нет канала событий моделей")?;
        let (tx, events) = unbounded();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let event = match line {
                    Ok(line) => serde_json::from_str::<Value>(&line).unwrap_or_else(|e| json!({"event":"error", "message":format!("Ошибка протокола моделей: {e}")})),
                    Err(e) => json!({"event":"error", "message":e.to_string()}),
                };
                if tx.send(event).is_err() {
                    return;
                }
            }
            let _ = tx.send(json!({"event":"exited", "message":"Процесс моделей завершился. Проверьте inference.log и нажмите «Повторить»."}));
        });
        Ok(Self {
            child,
            input,
            events,
        })
    }

    pub fn transcribe(&mut self, id: u64, path: &Path) -> Result<(), String> {
        let request = json!({"op":"transcribe", "id":id, "path":path});
        writeln!(self.input, "{request}")
            .and_then(|_| self.input.flush())
            .map_err(|e| e.to_string())
    }
}

impl Drop for Inference {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "loads real local models and transcribes the supplied Russian WAV fixture"]
    fn real_models_transcribe_russian_via_rust_bridge() {
        let path =
            std::env::var_os("GIGA_DICTATION_TEST_WAV").expect("Set GIGA_DICTATION_TEST_WAV");
        let mut worker = Inference::spawn().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut sent = false;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let event = worker.events.recv_timeout(remaining).unwrap();
            match event["event"].as_str() {
                Some("ready") => {
                    worker.transcribe(42, Path::new(&path)).unwrap();
                    sent = true;
                }
                Some("result") => {
                    assert!(sent);
                    assert_eq!(event["id"], 42);
                    let text = event["text"].as_str().unwrap().to_lowercase();
                    assert!(
                        text.contains("проверка") && text.contains("программа"),
                        "{text}"
                    );
                    eprintln!("Real model transcript: {text}");
                    break;
                }
                Some("error" | "exited") => panic!("Worker failed: {event}"),
                _ => {}
            }
        }
    }
}
