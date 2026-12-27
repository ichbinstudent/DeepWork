//! Embedded cross-platform audio engine for transition chimes and procedural
//! ambient focus soundscapes.
//!
//! All device initialization, synthesis, and playback run on a dedicated
//! background thread (`deepwork-audio`) backed by `cpal`, so the GTK4 main loop
//! and daemon event polling are never blocked. If no audio output device is
//! available or the OS audio server restarts, the engine logs a single warning
//! and fails silently without crashing or showing error toasts.

use std::cell::{Cell, RefCell};
use std::f32::consts::TAU;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, OutputCallbackInfo, SampleFormat, SizedSample, Stream, StreamConfig};
use deepwork_core::protocol::Event;

use crate::prefs::{self, AmbientSound, AudioPrefs, ChimeTone, clamp_audio_volume};

const MAX_ACTIVE_CHIMES: usize = 8;
const IDLE_RELEASE_DELAY: Duration = Duration::from_secs(2);
const RECONNECT_BACKOFF: Duration = Duration::from_secs(2);
const POLL_TICK: Duration = Duration::from_millis(200);

/// Lifecycle transition chimes supported by the embedded audio engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChimeKind {
    BlockStarted,
    BlockEnded,
    BreakStarted,
    BreakEnded,
    BlockWarning,
}

impl ChimeKind {
    /// Map a daemon event kind to its built-in transition chime, if any.
    pub fn from_event_kind(kind: &str) -> Option<Self> {
        match kind {
            "block_started" => Some(Self::BlockStarted),
            "block_ended" => Some(Self::BlockEnded),
            "break_started" => Some(Self::BreakStarted),
            "break_ended" => Some(Self::BreakEnded),
            "block_warning" | "freeze_warning" => Some(Self::BlockWarning),
            _ => None,
        }
    }
}

/// Decide whether a daemon lifecycle event should auto-start (`Some(true)`) or
/// auto-pause (`Some(false)`) ambient soundscape playback.
pub fn ambient_auto_transition(
    kind: &str,
    auto_play: bool,
    other_block_enforcing: bool,
) -> Option<bool> {
    if !auto_play {
        return None;
    }
    match kind {
        "block_started" | "break_ended" => Some(true),
        "break_started" => Some(false),
        "block_ended" if !other_block_enforcing => Some(false),
        _ => None,
    }
}

fn volume_percent_to_gain(percent: u8) -> f32 {
    let norm = f32::from(clamp_audio_volume(percent)) / 100.0;
    // Perceptual taper so low volume settings remain finely controllable.
    norm * norm
}

// ----------------------------------------------------------------------------- chime synthesis

struct NoteSpec {
    freq_hz: f32,
    start_secs: f32,
    duration_secs: f32,
    gain: f32,
}

fn chime_notes(kind: ChimeKind) -> &'static [NoteSpec] {
    match kind {
        // Ascending major triad — energizing focus start cue.
        ChimeKind::BlockStarted => &[
            NoteSpec {
                freq_hz: 523.25, // C5
                start_secs: 0.0,
                duration_secs: 0.28,
                gain: 0.55,
            },
            NoteSpec {
                freq_hz: 659.25, // E5
                start_secs: 0.10,
                duration_secs: 0.32,
                gain: 0.60,
            },
            NoteSpec {
                freq_hz: 783.99, // G5
                start_secs: 0.20,
                duration_secs: 0.42,
                gain: 0.65,
            },
        ],
        // Resolving descending cadence — warm completion cue.
        ChimeKind::BlockEnded => &[
            NoteSpec {
                freq_hz: 783.99, // G5
                start_secs: 0.0,
                duration_secs: 0.28,
                gain: 0.58,
            },
            NoteSpec {
                freq_hz: 659.25, // E5
                start_secs: 0.12,
                duration_secs: 0.30,
                gain: 0.55,
            },
            NoteSpec {
                freq_hz: 523.25, // C5
                start_secs: 0.24,
                duration_secs: 0.48,
                gain: 0.62,
            },
        ],
        // Relaxed downward fourth — calm transition into a break.
        ChimeKind::BreakStarted => &[
            NoteSpec {
                freq_hz: 587.33, // D5
                start_secs: 0.0,
                duration_secs: 0.34,
                gain: 0.55,
            },
            NoteSpec {
                freq_hz: 440.00, // A4
                start_secs: 0.15,
                duration_secs: 0.46,
                gain: 0.60,
            },
        ],
        // Crisp upward fifth — return to work from a break.
        ChimeKind::BreakEnded => &[
            NoteSpec {
                freq_hz: 587.33, // D5
                start_secs: 0.0,
                duration_secs: 0.24,
                gain: 0.55,
            },
            NoteSpec {
                freq_hz: 880.00, // A5
                start_secs: 0.11,
                duration_secs: 0.38,
                gain: 0.62,
            },
        ],
        // Soft double pulse — pre-block warning cue.
        ChimeKind::BlockWarning => &[
            NoteSpec {
                freq_hz: 698.46, // F5
                start_secs: 0.0,
                duration_secs: 0.18,
                gain: 0.50,
            },
            NoteSpec {
                freq_hz: 698.46, // F5
                start_secs: 0.20,
                duration_secs: 0.24,
                gain: 0.52,
            },
        ],
    }
}

/// Synthesize a mono PCM buffer for `kind` and `tone` at `sample_rate`.
pub(crate) fn synthesize_chime(
    kind: ChimeKind,
    tone: ChimeTone,
    sample_rate: u32,
    gain: f32,
) -> Vec<f32> {
    let sr = sample_rate.max(8_000) as f32;
    let notes = chime_notes(kind);
    let total_secs = notes
        .iter()
        .map(|n| n.start_secs + n.duration_secs)
        .fold(0.0_f32, f32::max);
    let total_samples = ((total_secs * sr).ceil() as usize).max(1);
    let mut buffer = vec![0.0_f32; total_samples];

    if gain <= 0.0 {
        return buffer;
    }

    let (attack_secs, decay_rate) = match tone {
        ChimeTone::Gentle => (0.010_f32, 6.5_f32),
        ChimeTone::Crisp => (0.004_f32, 8.5_f32),
        ChimeTone::Marimba => (0.002_f32, 11.0_f32),
    };

    for note in notes {
        let start_idx = (note.start_secs * sr) as usize;
        let note_len = (note.duration_secs * sr) as usize;
        for i in 0..note_len {
            let idx = start_idx + i;
            if idx >= total_samples {
                break;
            }
            let t = i as f32 / sr;
            let attack = (t / attack_secs).min(1.0);
            let decay = (-decay_rate * t).exp();
            // Short release ramp at the tail to avoid any truncation click.
            let remaining = (note.duration_secs - t).max(0.0);
            let tail = (remaining / 0.015).min(1.0);
            let env = attack * decay * tail;

            let phase = TAU * note.freq_hz * t;
            let raw = match tone {
                ChimeTone::Gentle => {
                    phase.sin() + 0.22 * (2.0 * phase).sin() + 0.06 * (3.0 * phase).sin()
                }
                ChimeTone::Crisp => {
                    phase.sin()
                        + 0.35 * (2.0 * phase).sin()
                        + 0.18 * (3.0 * phase).sin()
                        + 0.08 * (4.0 * phase).sin()
                }
                ChimeTone::Marimba => {
                    let overtone_env = (-24.0 * t).exp();
                    let transient_env = (-55.0 * t).exp();
                    phase.sin()
                        + 0.30 * overtone_env * (4.0 * phase).sin()
                        + 0.10 * transient_env * (10.0 * phase).sin()
                }
            };

            buffer[idx] += raw * env * note.gain * gain * 0.55;
        }
    }

    for sample in &mut buffer {
        *sample = sample.clamp(-1.0, 1.0);
    }
    buffer
}

struct ActiveChime {
    samples: Vec<f32>,
    cursor: usize,
}

impl ActiveChime {
    fn next_sample(&mut self) -> Option<f32> {
        let sample = *self.samples.get(self.cursor)?;
        self.cursor += 1;
        Some(sample)
    }
}

// ----------------------------------------------------------------------------- procedural ambient

/// Lightweight deterministic PRNG for real-time noise synthesis (no heap
/// allocation, no external crate).
struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Uniform sample in `[-1.0, 1.0]`.
    #[inline]
    fn next_bipolar(&mut self) -> f32 {
        let unit = ((self.next_u64() >> 40) as f32) * (1.0 / ((1u32 << 24) as f32));
        unit * 2.0 - 1.0
    }

    /// Uniform sample in `[0.0, 1.0)`.
    #[inline]
    fn next_unit(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) * (1.0 / ((1u32 << 24) as f32))
    }
}

/// Real-time procedural ambient soundscape generator.
///
/// Generates samples continuously in memory with zero loop seams and smooth
/// gain ramping when toggled or adjusted.
pub(crate) struct AmbientGenerator {
    sound: AmbientSound,
    sample_rate: f32,
    target_gain: f32,
    current_gain: f32,
    rng: XorShift64,
    // Paul Kellet 7-stage pink noise filter state.
    p0: f32,
    p1: f32,
    p2: f32,
    p3: f32,
    p4: f32,
    p5: f32,
    p6: f32,
    // Brown noise leaky integrator state.
    brown: f32,
    // Filtered rain states.
    rain_lp: f32,
    rain_lfo_phase: f32,
    drop_amp: f32,
    drop_phase: f32,
    drop_freq: f32,
}

impl AmbientGenerator {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            sound: AmbientSound::default(),
            sample_rate: sample_rate.max(8_000) as f32,
            target_gain: 0.0,
            current_gain: 0.0,
            rng: XorShift64::new(0x517C_C1B7_2722_0A95),
            p0: 0.0,
            p1: 0.0,
            p2: 0.0,
            p3: 0.0,
            p4: 0.0,
            p5: 0.0,
            p6: 0.0,
            brown: 0.0,
            rain_lp: 0.0,
            rain_lfo_phase: 0.0,
            drop_amp: 0.0,
            drop_phase: 0.0,
            drop_freq: 1600.0,
        }
    }

    pub(crate) fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000) as f32;
    }

    pub(crate) fn configure(&mut self, sound: AmbientSound, target_gain: f32) {
        self.sound = sound;
        self.target_gain = target_gain.clamp(0.0, 1.0);
    }

    pub(crate) fn is_silent(&self) -> bool {
        self.target_gain == 0.0 && self.current_gain < 1e-4
    }

    #[inline]
    fn next_pink_raw(&mut self) -> f32 {
        let white = self.rng.next_bipolar();
        self.p0 = 0.99886 * self.p0 + white * 0.0555179;
        self.p1 = 0.99332 * self.p1 + white * 0.0750759;
        self.p2 = 0.96900 * self.p2 + white * 0.153_852;
        self.p3 = 0.86650 * self.p3 + white * 0.3104856;
        self.p4 = 0.55000 * self.p4 + white * 0.5329522;
        self.p5 = -0.7616 * self.p5 - white * 0.0168980;
        let pink =
            self.p0 + self.p1 + self.p2 + self.p3 + self.p4 + self.p5 + self.p6 + white * 0.5362;
        self.p6 = white * 0.115926;
        (pink * 0.06).clamp(-1.0, 1.0)
    }

    #[inline]
    fn next_raw_sample(&mut self) -> f32 {
        match self.sound {
            AmbientSound::WhiteNoise => self.rng.next_bipolar() * 0.22,
            AmbientSound::PinkNoise => self.next_pink_raw() * 0.85,
            AmbientSound::BrownNoise => {
                let white = self.rng.next_bipolar();
                self.brown = (self.brown + 0.025 * white) / 1.025;
                (self.brown * 1.4).clamp(-1.0, 1.0) * 0.45
            }
            AmbientSound::SoftRain => {
                let pink = self.next_pink_raw();
                // Sample-rate normalized gentle low-pass (~1.4 kHz cutoff).
                let alpha = (TAU * 1400.0 / self.sample_rate).clamp(0.02, 0.5);
                self.rain_lp += alpha * (pink - self.rain_lp);

                // Slow organic swell (~0.12 Hz).
                self.rain_lfo_phase += TAU * 0.12 / self.sample_rate;
                if self.rain_lfo_phase >= TAU {
                    self.rain_lfo_phase -= TAU;
                }
                let swell = 0.88 + 0.12 * self.rain_lfo_phase.sin();

                // Occasional gentle raindrop impulses (~12 drops/sec).
                let drop_prob = 12.0 / self.sample_rate;
                if self.drop_amp < 0.002 && self.rng.next_unit() < drop_prob {
                    self.drop_amp = 0.04 + 0.06 * self.rng.next_unit();
                    self.drop_freq = 1100.0 + 1300.0 * self.rng.next_unit();
                    self.drop_phase = 0.0;
                }
                let drop = if self.drop_amp > 1e-4 {
                    self.drop_phase += TAU * self.drop_freq / self.sample_rate;
                    let s = self.drop_phase.sin() * self.drop_amp;
                    self.drop_amp *= (-45.0 / self.sample_rate).exp();
                    s
                } else {
                    self.drop_amp = 0.0;
                    0.0
                };

                ((self.rain_lp * 1.35 * swell) + drop).clamp(-1.0, 1.0) * 0.75
            }
        }
    }

    pub(crate) fn next_sample(&mut self) -> f32 {
        // ~25ms exponential smoothing so toggles and volume drags never click.
        let coeff = (1.0 / (0.025 * self.sample_rate)).clamp(0.0002, 0.05);
        self.current_gain += (self.target_gain - self.current_gain) * coeff;
        if self.current_gain < 1e-5 && self.target_gain == 0.0 {
            self.current_gain = 0.0;
            return 0.0;
        }
        self.next_raw_sample() * self.current_gain
    }
}

// ----------------------------------------------------------------------------- real-time mixer

pub(crate) struct Mixer {
    sample_rate: u32,
    ambient: AmbientGenerator,
    chimes: Vec<ActiveChime>,
}

impl Mixer {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8_000),
            ambient: AmbientGenerator::new(sample_rate),
            chimes: Vec::new(),
        }
    }

    pub(crate) fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000);
        self.ambient.set_sample_rate(self.sample_rate);
    }

    pub(crate) fn push_chime(&mut self, kind: ChimeKind, tone: ChimeTone, gain: f32) {
        let samples = synthesize_chime(kind, tone, self.sample_rate, gain);
        if self.chimes.len() >= MAX_ACTIVE_CHIMES {
            self.chimes.remove(0);
        }
        self.chimes.push(ActiveChime { samples, cursor: 0 });
    }

    pub(crate) fn set_ambient(&mut self, sound: AmbientSound, target_gain: f32) {
        self.ambient.configure(sound, target_gain);
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.chimes.is_empty() && self.ambient.is_silent()
    }

    pub(crate) fn next_sample(&mut self) -> f32 {
        let mut out = self.ambient.next_sample();
        let mut idx = 0;
        while idx < self.chimes.len() {
            if let Some(sample) = self.chimes[idx].next_sample() {
                out += sample;
                idx += 1;
            } else {
                self.chimes.swap_remove(idx);
            }
        }
        out.clamp(-1.0, 1.0)
    }
}

// ----------------------------------------------------------------------------- cpal worker thread

enum AudioCommand {
    PlayChime {
        kind: ChimeKind,
        tone: ChimeTone,
        gain: f32,
    },
    UpdateAmbient {
        sound: AmbientSound,
        target_gain: f32,
    },
    Shutdown,
}

struct ActiveStream {
    _stream: Stream,
    broken: Arc<AtomicBool>,
}

fn build_typed_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    broken: Arc<AtomicBool>,
) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = (config.channels as usize).max(1);
    let err_broken = broken.clone();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &OutputCallbackInfo| {
                if let Ok(mut guard) = mixer.try_lock() {
                    for frame in data.chunks_mut(channels) {
                        let value = T::from_sample(guard.next_sample());
                        for sample in frame.iter_mut() {
                            *sample = value;
                        }
                    }
                } else {
                    for sample in data.iter_mut() {
                        *sample = T::from_sample(0.0_f32);
                    }
                }
            },
            move |_err| {
                err_broken.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

fn open_output_stream(mixer: &Arc<Mutex<Mixer>>) -> Result<ActiveStream, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default audio output device".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("failed to query default output config: {e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    if let Ok(mut guard) = mixer.lock() {
        guard.set_sample_rate(config.sample_rate);
    }
    let broken = Arc::new(AtomicBool::new(false));
    let stream = match sample_format {
        SampleFormat::F32 => {
            build_typed_stream::<f32>(&device, config, mixer.clone(), broken.clone())
        }
        SampleFormat::F64 => {
            build_typed_stream::<f64>(&device, config, mixer.clone(), broken.clone())
        }
        SampleFormat::I16 => {
            build_typed_stream::<i16>(&device, config, mixer.clone(), broken.clone())
        }
        SampleFormat::U16 => {
            build_typed_stream::<u16>(&device, config, mixer.clone(), broken.clone())
        }
        SampleFormat::I32 => {
            build_typed_stream::<i32>(&device, config, mixer.clone(), broken.clone())
        }
        SampleFormat::I8 => {
            build_typed_stream::<i8>(&device, config, mixer.clone(), broken.clone())
        }
        SampleFormat::U8 => {
            build_typed_stream::<u8>(&device, config, mixer.clone(), broken.clone())
        }
        other => Err(format!("unsupported audio sample format: {other:?}")),
    }?;
    Ok(ActiveStream {
        _stream: stream,
        broken,
    })
}

fn run_audio_worker(rx: mpsc::Receiver<AudioCommand>, allow_device: bool) {
    let mixer = Arc::new(Mutex::new(Mixer::new(48_000)));
    let mut stream: Option<ActiveStream> = None;
    let mut warned = false;
    let mut idle_since: Option<Instant> = None;
    let mut last_open_attempt: Option<Instant> = None;
    let mut ambient_active = false;

    let ensure_stream = |stream: &mut Option<ActiveStream>,
                         warned: &mut bool,
                         last_open_attempt: &mut Option<Instant>,
                         force_retry: bool| {
        if !allow_device {
            return;
        }
        if let Some(active) = stream.as_ref() {
            if active.broken.load(Ordering::Relaxed) {
                *stream = None;
                if !*warned {
                    eprintln!("deepwork: audio output stream interrupted; will retry silently");
                    *warned = true;
                }
            } else {
                return;
            }
        }
        if !force_retry
            && let Some(prev) = *last_open_attempt
            && prev.elapsed() < RECONNECT_BACKOFF
        {
            return;
        }
        *last_open_attempt = Some(Instant::now());
        match open_output_stream(&mixer) {
            Ok(active) => {
                *stream = Some(active);
                *warned = false;
            }
            Err(err) => {
                if !*warned {
                    eprintln!("deepwork: audio output unavailable ({err}); continuing muted");
                    *warned = true;
                }
            }
        }
    };

    loop {
        match rx.recv_timeout(POLL_TICK) {
            Ok(AudioCommand::PlayChime { kind, tone, gain }) => {
                idle_since = None;
                if gain > 0.0 {
                    ensure_stream(&mut stream, &mut warned, &mut last_open_attempt, true);
                    if stream.is_some()
                        && let Ok(mut guard) = mixer.lock()
                    {
                        guard.push_chime(kind, tone, gain);
                    }
                }
            }
            Ok(AudioCommand::UpdateAmbient { sound, target_gain }) => {
                ambient_active = target_gain > 0.0;
                if ambient_active {
                    idle_since = None;
                    ensure_stream(&mut stream, &mut warned, &mut last_open_attempt, true);
                }
                if let Ok(mut guard) = mixer.lock() {
                    guard.set_ambient(sound, target_gain);
                }
            }
            Ok(AudioCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                drop(stream);
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Check for audio server restart or broken stream.
                if let Some(active) = stream.as_ref()
                    && active.broken.load(Ordering::Relaxed)
                {
                    stream = None;
                    if !warned {
                        eprintln!("deepwork: audio output stream interrupted; will retry silently");
                        warned = true;
                    }
                }

                // Attempt gentle reconnect if ambient soundscape should be playing.
                if ambient_active && stream.is_none() {
                    ensure_stream(&mut stream, &mut warned, &mut last_open_attempt, false);
                }

                // Release the output device after a brief idle period.
                let is_idle = mixer.lock().map(|g| g.is_idle()).unwrap_or(false);
                if is_idle && !ambient_active {
                    let since = idle_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= IDLE_RELEASE_DELAY && stream.is_some() {
                        stream = None;
                    }
                } else {
                    idle_since = None;
                }
            }
        }
    }
}

// ----------------------------------------------------------------------------- GTK main-thread facade

/// Shared GUI audio controller owned by `App` and referenced by `Ctx`, Settings,
/// and the Focus header popover.
pub struct AudioController {
    prefs: RefCell<AudioPrefs>,
    ambient_playing: Cell<bool>,
    persist: bool,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
    tx: mpsc::Sender<AudioCommand>,
}

impl AudioController {
    /// Create the production audio controller, loading persisted preferences
    /// from `settings.json` and starting the dedicated background audio thread.
    pub fn new() -> Rc<Self> {
        Self::new_inner(prefs::load_audio(), true, true)
    }

    /// Create an isolated controller for tests (no disk writes, no OS audio device).
    #[cfg(test)]
    pub(crate) fn new_for_test(initial: AudioPrefs) -> Rc<Self> {
        Self::new_inner(initial.normalized(), false, false)
    }

    fn new_inner(initial: AudioPrefs, persist: bool, allow_device: bool) -> Rc<Self> {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("deepwork-audio".to_string())
            .spawn(move || run_audio_worker(rx, allow_device));
        Rc::new(Self {
            prefs: RefCell::new(initial),
            ambient_playing: Cell::new(false),
            persist,
            listeners: RefCell::new(Vec::new()),
            tx,
        })
    }

    pub fn prefs(&self) -> AudioPrefs {
        self.prefs.borrow().clone()
    }

    pub fn is_muted(&self) -> bool {
        self.prefs.borrow().muted
    }

    pub fn is_ambient_playing(&self) -> bool {
        self.ambient_playing.get()
    }

    /// Register a callback invoked whenever audio preferences or playback state
    /// change, keeping Settings, Focus header, and Tray in sync.
    pub fn subscribe(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }

    fn notify_listeners(&self) {
        let listeners = self.listeners.borrow().clone();
        listeners.iter().for_each(|f| f());
    }

    fn update_prefs(&self, f: impl FnOnce(&mut AudioPrefs)) {
        let updated = {
            let mut guard = self.prefs.borrow_mut();
            f(&mut guard);
            *guard = guard.normalized();
            guard.clone()
        };
        if self.persist {
            prefs::save_audio(updated.clone());
        }
        self.sync_ambient_to_worker(&updated);
        self.notify_listeners();
    }

    fn sync_ambient_to_worker(&self, prefs: &AudioPrefs) {
        let target_gain = if self.ambient_playing.get() && !prefs.muted {
            volume_percent_to_gain(prefs.ambient_volume)
        } else {
            0.0
        };
        let _ = self.tx.send(AudioCommand::UpdateAmbient {
            sound: prefs.ambient_sound,
            target_gain,
        });
    }

    pub fn set_chimes_enabled(&self, enabled: bool) {
        if self.prefs.borrow().chimes_enabled == enabled {
            return;
        }
        self.update_prefs(|p| p.chimes_enabled = enabled);
    }

    pub fn set_chime_tone(&self, tone: ChimeTone) {
        if self.prefs.borrow().chime_tone == tone {
            return;
        }
        self.update_prefs(|p| p.chime_tone = tone);
    }

    pub fn set_chime_volume(&self, volume: u8) {
        let clamped = clamp_audio_volume(volume);
        if self.prefs.borrow().chime_volume == clamped {
            return;
        }
        self.update_prefs(|p| p.chime_volume = clamped);
    }

    pub fn set_ambient_sound(&self, sound: AmbientSound) {
        if self.prefs.borrow().ambient_sound == sound {
            return;
        }
        self.update_prefs(|p| p.ambient_sound = sound);
    }

    pub fn set_ambient_volume(&self, volume: u8) {
        let clamped = clamp_audio_volume(volume);
        if self.prefs.borrow().ambient_volume == clamped {
            return;
        }
        self.update_prefs(|p| p.ambient_volume = clamped);
    }

    pub fn set_ambient_auto_play(&self, auto_play: bool) {
        if self.prefs.borrow().ambient_auto_play == auto_play {
            return;
        }
        self.update_prefs(|p| p.ambient_auto_play = auto_play);
    }

    pub fn set_muted(&self, muted: bool) {
        if self.prefs.borrow().muted == muted {
            return;
        }
        self.update_prefs(|p| p.muted = muted);
    }

    pub fn toggle_muted(&self) -> bool {
        let next = !self.is_muted();
        self.set_muted(next);
        next
    }

    pub fn set_ambient_playing(&self, playing: bool) {
        if self.ambient_playing.get() == playing {
            return;
        }
        self.ambient_playing.set(playing);
        let prefs = self.prefs();
        self.sync_ambient_to_worker(&prefs);
        self.notify_listeners();
    }

    #[cfg(test)]
    pub fn toggle_ambient_playing(&self) -> bool {
        let next = !self.ambient_playing.get();
        self.set_ambient_playing(next);
        next
    }

    /// Play a transition chime immediately for previewing the configured tone
    /// and volume in Settings.
    pub fn preview_chime(&self) {
        let prefs = self.prefs();
        let gain = volume_percent_to_gain(prefs.chime_volume.max(15));
        let _ = self.tx.send(AudioCommand::PlayChime {
            kind: ChimeKind::BlockStarted,
            tone: prefs.chime_tone,
            gain,
        });
    }

    /// Dispatch daemon lifecycle events to transition chimes and optional
    /// ambient soundscape auto-play/auto-pause.
    pub fn handle_events(
        &self,
        events: &[Event],
        other_block_enforcing: impl Fn(Option<&str>) -> bool,
    ) {
        let prefs = self.prefs();
        for ev in events {
            if prefs.chimes_enabled
                && !prefs.muted
                && let Some(kind) = ChimeKind::from_event_kind(&ev.kind)
            {
                let gain = volume_percent_to_gain(prefs.chime_volume);
                if gain > 0.0 {
                    let _ = self.tx.send(AudioCommand::PlayChime {
                        kind,
                        tone: prefs.chime_tone,
                        gain,
                    });
                }
            }
            if let Some(should_play) = ambient_auto_transition(
                &ev.kind,
                prefs.ambient_auto_play,
                other_block_enforcing(ev.block_id.as_deref()),
            ) {
                self.set_ambient_playing(should_play);
            }
        }
    }
}

impl Drop for AudioController {
    fn drop(&mut self) {
        let _ = self.tx.send(AudioCommand::Shutdown);
    }
}

#[cfg(test)]
mod tests;
