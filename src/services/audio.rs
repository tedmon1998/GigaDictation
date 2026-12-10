//! This thread owns the microphone. The audio callback never waits for the UI.
use super::streaming::Packetizer;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub enum Command {
    Start(u64),
    Finish,
    Cancel,
    Quit,
}
pub enum Event {
    Started(u64, u32),
    Chunk(u64, Vec<f32>),
    Finished(u64),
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

fn run(commands: Receiver<Command>, events: Sender<Event>) {
    let (chunks_tx, chunks_rx) = bounded::<Vec<f32>>(128);
    let failed = Arc::new(AtomicBool::new(false));
    let mut active = None;
    let mut id = 0;
    let mut packets = Packetizer::new(16000);
    let mut last_level = std::time::Instant::now();
    loop {
        select! {
            recv(commands) -> command => match command {
                Ok(Command::Start(job)) => {
                    if active.is_some() { continue; }
                    while chunks_rx.try_recv().is_ok() {}
                    failed.store(false, Ordering::Relaxed); id = job;
                    match open(chunks_tx.clone(), failed.clone()) {
                        Ok((stream, rate)) => {
                            packets = Packetizer::new(rate);
                            active = Some(stream);
                            let _ = events.send(Event::Started(id, rate));
                        }
                        Err(e) => { let _ = events.send(Event::Failed(id, e)); }
                    }
                }
                Ok(Command::Finish) => {
                    if active.take().is_none() { continue; }
                    while let Ok(chunk) = chunks_rx.try_recv() {
                        publish_packets(id, packets.push(&chunk), &events);
                    }
                    complete(id, &mut packets, failed.load(Ordering::Relaxed), &events);
                }
                Ok(Command::Cancel) => {
                    active.take(); packets = Packetizer::new(16000);
                    while chunks_rx.try_recv().is_ok() {}
                }
                Ok(Command::Quit) | Err(_) => break,
            },
            recv(chunks_rx) -> chunk => if let Ok(chunk) = chunk {
                if active.is_none() { continue; }
                if last_level.elapsed().as_millis() >= 60 {
                    let level = chunk.iter().copied().map(f32::abs).fold(0.0, f32::max);
                    let _ = events.send(Event::Level((level * 5.0).min(1.0)));
                    last_level = std::time::Instant::now();
                }
                publish_packets(id, packets.push(&chunk), &events);
                if packets.limit_reached() || failed.load(Ordering::Relaxed) {
                    active.take();
                    complete(id, &mut packets, failed.load(Ordering::Relaxed), &events);
                }
            },
            default(std::time::Duration::from_millis(100)) => {
                if active.is_some() && failed.load(Ordering::Relaxed) {
                    active.take(); complete(id, &mut packets, true, &events);
                }
            }
        }
    }
}
fn publish_packets(id: u64, packets: Vec<Vec<f32>>, events: &Sender<Event>) {
    for packet in packets {
        let _ = events.send(Event::Chunk(id, packet));
    }
}
fn complete(id: u64, packets: &mut Packetizer, failed: bool, events: &Sender<Event>) {
    if failed {
        let _ = events.send(Event::Failed(id, "Микрофон пропустил часть звука или отключился. Уже введённый текст сохранён; повторите запись.".into()));
        return;
    }
    let tail = packets.finish();
    if !tail.is_empty() {
        let _ = events.send(Event::Chunk(id, tail));
    }
    let _ = events.send(Event::Finished(id));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finish_publishes_last_audio_before_finished_event() {
        let (tx, rx) = unbounded();
        let mut packets = Packetizer::new(16000);
        assert!(packets.push(&[0.25; 123]).is_empty());
        complete(7, &mut packets, false, &tx);
        assert!(
            matches!(rx.recv().unwrap(), Event::Chunk(7, samples) if samples == vec![0.25; 123])
        );
        assert!(matches!(rx.recv().unwrap(), Event::Finished(7)));
        assert!(rx.try_recv().is_err());
    }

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
            Event::Started(987654, rate) => assert!(rate >= 8000),
            Event::Failed(_, error) => panic!("Microphone: {error}"),
            _ => panic!("Unexpected audio event"),
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        audio.commands.send(Command::Finish).unwrap();
        let mut captured = 0;
        loop {
            match audio
                .events
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                Event::Chunk(987654, packet) => captured += packet.len(),
                Event::Finished(987654) => {
                    assert!(captured > 0);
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
                Event::Started(987655, _) => break,
                Event::Failed(_, error) => panic!("Microphone reopen: {error}"),
                _ => {}
            }
        }
        audio.commands.send(Command::Cancel).unwrap();
    }
}
