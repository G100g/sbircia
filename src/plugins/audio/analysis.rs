//! Decode the whole file once, in a worker thread, with GStreamer: the waveform (min/max
//! every 10 ms) and the loudness (EBU R128: integrated, range, true peak).
//!
//! GStreamer is the same backend `gtk::MediaFile` plays with, so whatever plays also gets a
//! waveform. Results are sent in batches while decoding, so the waveform fills in.

use gst::prelude::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Waveform resolution.
pub const BUCKETS_PER_SECOND: f64 = 100.0;
/// How often partial waveforms are sent to the GTK side.
const BATCH_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy)]
pub struct Loudness {
    /// Integrated loudness, LUFS.
    pub integrated: f64,
    /// Loudness range, LU.
    pub range: f64,
    /// Highest true peak over all channels, dBTP.
    pub true_peak: f64,
}

pub enum Message {
    /// More waveform buckets: [min, max] of all channels, -1..1.
    Peaks(Vec<[f32; 2]>),
    Done(Option<Loudness>),
    Failed(String),
}

/// Stops the worker when dropped.
pub struct Analysis {
    pub messages: async_channel::Receiver<Message>,
    stop: Arc<AtomicBool>,
}

impl Drop for Analysis {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn start(path: PathBuf) -> Analysis {
    let (tx, rx) = async_channel::unbounded();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let spawned = std::thread::Builder::new().name("sbircia-audio".into()).spawn(move || {
        let result = run(&path, &tx, &stop2);
        let _ = match result {
            Ok(loudness) => tx.send_blocking(Message::Done(loudness)),
            Err(e) => tx.send_blocking(Message::Failed(e)),
        };
    });
    if let Err(e) = spawned {
        eprintln!("sbircia: audio: cannot start the analysis thread: {e}");
    }
    Analysis { messages: rx, stop }
}

/// Min/max accumulator for one bucket, and the loudness meter.
struct State {
    meter: Option<ebur128::EbuR128>,
    channels: usize,
    frames_per_bucket: usize,
    frames_in_bucket: usize,
    min: f32,
    max: f32,
    batch: Vec<[f32; 2]>,
}

impl State {
    fn push(&mut self, samples: &[f32]) {
        let ch = self.channels.max(1);
        for frame in samples.chunks_exact(ch) {
            for &s in frame {
                self.min = self.min.min(s);
                self.max = self.max.max(s);
            }
            self.frames_in_bucket += 1;
            if self.frames_in_bucket >= self.frames_per_bucket {
                self.batch.push([self.min.max(-1.0), self.max.min(1.0)]);
                self.frames_in_bucket = 0;
                self.min = 0.0;
                self.max = 0.0;
            }
        }
        if let Some(meter) = self.meter.as_mut() {
            let _ = meter.add_frames_f32(samples);
        }
    }

    fn loudness(&self) -> Option<Loudness> {
        let m = self.meter.as_ref()?;
        let integrated = m.loudness_global().ok().filter(|v| v.is_finite())?;
        let range = m.loudness_range().unwrap_or(0.0);
        let peak = (0..self.channels as u32).filter_map(|c| m.true_peak(c).ok()).fold(0.0f64, f64::max);
        let true_peak = if peak > 0.0 { 20.0 * peak.log10() } else { f64::NEG_INFINITY };
        Some(Loudness { integrated, range, true_peak })
    }
}

fn run(path: &std::path::Path, tx: &async_channel::Sender<Message>, stop: &AtomicBool) -> Result<Option<Loudness>, String> {
    gst::init().map_err(|e| e.to_string())?;
    let make = |name: &str| gst::ElementFactory::make(name).build().map_err(|_| format!("GStreamer element {name} missing"));
    let src = make("filesrc")?;
    src.set_property("location", path.to_string_lossy().as_ref());
    let decode = make("decodebin")?;
    let convert = make("audioconvert")?;
    let caps = gst::Caps::builder("audio/x-raw").field("format", "F32LE").field("layout", "interleaved").build();
    let sink = gst_app::AppSink::builder().caps(&caps).sync(false).build();

    let pipeline = gst::Pipeline::new();
    pipeline.add_many([&src, &decode, &convert, sink.upcast_ref()]).map_err(|e| e.to_string())?;
    src.link(&decode).map_err(|e| e.to_string())?;
    convert.link(&sink).map_err(|e| e.to_string())?;
    let convert_sink = convert.static_pad("sink").ok_or("audioconvert without sink pad")?;
    decode.connect_pad_added(move |_, pad| {
        let is_audio = pad
            .current_caps()
            .or_else(|| Some(pad.query_caps(None)))
            .and_then(|c| c.structure(0).map(|s| s.name().starts_with("audio/")))
            .unwrap_or(false);
        if is_audio && !convert_sink.is_linked() {
            let _ = pad.link(&convert_sink);
        }
    });

    // Always back to Null, whatever happens below.
    struct Guard(gst::Pipeline);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.set_state(gst::State::Null);
        }
    }
    let guard = Guard(pipeline);
    guard.0.set_state(gst::State::Playing).map_err(|_| "cannot decode this file".to_string())?;
    let bus = guard.0.bus().ok_or("pipeline without bus")?;

    let mut state = State { meter: None, channels: 0, frames_per_bucket: 441, frames_in_bucket: 0, min: 0.0, max: 0.0, batch: Vec::new() };
    let mut last_batch = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        match sink.try_pull_sample(gst::ClockTime::from_mseconds(200)) {
            Some(sample) => {
                if state.meter.is_none() {
                    let s = sample.caps().and_then(|c| c.structure(0).map(|s| s.to_owned()));
                    let channels = s.as_ref().and_then(|s| s.get::<i32>("channels").ok()).unwrap_or(2).max(1);
                    let rate = s.as_ref().and_then(|s| s.get::<i32>("rate").ok()).unwrap_or(44100).max(1);
                    state.channels = channels as usize;
                    state.frames_per_bucket = ((rate as f64 / BUCKETS_PER_SECOND).round() as usize).max(1);
                    let mode = ebur128::Mode::I | ebur128::Mode::LRA | ebur128::Mode::TRUE_PEAK;
                    state.meter = ebur128::EbuR128::new(channels as u32, rate as u32, mode).ok();
                }
                let Some(buffer) = sample.buffer() else { continue };
                let Ok(map) = buffer.map_readable() else { continue };
                let samples: Vec<f32> = map.as_slice().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                state.push(&samples);
                if last_batch.elapsed() >= BATCH_EVERY && !state.batch.is_empty() {
                    if tx.send_blocking(Message::Peaks(std::mem::take(&mut state.batch))).is_err() {
                        return Ok(None); // nobody listens any more
                    }
                    last_batch = Instant::now();
                }
            }
            None => {
                if sink.is_eos() {
                    break;
                }
                if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error]) {
                    if let gst::MessageView::Error(err) = msg.view() {
                        return Err(err.error().to_string());
                    }
                }
            }
        }
    }
    if !state.batch.is_empty() {
        let _ = tx.send_blocking(Message::Peaks(std::mem::take(&mut state.batch)));
    }
    Ok(state.loudness())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_and_loudness_of_a_sine() {
        // 1 s of a full-scale 1 kHz sine, stereo, 48 kHz.
        let rate = 48_000;
        let mode = ebur128::Mode::I | ebur128::Mode::LRA | ebur128::Mode::TRUE_PEAK;
        let mut st = State {
            meter: ebur128::EbuR128::new(2, rate, mode).ok(),
            channels: 2,
            frames_per_bucket: 480,
            frames_in_bucket: 0,
            min: 0.0,
            max: 0.0,
            batch: Vec::new(),
        };
        let samples: Vec<f32> = (0..rate as usize)
            .flat_map(|i| {
                let v = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin() * 0.5;
                [v, v]
            })
            .collect();
        st.push(&samples);
        assert_eq!(st.batch.len(), 100);
        assert!(st.batch.iter().all(|b| (b[1] - 0.5).abs() < 0.01 && (b[0] + 0.5).abs() < 0.01));
        let l = st.loudness().unwrap();
        // A −6 dBFS sine in stereo: about −6 dBTP and about −6 LUFS (−3 per channel + 3 for two).
        assert!((l.true_peak + 6.0).abs() < 0.5, "{l:?}");
        assert!((l.integrated + 6.0).abs() < 1.0, "{l:?}");
    }
}
