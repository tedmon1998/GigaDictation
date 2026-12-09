//! This thread owns the microphone. The audio callback never waits for the UI.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub enum Command {
    Start(u64),
    Finish,
    Cancel,
    Quit,
}
pub enum Event {
    Started(u64),
    Finished(u64, PathBuf),
    Failed(u64, String),
    Level(f32),
}
pub struct Audio {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Audio {
    pub fn spawn() -> Self {
        let (commands, rx) = unbounded();
        let (tx, events) = unbounded();
        let thread = std::thread::spawn(move || run(rx, tx));
        Self {
            commands,
            events,
            thread: Some(thread),
        }
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: Sender<Vec<f32>>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let channels = config.channels as usize;
    let overflow = failed.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|frame| {
                        frame
                            .iter()
                            .map(|s| <f32 as cpal::FromSample<T>>::from_sample_(*s))
                            .sum::<f32>()
                            / channels as f32
                    })
                    .collect();
                if tx.try_send(mono).is_err() {
                    overflow.store(true, Ordering::Relaxed);
                }
            },
            move |_| {
                failed.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| e.to_string())
}

fn open(tx: Sender<Vec<f32>>, failed: Arc<AtomicBool>) -> Result<(cpal::Stream, u32), String> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or("Микрофон по умолчанию не найден")?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let config = supported.config();
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => stream::<f32>(&device, &config, tx, failed),
        cpal::SampleFormat::F64 => stream::<f64>(&device, &config, tx, failed),
        cpal::SampleFormat::I16 => stream::<i16>(&device, &config, tx, failed),
        cpal::SampleFormat::I32 => stream::<i32>(&device, &config, tx, failed),
        cpal::SampleFormat::U16 => stream::<u16>(&device, &config, tx, failed),
        _ => return Err("Формат микрофона не поддерживается (нужен PCM 16/32 или float)".into()),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, config.sample_rate.0))
}

fn save(id: u64, samples: &[f32], rate: u32) -> Result<PathBuf, String> {
    let dir = crate::storage::data_dir().join("audio");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("record-{}-{id}.wav", std::process::id()));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let result = (|| {
        let mut writer = hound::WavWriter::create(&path, spec).map_err(|e| e.to_string())?;
        for sample in samples {
            writer
                .write_sample((sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                .map_err(|e| e.to_string())?;
        }
        writer.finalize().map_err(|e| e.to_string())?;
        Ok(path.clone())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    result
}

fn run(commands: Receiver<Command>, events: Sender<Event>) {
    let (chunks_tx, chunks_rx) = bounded::<Vec<f32>>(128);
    let failed = Arc::new(AtomicBool::new(false));
    let mut active = None;
    let mut id = 0;
    let mut rate = 16000;
    let mut samples = Vec::new();
    let mut last_level = std::time::Instant::now();
    loop {
        select! {
            recv(commands) -> command => match command {
                Ok(Command::Start(job)) => {
                    if active.is_some() { continue; }
                    while chunks_rx.try_recv().is_ok() {}
                    samples.clear(); failed.store(false, Ordering::Relaxed); id = job;
                    match open(chunks_tx.clone(), failed.clone()) {
                        Ok((stream, sample_rate)) => { active = Some(stream); rate = sample_rate; let _ = events.send(Event::Started(id)); }
                        Err(e) => { let _ = events.send(Event::Failed(id, e)); }
                    }
                }
                Ok(Command::Finish) => {
                    if active.take().is_none() { continue; }
                    while let Ok(chunk) = chunks_rx.try_recv() { samples.extend(chunk); }
                    samples.truncate(rate as usize * 900);
                    complete(id, &samples, rate, failed.load(Ordering::Relaxed), &events);
                    samples.clear();
                }
                Ok(Command::Cancel) => { active.take(); samples.clear(); while chunks_rx.try_recv().is_ok() {} }
                Ok(Command::Quit) | Err(_) => break,
            },
            recv(chunks_rx) -> chunk => if let Ok(chunk) = chunk {
                if active.is_none() { continue; }
                if last_level.elapsed().as_millis() >= 120 {
                    let level = chunk.iter().copied().map(f32::abs).fold(0.0, f32::max);
                    let _ = events.send(Event::Level((level * 5.0).min(1.0)));
                    last_level = std::time::Instant::now();
                }
                let remaining = (rate as usize * 900).saturating_sub(samples.len());
                samples.extend(chunk.into_iter().take(remaining));
                if samples.len() >= rate as usize * 900 || failed.load(Ordering::Relaxed) {
                    active.take();
                    complete(id, &samples, rate, failed.load(Ordering::Relaxed), &events);
                    samples.clear();
                }
            },
            default(std::time::Duration::from_millis(100)) => {
                if active.is_some() && failed.load(Ordering::Relaxed) {
                    active.take(); complete(id, &samples, rate, true, &events); samples.clear();
                }
            }
        }
    }
}
fn complete(id: u64, samples: &[f32], rate: u32, failed: bool, events: &Sender<Event>) {
    let event = if failed {
        Event::Failed(id, "Микрофон пропустил часть звука или отключился. Проверьте подключение и повторите запись.".into())
    } else {
        match save(id, samples, rate) {
            Ok(path) => Event::Finished(id, path),
            Err(e) => Event::Failed(id, e),
        }
    };
    let _ = events.send(event);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "opens the real default microphone for 300 ms"]
    fn microphone_captures_pcm_and_releases_device() {
        let audio = Audio::spawn();
        audio.commands.send(Command::Start(987654)).unwrap();
        match audio
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
        {
            Event::Started(987654) => {}
            Event::Failed(_, error) => panic!("Microphone: {error}"),
            _ => panic!("Unexpected audio event"),
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        audio.commands.send(Command::Finish).unwrap();
        loop {
            match audio
                .events
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                Event::Finished(987654, path) => {
                    let reader = hound::WavReader::open(&path).unwrap();
                    assert_eq!(reader.spec().channels, 1);
                    assert!(reader.spec().sample_rate >= 8000);
                    assert!(reader.duration() > 0);
                    drop(reader);
                    std::fs::remove_file(path).unwrap();
                    break;
                }
                Event::Failed(_, error) => panic!("Microphone: {error}"),
                _ => {}
            }
        }
        audio.commands.send(Command::Start(987655)).unwrap();
        loop {
            match audio
                .events
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                Event::Started(987655) => break,
                Event::Failed(_, error) => panic!("Microphone reopen: {error}"),
                _ => {}
            }
        }
        audio.commands.send(Command::Cancel).unwrap();
    }
}
