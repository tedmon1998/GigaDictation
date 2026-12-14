use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use serde_json::{Value, json};
use std::collections::VecDeque;
#[cfg(test)]
use std::path::Path;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
};

pub struct Inference {
    child: Child,
    input: Sender<Value>,
    pending: VecDeque<Value>,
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
            pending: VecDeque::new(),
            events,
        })
    }

    #[cfg(test)]
    pub fn transcribe(&mut self, id: u64, path: &Path) -> Result<(), String> {
        let request = json!({"op":"transcribe", "id":id, "path":path});
        self.send(request)
    }
    pub fn backlog(&self) -> usize {
        self.input.len() + self.pending.len()
    }
    pub fn flush(&mut self) -> Result<(), String> {
        flush_pending(&self.input, &mut self.pending)
    }
    pub fn send(&mut self, request: Value) -> Result<(), String> {
        // Bounded by the 15 minute recording limit; normal backpressure stops capture earlier.
        if self.pending.len() >= 3608 {
            return Err("Превышен предел очереди записи.".into());
        }
        self.pending.push_back(request);
        self.flush()
    }
}

fn flush_pending(input: &Sender<Value>, pending: &mut VecDeque<Value>) -> Result<(), String> {
    while let Some(request) = pending.pop_front() {
        match input.try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Full(request)) => {
                pending.push_front(request);
                return Ok(());
            }
            Err(TrySendError::Disconnected(request)) => {
                pending.push_front(request);
                return Err("Канал моделей закрыт. Проверьте журнал inference.log.".into());
            }
        }
    }
    Ok(())
}

pub fn pcm_request(id: u64, samples: &[f32]) -> Value {
    // Quantize microphone input to 16-bit PCM instead of sending JSON float arrays.
    const HEX: &[u8] = b"0123456789abcdef";
    let mut pcm = String::with_capacity(samples.len() * 4);
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        for byte in value.to_le_bytes() {
            pcm.push(HEX[(byte >> 4) as usize] as char);
            pcm.push(HEX[(byte & 15) as usize] as char);
        }
    }
    json!({"op":"chunk", "id":id, "pcm_s16le":pcm})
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
    fn next_event(worker: &mut Inference) -> Value {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            worker.flush().unwrap();
            match worker
                .events
                .recv_timeout(std::time::Duration::from_millis(80))
            {
                Ok(event) => return event,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    assert!(std::time::Instant::now() < deadline, "Model event timeout")
                }
                Err(error) => panic!("{error}"),
            }
        }
    }

    #[test]
    fn full_transport_retains_audio_and_finish_in_order() {
        let (tx, rx) = bounded(1);
        let mut pending = VecDeque::new();
        for n in 0..100 {
            pending.push_back(json!({"op":"chunk", "id":n}));
        }
        pending.push_back(json!({"op":"finish"}));
        for n in 0..100 {
            flush_pending(&tx, &mut pending).unwrap();
            assert_eq!(rx.recv().unwrap()["id"], n);
        }
        flush_pending(&tx, &mut pending).unwrap();
        assert_eq!(rx.recv().unwrap()["op"], "finish");
        assert!(pending.is_empty());
    }
    #[test]
    fn disconnected_transport_is_an_error_and_retains_unsent_request() {
        let (tx, rx) = bounded(1);
        drop(rx);
        let mut pending = VecDeque::from([json!({"op":"finish"})]);
        assert!(flush_pending(&tx, &mut pending).is_err());
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn compact_pcm_encoding_is_little_endian_and_bounded() {
        assert_eq!(
            pcm_request(1, &[0.0, 1.0, -1.0])["pcm_s16le"],
            "0000ff7f0180"
        );
    }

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
        let mut worker = Inference::spawn().unwrap();
        loop {
            let event = next_event(&mut worker);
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
            worker.send(pcm_request(77, packet)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let mut transcript = Transcript::default();
        let mut inserted = String::new();
        loop {
            let event = next_event(&mut worker);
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
            worker.send(pcm_request(77, packet)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        worker.send(json!({"op":"finish", "id":77})).unwrap();
        loop {
            let event = next_event(&mut worker);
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
    #[ignore = "saturates the real model transport using GIGA_DICTATION_TEST_WAV"]
    fn real_models_drain_full_queue_before_finish() {
        let path =
            std::env::var_os("GIGA_DICTATION_TEST_WAV").expect("Set GIGA_DICTATION_TEST_WAV");
        let mut wav = hound::WavReader::open(path).unwrap();
        let spec = wav.spec();
        assert_eq!(spec.bits_per_sample, 16);
        let samples: Vec<f32> = wav
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect();
        let samples: Vec<f32> = samples
            .chunks(spec.channels as usize)
            .map(|s| s.iter().sum::<f32>() / s.len() as f32)
            .collect();
        let mut worker = Inference::spawn().unwrap();
        loop {
            let event = next_event(&mut worker);
            match event["event"].as_str() {
                Some("ready") => break,
                Some("error" | "exited") => panic!("{event}"),
                _ => {}
            }
        }
        worker
            .send(json!({"op":"start", "id":88, "sample_rate":spec.sample_rate}))
            .unwrap();
        for packet in samples.chunks(spec.sample_rate as usize / 4) {
            worker.send(pcm_request(88, packet)).unwrap();
        }
        assert!(
            worker.backlog() > 32,
            "Test must exceed the old queue capacity"
        );
        eprintln!("Queued requests: {}", worker.backlog());
        worker.send(json!({"op":"finish", "id":88})).unwrap();
        loop {
            let event = next_event(&mut worker);
            match event["event"].as_str() {
                Some("result") => {
                    let text = event["text"].as_str().unwrap().to_lowercase();
                    assert!(
                        text.contains("проверка") && text.contains("после остановки записи"),
                        "{text}"
                    );
                    assert_eq!(worker.backlog(), 0);
                    break;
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
