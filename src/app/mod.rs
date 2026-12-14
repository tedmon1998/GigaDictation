use crate::domain::{Phase, ProcessSuggestion, Settings, Shortcut, process_name, validate_port};

#[derive(Clone)]
pub struct View {
    pub settings: Settings,
    pub draft_recording: Shortcut,
    pub draft_port: Shortcut,
    pub phase: Phase,
    pub status: String,
    pub port_status: String,
    pub port_busy: bool,
    pub error_title: String,
    pub error_text: String,
    pub recovery_reason: String,
    pub recognized_text: String,
    pub clipboard_only: bool,
}

pub enum Command {
    Capture(bool, Shortcut),
    Save(bool),
    SettingsSaved(Settings),
    SettingsFailed(String),
    Toggle,
    Finish,
    Cancel,
    RecordingStarted(bool),
    AudioFinished,
    Progress(String),
    Loaded(String),
    Recognized(String),
    Partial(String),
    Failed {
        message: String,
        model: bool,
        inserted: usize,
    },
    Pasted,
    Copied,
    PasteFailed {
        reason: String,
        remaining: String,
    },
    Port(String),
    Process(String),
    SearchProcesses(String),
    ProcessSuggestions {
        query: String,
        items: Result<Vec<ProcessSuggestion>, String>,
    },
    PortFinished(String),
    ShowSettings,
    ShowPort,
    HidePort,
    Hide,
    Retry,
    Reload,
    CloseDialog,
    Quit,
}
#[derive(Debug, PartialEq)]
pub enum Effect {
    ApplySettings(Settings),
    StartRecording,
    FinishRecording,
    CancelRecording,
    FinishStream,
    PasteText,
    CopyText,
    LoadModels,
    ReleasePort(u16),
    StopProcess(String),
    SearchProcesses(String),
    UpdateSuggestions {
        query: String,
        items: Result<Vec<ProcessSuggestion>, String>,
    },
    RefreshSuggestions,
    ShowSettings,
    ShowPort,
    HidePort,
    HideWindows,
    ShowOverlay,
    HideOverlay,
    ShowRecovery,
    ShowError,
    HideDialog,
    Quit,
}
pub struct Controller {
    pub view: View,
    model_ready: bool,
    device: String,
}
impl Controller {
    pub fn new(settings: Settings) -> Self {
        Self {
            view: View {
                draft_recording: settings.recording.clone(),
                draft_port: settings.port.clone(),
                settings,
                phase: Phase::Loading,
                status: "Подготовка Python и библиотек…".into(),
                port_status: "Если прав недостаточно, Windows запросит\nразрешение администратора."
                    .into(),
                port_busy: false,
                error_title: String::new(),
                error_text: String::new(),
                recovery_reason: String::new(),
                recognized_text: String::new(),
                clipboard_only: false,
            },
            model_ready: false,
            device: String::new(),
        }
    }
    pub fn dispatch(&mut self, command: Command) -> Vec<Effect> {
        use Command::*;
        match command {
            Capture(port, key) => {
                if port {
                    self.view.draft_port = key;
                } else {
                    self.view.draft_recording = key;
                }
                self.view.status = "Нажмите «Сохранить сочетание».".into();
            }
            Save(port) => {
                let mut candidate = self.view.settings.clone();
                let draft = if port {
                    &self.view.draft_port
                } else {
                    &self.view.draft_recording
                };
                if let Err(e) = draft.validate() {
                    return self.error("Горячая клавиша", e);
                }
                if port {
                    candidate.port = draft.clone();
                } else {
                    candidate.recording = draft.clone();
                }
                if candidate.recording == candidate.port {
                    return self.error(
                        "Горячая клавиша",
                        "Для записи и освобождения порта нужны разные сочетания.",
                    );
                }
                return vec![Effect::ApplySettings(candidate)];
            }
            SettingsSaved(settings) => {
                self.view.settings = settings;
                self.view.status = "Сочетания сохранены".into();
            }
            SettingsFailed(error) => return self.error("Горячая клавиша", &error),
            Toggle => match self.view.phase {
                Phase::Idle => {
                    self.view.phase = Phase::Recording;
                    self.view.recognized_text.clear();
                    self.view.clipboard_only = false;
                    return vec![Effect::StartRecording];
                }
                Phase::Recording => {
                    self.view.phase = Phase::Processing;
                    self.view.status = "Завершение записи…".into();
                    return vec![Effect::FinishRecording];
                }
                Phase::Loading => {
                    return vec![Effect::ShowSettings];
                }
                _ => {}
            },
            Finish if self.view.phase == Phase::Recording => {
                self.view.phase = Phase::Processing;
                self.view.status = "Дописываем последние слова…".into();
                return vec![Effect::FinishRecording];
            }
            RecordingStarted(clipboard_only) if self.view.phase == Phase::Recording => {
                self.view.clipboard_only = clipboard_only;
                self.view.status = if clipboard_only {
                    "Идёт запись в буфер обмена. Нажмите сочетание повторно для завершения."
                } else {
                    "Идёт запись. Текст появляется в выбранном поле."
                }
                .into();
                return vec![Effect::HideWindows, Effect::ShowOverlay];
            }
            Cancel if self.view.phase == Phase::Recording => {
                self.idle();
                return vec![Effect::CancelRecording, Effect::HideOverlay];
            }
            Cancel if matches!(self.view.phase, Phase::Processing | Phase::Pasting) => {
                self.model_ready = false;
                self.view.phase = Phase::Loading;
                self.view.status = "Диктовка отменена. Подготовка моделей…".into();
                return vec![
                    Effect::CancelRecording,
                    Effect::HideOverlay,
                    Effect::LoadModels,
                    Effect::ShowSettings,
                ];
            }
            AudioFinished if matches!(self.view.phase, Phase::Recording | Phase::Processing) => {
                self.view.phase = Phase::Processing;
                self.view.status = "Дописываем последние слова…".into();
                return vec![Effect::FinishStream];
            }
            Progress(text) => self.view.status = text,
            Loaded(device) => {
                self.model_ready = true;
                self.device = device;
                if self.view.phase == Phase::Loading {
                    self.idle();
                }
            }
            Partial(text) if matches!(self.view.phase, Phase::Recording | Phase::Processing) => {
                self.view.recognized_text = text;
                return if self.view.clipboard_only {
                    vec![]
                } else {
                    vec![Effect::PasteText]
                };
            }
            Recognized(text) if self.view.phase == Phase::Processing => {
                if text.trim().is_empty() {
                    self.idle();
                    let mut effects = vec![Effect::HideOverlay];
                    effects.extend(self.error(
                        "Речь не распознана",
                        "Проверьте микрофон и повторите запись.",
                    ));
                    return effects;
                }
                self.view.recognized_text = text;
                self.view.phase = Phase::Pasting;
                self.view.status = if self.view.clipboard_only {
                    "Копирование в буфер обмена…"
                } else {
                    "Вставка текста…"
                }
                .into();
                return vec![if self.view.clipboard_only {
                    Effect::CopyText
                } else {
                    Effect::PasteText
                }];
            }
            Copied if self.view.phase == Phase::Pasting => {
                self.view.recognized_text.clear();
                self.idle();
                self.view.status = "Текст скопирован в буфер обмена".into();
                return vec![Effect::HideOverlay];
            }
            Pasted if self.view.phase == Phase::Pasting => {
                self.view.recognized_text.clear();
                self.idle();
                return vec![Effect::HideOverlay];
            }
            PasteFailed { reason, remaining }
                if matches!(
                    self.view.phase,
                    Phase::Recording | Phase::Processing | Phase::Pasting
                ) =>
            {
                self.view.phase = Phase::Recovery;
                self.view.status =
                    "Диктовка завершена. Остаток текста сохранён для копирования.".into();
                self.view.recovery_reason = reason;
                self.view.recognized_text = remaining;
                return vec![
                    Effect::CancelRecording,
                    Effect::HideOverlay,
                    Effect::ShowRecovery,
                ];
            }
            Failed {
                message,
                model,
                inserted,
            } => {
                if model {
                    self.model_ready = false;
                }
                if self.view.phase != Phase::Recovery {
                    self.view.recognized_text = self
                        .view
                        .recognized_text
                        .get(inserted..)
                        .unwrap_or_default()
                        .to_owned();
                }
                if matches!(
                    self.view.phase,
                    Phase::Recovery | Phase::Pasting | Phase::Recording | Phase::Processing
                ) && !self.view.recognized_text.is_empty()
                {
                    self.view.phase = Phase::Recovery;
                    self.view.recovery_reason = format!(
                        "{message}\nНиже только ещё не введённый текст; запись остановлена."
                    );
                    return vec![
                        Effect::CancelRecording,
                        Effect::HideOverlay,
                        Effect::ShowRecovery,
                    ];
                }
                self.view.phase = Phase::Error;
                self.view.status = "Ошибка".into();
                let mut effects = vec![Effect::CancelRecording, Effect::HideOverlay];
                effects.extend(self.error(
                    if model {
                        "Ошибка моделей"
                    } else {
                        "Не удалось завершить диктовку"
                    },
                    &message,
                ));
                return effects;
            }
            Port(text) if !self.view.port_busy => match validate_port(&text) {
                Ok(port) => {
                    self.view.port_busy = true;
                    self.view.port_status = format!("Освобождаем порт {port}…");
                    return vec![Effect::ReleasePort(port)];
                }
                Err(error) => self.view.port_status = error.into(),
            },
            Process(text) if !self.view.port_busy => match process_name(&text) {
                Ok(name) => {
                    self.view.port_busy = true;
                    self.view.port_status = format!("Завершаем процессы {name}…");
                    return vec![Effect::StopProcess(name)];
                }
                Err(error) => self.view.port_status = error.into(),
            },
            SearchProcesses(query) => return vec![Effect::SearchProcesses(query)],
            ProcessSuggestions { query, items } => {
                return vec![Effect::UpdateSuggestions { query, items }];
            }
            PortFinished(text) => {
                self.view.port_busy = false;
                self.view.port_status = text;
                return vec![Effect::RefreshSuggestions];
            }
            ShowSettings => return vec![Effect::ShowSettings],
            ShowPort => {
                if self.busy() {
                    return self.error("Giga Dictation", "Сначала завершите текущую диктовку.");
                }
                return vec![Effect::ShowPort];
            }
            HidePort => return vec![Effect::HidePort],
            Hide => return vec![Effect::HideWindows],
            Retry => {
                let mut effects = vec![Effect::HideDialog];
                if self.model_ready {
                    self.idle();
                    effects.push(Effect::ShowSettings);
                } else {
                    self.view.phase = Phase::Loading;
                    self.view.status = "Подготовка Python и библиотек…".into();
                    effects.push(Effect::ShowSettings);
                    effects.push(Effect::LoadModels);
                }
                return effects;
            }
            Reload => {
                if self.busy() {
                    return self.error("Giga Dictation", "Сначала завершите текущую диктовку.");
                }
                self.model_ready = false;
                self.view.phase = Phase::Loading;
                self.view.status = "Подготовка Python и библиотек…".into();
                return vec![Effect::HideDialog, Effect::ShowSettings, Effect::LoadModels];
            }
            CloseDialog => {
                if matches!(self.view.phase, Phase::Recovery | Phase::Error) {
                    self.view.recognized_text.clear();
                    if self.model_ready {
                        self.idle();
                    } else {
                        self.view.phase = Phase::Error;
                        self.view.status =
                            "Модели недоступны. Перезапустите модели через меню.".into();
                    }
                }
                return vec![Effect::HideDialog, Effect::ShowSettings];
            }
            Quit => {
                if self.busy() || self.view.port_busy {
                    return self.error(
                        "Giga Dictation",
                        "Дождитесь завершения операции или отмените запись.",
                    );
                }
                return vec![Effect::Quit];
            }
            _ => {}
        }
        vec![]
    }
    fn busy(&self) -> bool {
        matches!(
            self.view.phase,
            Phase::Recording | Phase::Processing | Phase::Pasting
        )
    }
    fn idle(&mut self) {
        self.view.phase = Phase::Idle;
        self.view.status = format!("Готово · {}", self.device);
    }
    fn error(&mut self, title: &str, text: &str) -> Vec<Effect> {
        self.view.error_title = title.into();
        self.view.error_text = text.into();
        vec![Effect::ShowError]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ready() -> Controller {
        let mut app = Controller::new(Settings::default());
        app.dispatch(Command::Loaded("CPU".into()));
        app
    }
    #[test]
    fn starting_while_loading_shows_progress_without_error_or_capture() {
        let mut app = Controller::new(Settings::default());
        assert_eq!(app.dispatch(Command::Toggle), vec![Effect::ShowSettings]);
        assert_eq!(app.view.phase, Phase::Loading);
        app.dispatch(Command::Progress("Загрузка VoxLock (1/2)…".into()));
        assert_eq!(app.view.status, "Загрузка VoxLock (1/2)…");
        app.dispatch(Command::Loaded("CPU".into()));
        assert_eq!(app.view.phase, Phase::Idle);
    }

    #[test]
    fn unavailable_final_target_hides_panel_and_preserves_only_remaining_text() {
        let mut app = Controller::new(Settings::default());
        app.dispatch(Command::Loaded("CPU".into()));
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Finish);
        app.dispatch(Command::Recognized("Введено и остаток".into()));
        let effects = app.dispatch(Command::PasteFailed {
            reason: "Поле недоступно".into(),
            remaining: " и остаток".into(),
        });
        assert_eq!(app.view.phase, Phase::Recovery);
        assert_eq!(app.view.recognized_text, " и остаток");
        assert!(effects.contains(&Effect::HideOverlay));
        assert!(effects.contains(&Effect::ShowRecovery));
        assert!(app.view.status.contains("завершена"));
    }

    #[test]
    fn finish_waits_for_final_recognition_and_does_not_restart() {
        let mut app = Controller::new(Settings::default());
        app.dispatch(Command::Loaded("CPU".into()));
        app.dispatch(Command::Toggle);
        assert_eq!(app.dispatch(Command::Finish), vec![Effect::FinishRecording]);
        assert_eq!(app.view.phase, Phase::Processing);
        assert!(app.dispatch(Command::Finish).is_empty());
        assert_eq!(
            app.dispatch(Command::AudioFinished),
            vec![Effect::FinishStream]
        );
        app.dispatch(Command::Partial("Начало".into()));
        assert_eq!(app.view.phase, Phase::Processing);
        assert_eq!(
            app.dispatch(Command::Recognized("Начало и конец".into())),
            vec![Effect::PasteText]
        );
        assert_eq!(app.view.recognized_text, "Начало и конец");
        assert_eq!(app.view.phase, Phase::Pasting);
    }

    #[test]
    fn no_field_records_without_live_input_and_copies_the_complete_final_result() {
        let mut app = ready();
        assert_eq!(app.dispatch(Command::Toggle), vec![Effect::StartRecording]);
        app.dispatch(Command::RecordingStarted(true));
        assert!(app.view.clipboard_only);
        assert!(
            app.dispatch(Command::Partial("Первый фрагмент".into()))
                .is_empty()
        );
        assert_eq!(app.view.phase, Phase::Recording);
        app.dispatch(Command::Toggle);
        assert_eq!(
            app.dispatch(Command::Recognized("Первый фрагмент. Финал.".into())),
            vec![Effect::CopyText]
        );
        assert_eq!(app.dispatch(Command::Copied), vec![Effect::HideOverlay]);
        assert_eq!(app.view.phase, Phase::Idle);
        assert!(app.view.recognized_text.is_empty());
    }
    #[test]
    fn new_recording_with_a_field_restores_live_input_after_clipboard_mode() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        app.dispatch(Command::RecordingStarted(true));
        app.dispatch(Command::Cancel);
        app.dispatch(Command::Toggle);
        app.dispatch(Command::RecordingStarted(false));
        assert!(!app.view.clipboard_only);
        assert_eq!(
            app.dispatch(Command::Partial("В поле".into())),
            vec![Effect::PasteText]
        );
    }
    #[test]
    fn waits_for_real_models_instead_of_claiming_ready() {
        let mut app = Controller::new(Settings::default());
        assert_eq!(app.view.phase, Phase::Loading);
        assert!(!app.view.status.contains("UI-демо"));
        assert_eq!(app.dispatch(Command::Toggle), vec![Effect::ShowSettings]);
    }
    #[test]
    fn partial_transcript_is_inserted_while_microphone_keeps_recording() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        assert_eq!(
            app.dispatch(Command::Partial("Привет".into())),
            vec![Effect::PasteText]
        );
        assert_eq!(app.view.phase, Phase::Recording);
        assert_eq!(app.view.recognized_text, "Привет");
        app.dispatch(Command::Pasted);
        assert_eq!(app.view.phase, Phase::Recording);
        assert_eq!(app.view.recognized_text, "Привет");
        app.dispatch(Command::Cancel);
        assert!(
            app.dispatch(Command::Partial("Поздний ответ".into()))
                .is_empty()
        );
        assert_eq!(app.view.phase, Phase::Idle);
    }
    #[test]
    fn unrecoverable_paste_failure_preserves_remaining_text_and_stops_capture() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Partial("Часть текста".into()));
        let effects = app.dispatch(Command::PasteFailed {
            reason: "Поле изменилось".into(),
            remaining: "Часть текста".into(),
        });
        assert_eq!(app.view.phase, Phase::Recovery);
        assert!(effects.contains(&Effect::CancelRecording));
        assert_eq!(app.view.recognized_text, "Часть текста");
    }
    #[test]
    fn cancel_during_processing_hides_panel_and_restarts_worker() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Toggle);
        let effects = app.dispatch(Command::Cancel);
        assert_eq!(app.view.phase, Phase::Loading);
        assert!(effects.contains(&Effect::HideOverlay));
        assert!(effects.contains(&Effect::LoadModels));
        assert!(
            app.dispatch(Command::Recognized("Поздний результат".into()))
                .is_empty()
        );
        app.dispatch(Command::Loaded("CPU".into()));
        assert_eq!(app.view.phase, Phase::Idle);
    }
    #[test]
    fn failed_registration_never_changes_saved_settings() {
        let mut app = ready();
        let original = app.view.settings.clone();
        app.dispatch(Command::Capture(false, Shortcut::parse("Ctrl+F8").unwrap()));
        let effects = app.dispatch(Command::Save(false));
        assert!(matches!(effects.as_slice(), [Effect::ApplySettings(_)]));
        app.dispatch(Command::SettingsFailed("Занято".into()));
        assert_eq!(app.view.settings, original);
    }
    #[test]
    fn conflicting_shortcuts_do_not_modify_saved_settings() {
        let mut app = ready();
        let original = app.view.settings.recording.clone();
        app.dispatch(Command::Capture(false, app.view.settings.port.clone()));
        assert_eq!(app.dispatch(Command::Save(false)), vec![Effect::ShowError]);
        assert_eq!(app.view.settings.recording, original);
    }
    #[test]
    fn port_jobs_are_not_started_twice_or_for_invalid_input() {
        let mut app = ready();
        assert!(app.dispatch(Command::Port("0".into())).is_empty());
        assert_eq!(
            app.dispatch(Command::Port("3000".into())),
            vec![Effect::ReleasePort(3000)]
        );
        assert!(app.dispatch(Command::Port("3001".into())).is_empty());
        assert_eq!(app.dispatch(Command::Quit), vec![Effect::ShowError]);
        app.dispatch(Command::PortFinished("Свободен".into()));
        assert_eq!(app.dispatch(Command::Quit), vec![Effect::Quit]);
    }
    #[test]
    fn process_and_port_operations_share_one_busy_guard() {
        let mut app = ready();
        assert!(app.dispatch(Command::Process("*.exe".into())).is_empty());
        assert!(!app.view.port_busy);
        assert_eq!(
            app.dispatch(Command::Process("NOTEPAD".into())),
            vec![Effect::StopProcess("notepad.exe".into())]
        );
        assert!(app.dispatch(Command::Port("3000".into())).is_empty());
        assert!(
            app.dispatch(Command::Process("other.exe".into()))
                .is_empty()
        );
        app.dispatch(Command::PortFinished("Готово".into()));
        assert!(!app.view.port_busy);
    }
    #[test]
    fn searching_and_receiving_suggestions_never_starts_termination() {
        let mut app = ready();
        assert_eq!(
            app.dispatch(Command::SearchProcesses("chr".into())),
            vec![Effect::SearchProcesses("chr".into())]
        );
        let items = Ok(vec![ProcessSuggestion {
            name: "chrome.exe".into(),
            instances: 3,
        }]);
        assert_eq!(
            app.dispatch(Command::ProcessSuggestions {
                query: "chr".into(),
                items: items.clone()
            }),
            vec![Effect::UpdateSuggestions {
                query: "chr".into(),
                items
            }]
        );
        assert!(!app.view.port_busy);
    }
    #[test]
    fn empty_transcript_is_not_pasted() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Toggle);
        assert_eq!(
            app.dispatch(Command::Recognized(" ".into())),
            vec![Effect::HideOverlay, Effect::ShowError]
        );
        assert!(app.view.recognized_text.is_empty());
    }
    #[test]
    fn failed_live_session_only_offers_uninserted_suffix() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Partial("Уже введено. Ещё текст.".into()));
        app.dispatch(Command::Failed {
            message: "Сбой микрофона".into(),
            model: false,
            inserted: "Уже введено. ".len(),
        });
        assert_eq!(app.view.phase, Phase::Recovery);
        assert_eq!(app.view.recognized_text, "Ещё текст.");
    }
    #[test]
    fn failure_after_all_text_was_inserted_does_not_offer_it_again() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Partial("Введено".into()));
        app.dispatch(Command::Failed {
            message: "Сбой модели".into(),
            model: true,
            inserted: "Введено".len(),
        });
        assert_eq!(app.view.phase, Phase::Error);
        assert!(app.view.recognized_text.is_empty());
    }
    #[test]
    fn model_failure_keeps_an_already_recognized_result() {
        let mut app = ready();
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Toggle);
        app.dispatch(Command::Recognized("Сохранённый результат".into()));
        app.dispatch(Command::Failed {
            message: "Процесс остановлен".into(),
            model: true,
            inserted: 0,
        });
        assert_eq!(app.view.phase, Phase::Recovery);
        assert_eq!(app.view.recognized_text, "Сохранённый результат");
    }
}
