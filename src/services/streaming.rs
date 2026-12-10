//! Transport-independent audio packet boundaries and append-only transcript cursor.
#[derive(Default)]
pub struct Transcript {
    text: String,
    inserted: usize,
}
impl Transcript {
    pub fn update(&mut self, text: &str) -> Result<(), String> {
        if !text.starts_with(&self.text) {
            return Err("Поток распознавания изменил уже полученный текст.".into());
        }
        self.text = text.to_owned();
        Ok(())
    }
    pub fn pending(&self) -> &str {
        &self.text[self.inserted..]
    }
    pub fn acknowledge(&mut self) {
        self.inserted = self.text.len();
    }
    pub fn inserted_len(&self) -> usize {
        self.inserted
    }
}

pub struct Packetizer {
    rate: u32,
    total: usize,
    pending: Vec<f32>,
}
impl Packetizer {
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            total: 0,
            pending: vec![],
        }
    }
    pub fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        let remaining = (self.rate as usize * 900).saturating_sub(self.total);
        let count = remaining.min(samples.len());
        self.total += count;
        self.pending.extend_from_slice(&samples[..count]);
        let size = (self.rate as usize / 4).max(1);
        let ready = self.pending.len() / size * size;
        self.pending
            .drain(..ready)
            .collect::<Vec<_>>()
            .chunks(size)
            .map(<[f32]>::to_vec)
            .collect()
    }
    pub fn finish(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.pending)
    }
    pub fn limit_reached(&self) -> bool {
        self.total >= self.rate as usize * 900
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paused_insertion_retains_all_partials_and_final_tail() {
        let mut text = Transcript::default();
        text.update("Уже введено").unwrap();
        text.acknowledge();
        text.update("Уже введено, пока открыто окно").unwrap();
        text.update("Уже введено, пока открыто окно, и последние слова")
            .unwrap();
        assert_eq!(text.pending(), ", пока открыто окно, и последние слова");
        text.acknowledge();
        assert!(text.pending().is_empty());
    }

    #[test]
    fn live_unicode_suffixes_and_identical_final_never_duplicate_text() {
        let mut text = Transcript::default();
        text.update("Привет 🌍").unwrap();
        assert_eq!(text.pending(), "Привет 🌍");
        text.acknowledge();
        text.update("Привет 🌍, мир!").unwrap();
        assert_eq!(text.pending(), ", мир!");
        text.acknowledge();
        text.update("Привет 🌍, мир!").unwrap();
        assert_eq!(text.pending(), "");
        assert!(text.update("Другой текст").is_err());
    }
    #[test]
    fn packets_emit_during_capture_and_finish_only_emits_the_tail() {
        let mut audio = Packetizer::new(8000);
        assert!(audio.push(&vec![0.1; 1000]).is_empty());
        let packets = audio.push(&vec![0.2; 3500]);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].len(), 2000);
        assert_eq!(packets[0][999], 0.1);
        assert_eq!(packets[0][1000], 0.2);
        assert_eq!(audio.finish(), vec![0.2; 500]);
        assert!(audio.finish().is_empty());
    }
    #[test]
    fn packetizer_caps_the_stream_at_fifteen_minutes() {
        let mut audio = Packetizer::new(8000);
        for _ in 0..3599 {
            audio.push(&vec![0.1; 2000]);
        }
        assert!(!audio.limit_reached());
        let packets = audio.push(&vec![0.1; 3000]);
        assert!(audio.limit_reached());
        assert_eq!(packets.len(), 1);
        assert!(audio.finish().is_empty());
        assert!(audio.push(&[0.1]).is_empty());
    }
}
