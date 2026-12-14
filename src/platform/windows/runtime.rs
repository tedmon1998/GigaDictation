use super::{
    context, copy_to_clipboard, enqueue,
    target::{self, PendingPaste, Target},
};
use crate::{
    app::{Command, Controller},
    domain::{Phase, ProcessSuggestion},
    services::{
        audio,
        inference::{Inference, pcm_request},
        streaming::Transcript,
    },
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::time::{Duration, Instant};

pub struct Runtime {
    audio: audio::Audio,
    inference: Option<Inference>,
    pub target: Option<Target>,
    pub level: f32,
    job: u64,
    transcript: Transcript,
    stream: Option<u64>,
    paste: Option<PendingPaste>,
    finishing_backlog: bool,
    input_seconds: f64,
    processed_seconds: f64,
    sample_rate: u32,
    processing_started: Option<Instant>,
    progress_tick: Option<u64>,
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
            transcript: Transcript::default(),
            stream: None,
            paste: None,
            finishing_backlog: false,
            input_seconds: 0.0,
            processed_seconds: 0.0,
            sample_rate: 16000,
            processing_started: None,
            progress_tick: None,
            port_tx,
            port_events,
            suggestion_tx,
            suggestion_events,
            suggestion_id: 0,
        }
    }
    pub fn load_models(&mut self) {
        self.inference.take();
        self.stream = None;
        match Inference::spawn() {
            Ok(worker) => self.inference = Some(worker),
            Err(message) => enqueue(Command::Failed {
                message,
                model: true,
                inserted: 0,
            }),
        }
    }
    pub fn start(&mut self) {
        // No editable field is a supported clipboard-only session, not an error.
        // Select the destination once: a field focused later must not receive the dictation.
        self.target = Target::capture().ok();
        self.job += 1;
        self.transcript = Transcript::default();
        self.paste = None;
        self.finishing_backlog = false;
        self.input_seconds = 0.0;
        self.processed_seconds = 0.0;
        self.processing_started = None;
        self.progress_tick = None;
        let _ = self.audio.commands.send(audio::Command::Start(self.job));
    }
    pub fn finish(&mut self) {
        self.processing_started = Some(Instant::now());
        let _ = self.audio.commands.send(audio::Command::Finish);
    }
    pub fn cancel(&mut self) {
        let _ = self.audio.commands.send(audio::Command::Cancel);
        if let Some(id) = self.stream.take() {
            self.send_stream(serde_json::json!({"op":"cancel", "id":id}));
        }
        self.job += 1; // Late packets/results cannot enter the next recording.
        self.target.take();
        self.paste.take();
        self.level = 0.0;
    }
    fn send_stream(&mut self, request: serde_json::Value) {
        if let Err(message) = self
            .inference
            .as_mut()
            .ok_or_else(|| "Модели недоступны".to_string())
            .and_then(|worker| worker.send(request))
        {
            self.stream = None;
            self.inference.take();
            let _ = self.audio.commands.send(audio::Command::Cancel);
            enqueue(Command::Failed {
                message,
                model: true,
                inserted: self.transcript.inserted_len(),
            });
        }
    }
    pub fn finish_stream(&mut self) {
        if self.stream == Some(self.job) {
            self.send_stream(serde_json::json!({"op":"finish", "id":self.job}));
        }
    }
    pub fn prepare_paste(&mut self) {
        if self.paste.is_none() {
            self.paste = Some(PendingPaste {
                deadline: Instant::now() + Duration::from_secs(3),
                final_deadline: None,
            });
        }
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
    pub fn poll(&mut self, controller: &Controller) {
        for (id, query, items) in self.suggestion_events.try_iter() {
            if id == self.suggestion_id {
                enqueue(Command::ProcessSuggestions { query, items });
            }
        }
        if let Some(worker) = self.inference.as_mut()
            && let Err(message) = worker.flush()
        {
            self.inference.take();
            self.stream = None;
            let _ = self.audio.commands.send(audio::Command::Cancel);
            enqueue(Command::Failed {
                message,
                model: true,
                inserted: self.transcript.inserted_len(),
            });
        }
        // Bound each UI tick so Finish can stop capture before processing more queued audio.
        for _ in 0..16 {
            let Ok(event) = self.audio.events.try_recv() else {
                break;
            };
            match event {
                audio::Event::Started(id, rate) if id == self.job => {
                    self.sample_rate = rate;
                    self.stream = Some(id);
                    self.send_stream(
                        serde_json::json!({"op":"start", "id":id, "sample_rate":rate}),
                    );
                    enqueue(Command::RecordingStarted(self.target.is_none()));
                }
                audio::Event::Chunk(id, samples) if id == self.job && self.stream == Some(id) => {
                    self.input_seconds += samples.len() as f64 / self.sample_rate as f64;
                    self.send_stream(pcm_request(id, &samples));
                }
                audio::Event::Finished(id) if id == self.job && self.stream == Some(id) => {
                    self.processing_started.get_or_insert_with(Instant::now);
                    enqueue(Command::AudioFinished);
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
                        inserted: self.transcript.inserted_len(),
                    })
                }
                audio::Event::Level(level) => self.level = level,
                _ => {}
            }
        }
        if controller.view.phase == Phase::Recording
            && !self.finishing_backlog
            && self
                .inference
                .as_ref()
                .is_some_and(|worker| worker.backlog() >= 200)
        {
            self.finishing_backlog = true;
            enqueue(Command::Finish);
            enqueue(Command::Progress(
                "Обработка отстаёт. Завершаем запись и распознаём весь накопленный звук…".into(),
            ));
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
                Some("partial")
                    if id == Some(self.job)
                        && matches!(
                            controller.view.phase,
                            Phase::Recording | Phase::Processing
                        ) =>
                {
                    enqueue(Command::Partial(
                        event["text"].as_str().unwrap_or_default().into(),
                    ));
                }
                Some("processed") if id == Some(self.job) => {
                    self.processed_seconds = event["seconds"].as_f64().unwrap_or(0.0);
                }
                Some("result") if id == Some(self.job) => {
                    self.stream = None;
                    enqueue(Command::Recognized(
                        event["text"].as_str().unwrap_or_default().into(),
                    ));
                }
                Some("error") if id.is_none() || id == Some(self.job) => {
                    enqueue(Command::Failed {
                        message: message(),
                        model: event["stage"].as_str() != Some("transcribe"),
                        inserted: self.transcript.inserted_len(),
                    });
                }
                Some("exited") => {
                    self.stream = None;
                    self.inference.take();
                    enqueue(Command::Failed {
                        message: message(),
                        model: true,
                        inserted: self.transcript.inserted_len(),
                    });
                }
                _ => {}
            }
        }
        if controller.view.phase == Phase::Processing && self.stream == Some(self.job) {
            let elapsed = self
                .processing_started
                .get_or_insert_with(Instant::now)
                .elapsed()
                .as_secs();
            if self.progress_tick != Some(elapsed) {
                self.progress_tick = Some(elapsed);
                enqueue(Command::Progress(format!(
                    "Распознаём {:.0}/{:.0} с · ожидание {elapsed} с",
                    self.processed_seconds.min(self.input_seconds),
                    self.input_seconds
                )));
            }
        }
        while let Ok(message) = self.port_events.try_recv() {
            enqueue(Command::PortFinished(message));
        }
        if self.paste.is_some()
            && matches!(
                controller.view.phase,
                Phase::Recording | Phase::Processing | Phase::Pasting
            )
        {
            match self.try_paste(
                &controller.view.recognized_text,
                controller.view.phase == Phase::Pasting,
            ) {
                Ok(false) => {}
                Ok(true) => {
                    self.paste.take();
                    let copied = controller.view.phase == Phase::Pasting && self.target.is_none();
                    if controller.view.phase == Phase::Pasting {
                        self.target.take();
                    }
                    enqueue(if copied {
                        Command::Copied
                    } else {
                        Command::Pasted
                    });
                }
                Err(reason) => {
                    self.paste.take();
                    enqueue(Command::PasteFailed {
                        reason,
                        remaining: self.transcript.pending().to_owned(),
                    });
                }
            }
        }
    }
    fn try_paste(&mut self, text: &str, final_result: bool) -> Result<bool, String> {
        self.transcript.update(text)?;
        let pending = self.paste.as_ref().unwrap();
        if self.target.is_none() {
            if !final_result {
                return Ok(true);
            }
            if unsafe { copy_to_clipboard(context().main, text) } {
                self.transcript.acknowledge();
                return Ok(true);
            }
            if Instant::now() < pending.deadline {
                return Ok(false);
            }
            return Err("Буфер обмена занят. Распознанный текст сохранён ниже — его можно скопировать вручную.".into());
        }
        if let Some(target) = self.target.as_ref()
            && (!target.exists() || !target.matches())
            && !self.transcript.pending().is_empty()
        {
            // Recording can outlast a popup, but final insertion must not wait forever.
            if final_result {
                let pending = self.paste.as_mut().unwrap();
                if pending.final_deadline.is_none() {
                    enqueue(Command::Progress(
                        "Запись завершена. Ожидаем исходное поле (до 3 секунд)…".into(),
                    ));
                }
                if pending.final_wait_expired(Instant::now()) {
                    return Err("Запись и распознавание завершены, но исходное поле больше недоступно. Ниже сохранён только невведённый остаток — его можно скопировать вручную.".into());
                }
            }
            self.paste.as_mut().unwrap().deadline = Instant::now() + Duration::from_secs(3);
            return Ok(false);
        }
        let pending = self.paste.as_ref().unwrap();
        if target::modifiers_down() {
            if Instant::now() > pending.deadline {
                return Err("Горячие клавиши не отпущены. Уже введённый текст сохранён; оставшийся можно скопировать ниже.".into());
            }
            return Ok(false);
        }
        if !self.transcript.pending().is_empty() {
            let target = self.target.as_ref().ok_or("Исходное поле не найдено.")?;
            if !target.matches() {
                return Ok(false);
            }
            target::type_text(self.transcript.pending())?;
            self.transcript.acknowledge();
        }
        if final_result && !unsafe { copy_to_clipboard(context().main, text) } {
            // Live text is already in the field; clipboard contention must not replay it.
            enqueue(Command::Progress(
                "Текст введён. Буфер обмена занят другой программой.".into(),
            ));
        }
        Ok(true)
    }
}
