use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use serde_json::{Value, json};
#[cfg(test)]
use std::path::Path;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
};

pub struct Inference {
    child: Child,
    input: Sender<Value>,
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
        let mut pipe = child.stdin.take().ok_or("Нет канала команд моделей")?;
        let output = child.stdout.take().ok_or("Нет канала событий моделей")?;
        let (tx, events) = unbounded();
        let errors = tx.clone();
        let (input, requests) = bounded::<Value>(32);
        std::thread::spawn(move || {
            while let Ok(request) = requests.recv() {
                if let Err(error) = writeln!(pipe, "{request}").and_then(|_| pipe.flush()) {
                    let _ = errors.send(json!({"event":"error", "stage":"transport",
                        "message":format!("Поток моделей недоступен: {error}")}));
                    return;
                }
            }
        });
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

    #[cfg(test)]
    pub fn transcribe(&mut self, id: u64, path: &Path) -> Result<(), String> {
        let request = json!({"op":"transcribe", "id":id, "path":path});
        self.send(request)
    }
    pub fn send(&self, request: Value) -> Result<(), String> {
        self.input.try_send(request).map_err(|_| {
            "Обработчик не успевает за записью или остановлен. Запись прервана без потери уже введённого текста.".into()
        })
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
    #[ignore = "streams a real Russian WAV through VoxLock/GigaAM and requires local models"]
    fn real_models_emit_text_before_finish_without_duplicate_final() {
        use crate::services::streaming::Transcript;
        let path =
            std::env::var_os("GIGA_DICTATION_TEST_WAV").expect("Set GIGA_DICTATION_TEST_WAV");
        let mut wav = hound::WavReader::open(path).unwrap();
        let spec = wav.spec();
        assert_eq!(spec.bits_per_sample, 16);
        let interleaved: Vec<f32> = wav
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect();
        let samples: Vec<f32> = interleaved
            .chunks(spec.channels as usize)
            .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
            .collect();
        let worker = Inference::spawn().unwrap();
        loop {
            let event = worker
                .events
                .recv_timeout(std::time::Duration::from_secs(120))
                .unwrap();
            match event["event"].as_str() {
                Some("ready") => break,
                Some("error" | "exited") => panic!("{event}"),
                _ => {}
            }
        }
        worker
            .send(json!({"op":"start", "id":77, "sample_rate":spec.sample_rate}))
            .unwrap();
        let middle = samples.len() / 2;
        for packet in samples[..middle].chunks(spec.sample_rate as usize / 4) {
            worker
                .send(json!({"op":"chunk", "id":77, "samples":packet}))
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let mut transcript = Transcript::default();
        let mut inserted = String::new();
        loop {
            let event = worker
                .events
                .recv_timeout(std::time::Duration::from_secs(120))
                .unwrap();
            match event["event"].as_str() {
                Some("partial") => {
                    transcript.update(event["text"].as_str().unwrap()).unwrap();
                    inserted.push_str(transcript.pending());
                    transcript.acknowledge();
                    eprintln!("Before finish: {inserted}");
                    break;
                }
                Some("error" | "exited") => panic!("{event}"),
                _ => {}
            }
        }
        assert!(!inserted.is_empty());
        for packet in samples[middle..].chunks(spec.sample_rate as usize / 4) {
            worker
                .send(json!({"op":"chunk", "id":77, "samples":packet}))
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        worker.send(json!({"op":"finish", "id":77})).unwrap();
        loop {
            let event = worker
                .events
                .recv_timeout(std::time::Duration::from_secs(120))
                .unwrap();
            match event["event"].as_str() {
                Some("partial" | "result") => {
                    let text = event["text"].as_str().unwrap();
                    transcript.update(text).unwrap();
                    inserted.push_str(transcript.pending());
                    transcript.acknowledge();
                    if event["event"] == "result" {
                        assert_eq!(inserted, text);
                        assert!(text.to_lowercase().contains("проверка"), "{text}");
                        assert!(text.to_lowercase().contains("программа"), "{text}");
                        assert_eq!(transcript.pending(), "");
                        eprintln!("Streaming final: {text}");
                        break;
                    }
                }
                Some("error" | "exited") => panic!("{event}"),
                _ => {}
            }
        }
    }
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
