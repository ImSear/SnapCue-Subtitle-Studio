//! Simulated engine to test the contract without real models.
//!
//! Returns a fixed segment per `segment` of audio (text "segmento n",
//! confidence 0.9, no words). To simulate the inference cost it sleeps
//! `cost_per_segment` per segment in steps of `slice` (5 ms by default) and
//! checks cancellation at each step, so cancellation is handled within
//! a few milliseconds (well below the required 100 ms).

use super::{LanguageCode, SpeechEngine, SpeechOptions, SpeechSegment};
use snapcue_contracts::{error, t, Cancellation, Result, Time};
use std::time::Duration;

/// Test engine with predictable timings.
#[derive(Debug, Clone)]
pub struct MockSpeech {
    id: String,
    languages: Vec<LanguageCode>,
    loaded: bool,
    segment: Time,
    cost_per_segment: Duration,
    slice: Duration,
}

impl MockSpeech {
    /// Engine with 2 s segments, no simulated cost and a check every 5 ms.
    pub fn new(id: impl Into<String>, languages: &[&str]) -> Self {
        Self {
            id: id.into(),
            languages: languages.iter().map(LanguageCode::new).collect(),
            loaded: false,
            segment: Time::from_ms(2_000),
            cost_per_segment: Duration::ZERO,
            slice: Duration::from_millis(5),
        }
    }

    /// Duration of each simulated segment.
    pub fn with_segment(mut self, segment: Time) -> Self {
        self.segment = Time(segment.0.max(1));
        self
    }

    /// Simulated inference time per segment.
    pub fn with_cost(mut self, cost: Duration) -> Self {
        self.cost_per_segment = cost;
        self
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }
}

impl SpeechEngine for MockSpeech {
    fn id(&self) -> &str {
        &self.id
    }

    fn languages(&self) -> &[LanguageCode] {
        &self.languages
    }

    fn load(&mut self) -> Result<()> {
        self.loaded = true;
        Ok(())
    }

    fn transcribe(
        &mut self,
        audio: &[f32],
        options: &SpeechOptions,
        progress: &dyn Fn(f32),
        cancel: &Cancellation,
    ) -> Result<Vec<SpeechSegment>> {
        if !self.loaded {
            return Err(error(t!("El motor simulado no está cargado")));
        }
        cancel.check()?;
        let duration = Time(
            (audio.len() as i128 * 1_000_000 / crate::whisper::SAMPLE_RATE as i128) as i64,
        );
        let count = (duration.0 + self.segment.0 - 1) / self.segment.0;
        if count == 0 {
            progress(1.0);
            return Ok(Vec::new());
        }
        let language = options
            .language
            .clone()
            .or_else(|| self.languages.first().cloned());
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut remaining = self.cost_per_segment;
            while remaining > Duration::ZERO {
                cancel.check()?;
                let nap = remaining.min(self.slice);
                std::thread::sleep(nap);
                remaining -= nap;
            }
            cancel.check()?;
            let start = Time(index * self.segment.0);
            let end = Time((start.0 + self.segment.0).min(duration.0));
            out.push(SpeechSegment {
                start,
                end,
                text: format!("segmento {}", index + 1),
                words: Vec::new(),
                confidence: Some(0.9),
                language: language.clone(),
            });
            progress((index + 1) as f32 / count as f32);
        }
        Ok(out)
    }

    fn unload(&mut self) {
        self.loaded = false;
    }
}
