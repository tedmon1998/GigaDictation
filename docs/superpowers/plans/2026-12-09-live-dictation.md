# Live Dictation Implementation Plan

> Execute inline with superpowers:executing-plans. Respect the user-selected project directory; no relocation or commits to the unrelated parent repository.

**Goal:** Вводить распознанную речь во время записи и улучшить качество индикатора.
**Architecture:** Существующий модульный монолит; независимые поток аудио, транспорт и inference; явный учёт уже введённого текста.
**Tech Stack:** Rust, Win32/GDI, Python, VoxLock.live(), GigaAM-v4 streaming, soxr.
**Spec:** docs/superpowers/specs/2026-12-09-live-dictation-design.md

## Global Constraints
- Работа в выбранной пользователем папке, без нового UI-фреймворка.
- Не подменять реальные результаты демонстрационными.
- Не терять аудио незаметно и не дублировать финальную вставку.

## Review Focus
- Частичные Unicode-токены, пробелы, финал без новых символов.
- Отмена, ошибка модели и поздние ответы предыдущего сеанса.
- Фокус изменился, ввод частично запрещён Windows.
- Частота микрофона не 16 кГц, переполнение транспорта, лимит 15 минут.
- Отсутствие мерцания и пиксельных краёв панели, DPI, позиция рядом с полем.

## Tasks
1. Worker protocol and streaming session (`worker/protocol.py`, `worker/live.py`, `worker/inference.py`). Tests first in test_protocol.py and test_live.py: input validation, stream ids, partial output before finish, silence and resampling, cancellation/reset.
2. Rust streaming transport and audio (`services/audio.rs`, `services/inference.rs`, new services/streaming.rs). Tests: packet boundaries, bounded backlog, exact ordering and stream transcript suffixes. Capture bounded 250 ms packets, write stdin in background.
3. Controller/runtime/insertion (`app/mod.rs`, `platform/windows/runtime.rs`, `target.rs`). Tests: partial output during Recording, no duplicate final, preserve failed suffix, cancel ignores late results. Unicode SendInput only in saved active field; buffer updated at end.
4. Panel and icons (`ui/paint.rs`, `ui/assets`, `platform/windows/mod.rs`). Supersampled rendering, waveform + timer + stop/cancel hit targets, properly sized icons. Inspect actual UI.
5. Run full Rust/Python suites, fmt, Clippy, release build and real-model streaming WAV test. Update docs, synchronise dist binaries, restart latest app when idle and verify ready status.

Progress recorded in work/live-upgrade/progress.md. No source changes outside the stated project.
