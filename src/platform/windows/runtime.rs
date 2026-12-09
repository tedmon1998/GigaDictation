use super::{
    context, copy_to_clipboard, enqueue,
    target::{self, PendingPaste, Target},
};
use crate::{
    app::{Command, Controller},
    domain::{Phase, ProcessSuggestion},
    services::{audio, inference::Inference},
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

pub struct Runtime {
    audio: audio::Audio,
    inference: Option<Inference>,
    pub target: Option<Target>,
    pub level: f32,
    job: u64,
    pending_audio: Option<PathBuf>,
    paste: Option<PendingPaste>,
    port_tx: Sender<String>,
    port_events: Receiver<String>,
    suggestion_tx: Sender<(u64, String)>,
    suggestion_events: Receiver<SuggestionReply>,
    suggestion_id: u64,
}
type SuggestionReply = (u64, String, Result<Vec<ProcessSuggestion>, String>);
impl Runtime {
    pub fn new() -> Self {
        let (port_tx, port_events) = unbounded();
        let (suggestion_tx, requests) = unbounded::<(u64, String)>();
        let (results, suggestion_events) = unbounded();
        std::thread::spawn(move || {
            while let Ok(mut request) = requests.recv() {
                loop {
                    match requests.recv_timeout(Duration::from_millis(150)) {
                        Ok(latest) => request = latest,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => break,
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                    }
                }
                let (id, query) = request;
                let items = super::processes::suggestions(&query);
                if results.send((id, query, items)).is_err() {
                    return;
                }
            }
        });
        Self {
            audio: audio::Audio::spawn(),
            inference: None,
            target: None,
            level: 0.0,
            job: 0,
            pending_audio: None,
            paste: None,
            port_tx,
            port_events,
            suggestion_tx,
            suggestion_events,
            suggestion_id: 0,
        }
    }
    pub fn load_models(&mut self) {
        self.inference.take();
        self.clear_audio();
        match Inference::spawn() {
            Ok(worker) => self.inference = Some(worker),
            Err(message) => enqueue(Command::Failed {
                message,
                model: true,
            }),
        }
    }
    pub fn start(&mut self) {
        match Target::capture() {
            Ok(target) => {
                self.target = Some(target);
                self.job += 1;
                let _ = self.audio.commands.send(audio::Command::Start(self.job));
            }
            Err(message) => enqueue(Command::Failed {
                message,
                model: false,
            }),
        }
    }
    pub fn finish(&mut self) {
        let _ = self.audio.commands.send(audio::Command::Finish);
    }
    pub fn cancel(&mut self) {
        let _ = self.audio.commands.send(audio::Command::Cancel);
        self.target.take();
        self.paste.take();
        self.level = 0.0;
    }
    pub fn recognize(&mut self, path: PathBuf) {
        self.pending_audio = Some(path.clone());
        if let Err(message) = self
            .inference
            .as_mut()
            .ok_or_else(|| "Модели недоступны".to_string())
            .and_then(|worker| worker.transcribe(self.job, &path))
        {
            self.clear_audio();
            enqueue(Command::Failed {
                message,
                model: true,
            });
        }
    }
    pub fn prepare_paste(&mut self) {
        self.paste = Some(PendingPaste {
            deadline: Instant::now() + Duration::from_secs(3),
            restored_at: None,
        });
    }
    pub fn release_port(&self, port: u16) {
        let tx = self.port_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(super::ports::release_with_elevation(port));
        });
    }
    pub fn stop_process(&self, name: String) {
        let tx = self.port_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(super::ports::stop_process_with_elevation(&name));
        });
    }
    pub fn suggest(&mut self, query: String) {
        self.suggestion_id += 1;
        let _ = self.suggestion_tx.send((self.suggestion_id, query));
    }
    fn clear_audio(&mut self) {
        if let Some(path) = self.pending_audio.take() {
            let _ = std::fs::remove_file(path);
        }
    }
    pub fn poll(&mut self, controller: &Controller) {
        for (id, query, items) in self.suggestion_events.try_iter() {
            if id == self.suggestion_id {
                enqueue(Command::ProcessSuggestions { query, items });
            }
        }
        while let Ok(event) = self.audio.events.try_recv() {
            match event {
                audio::Event::Started(id) if id == self.job => enqueue(Command::RecordingStarted),
                audio::Event::Finished(id, path) => {
                    if id == self.job
                        && matches!(controller.view.phase, Phase::Recording | Phase::Processing)
                    {
                        enqueue(Command::AudioReady(path));
                    } else {
                        let _ = std::fs::remove_file(path);
                    }
                }
                audio::Event::Failed(id, message)
                    if id == self.job
                        && matches!(
                            controller.view.phase,
                            Phase::Recording | Phase::Processing
                        ) =>
                {
                    enqueue(Command::Failed {
                        message,
                        model: false,
                    })
                }
                audio::Event::Level(level) => self.level = level,
                _ => {}
            }
        }
        let events: Vec<_> = self
            .inference
            .as_ref()
            .map(|worker| worker.events.try_iter().collect())
            .unwrap_or_default();
        for event in events {
            let message = || {
                event["message"]
                    .as_str()
                    .unwrap_or("Ошибка процесса моделей")
                    .to_owned()
            };
            let id = event["id"].as_u64();
            match event["event"].as_str() {
                Some("ready") => enqueue(Command::Loaded(
                    if event["device"].as_str() == Some("cuda") {
                        "NVIDIA GPU"
                    } else {
                        "CPU"
                    }
                    .into(),
                )),
                Some("progress" | "notice") if id.is_none() || id == Some(self.job) => {
                    enqueue(Command::Progress(message()))
                }
                Some("result") if id == Some(self.job) => {
                    self.clear_audio();
                    enqueue(Command::Recognized(
                        event["text"].as_str().unwrap_or_default().into(),
                    ));
                }
                Some("error") if id.is_none() || id == Some(self.job) => {
                    self.clear_audio();
                    enqueue(Command::Failed {
                        message: message(),
                        model: event["stage"].as_str() != Some("transcribe"),
                    });
                }
                Some("exited") => {
                    self.clear_audio();
                    self.inference.take();
                    enqueue(Command::Failed {
                        message: message(),
                        model: true,
                    });
                }
                _ => {}
            }
        }
        while let Ok(message) = self.port_events.try_recv() {
            enqueue(Command::PortFinished(message));
        }
        if self.paste.is_some() && controller.view.phase == Phase::Pasting {
            match self.try_paste(&controller.view.recognized_text) {
                Ok(false) => {}
                Ok(true) => {
                    self.paste.take();
                    self.target.take();
                    enqueue(Command::Pasted);
                }
                Err(reason) => {
                    self.paste.take();
                    self.target.take();
                    enqueue(Command::PasteFailed(reason));
                }
            }
        }
    }
    fn try_paste(&mut self, text: &str) -> Result<bool, String> {
        let pending = self.paste.as_mut().unwrap();
        if target::modifiers_down() {
            if Instant::now() > pending.deadline {
                return Err("Горячие клавиши не отпущены. Скопируйте текст вручную.".into());
            }
            return Ok(false);
        }
        let target = self
            .target
            .as_ref()
            .ok_or("Исходное поле не найдено. Скопируйте текст вручную.")?;
        if pending.restored_at.is_none() {
            target.restore()?;
            pending.restored_at = Some(Instant::now());
            return Ok(false);
        }
        if pending.restored_at.unwrap().elapsed() < Duration::from_millis(100) {
            return Ok(false);
        }
        if !target.matches() {
            return Err("Исходное поле больше не активно. Скопируйте текст вручную.".into());
        }
        if !unsafe { copy_to_clipboard(context().main, text) } {
            return Err("Буфер обмена занят. Скопируйте текст вручную.".into());
        }
        if !target.matches() {
            return Err("Поле изменилось перед вставкой. Скопируйте текст вручную.".into());
        }
        target::paste()?;
        Ok(true)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.clear_audio();
    }
}
