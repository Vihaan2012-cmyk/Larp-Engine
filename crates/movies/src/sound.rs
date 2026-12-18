//! Where a movie's audio goes: one voice per selected track on the shared mixer.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Media::Audio::XAudio2::{
    IXAudio2, IXAudio2MasteringVoice, IXAudio2SourceVoice, XAudio2CreateWithVersionInfo, XAUDIO2_BUFFER,
    XAUDIO2_DEFAULT_PROCESSOR, XAUDIO2_VOICE_STATE,
};
use windows::Win32::Media::Audio::{AudioCategory_GameEffects, WAVEFORMATEX};

pub trait AudioSink: Send {
    /// Appends the samples (interleaved, `-1..1`) of the next stretch of `track`.
    fn push(&mut self, track: usize, rate: u32, channels: u8, samples: Vec<f32>);
    /// Drops everything not yet played, as a seek does.
    fn flush(&mut self);
    fn set_gain(&mut self, track: usize, gain: f32);
    fn pause(&mut self, paused: bool);
    /// How long the audio of the lowest-numbered track has played since the last flush; `None` while nothing has been
    /// pushed. It stands still when the device does not consume or the voice has run dry.
    fn position(&self) -> Option<Duration> {
        None
    }
}

/// The process's XAudio2 engine for movie sound (one, made on first use).
struct Engine {
    xa: IXAudio2,
    _master: IXAudio2MasteringVoice,
}

// SAFETY: XAudio2's engine and voices are free-threaded.
unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

fn engine() -> Option<&'static Engine> {
    static E: std::sync::OnceLock<Option<Engine>> = std::sync::OnceLock::new();
    E.get_or_init(|| {
        // SAFETY: COM initialisation and XAudio2 calls with valid arguments.
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let mut xa: Option<IXAudio2> = None;
            XAudio2CreateWithVersionInfo(&mut xa, 0, XAUDIO2_DEFAULT_PROCESSOR, 0).ok()?;
            let xa = xa?;
            let mut master: Option<IXAudio2MasteringVoice> = None;
            xa.CreateMasteringVoice(&mut master, 0, 0, 0, PCWSTR::null(), None, AudioCategory_GameEffects).ok()?;
            Some(Engine { xa, _master: master? })
        }
    })
    .as_ref()
}

/// One track's XAudio2 source voice and the buffers it has not finished.
struct Voice {
    voice: IXAudio2SourceVoice,
    rate: u32,
    queue: VecDeque<Box<[f32]>>,
    /// Samples played (per channel) at the last flush.
    base: u64,
}

// SAFETY: as Engine.
unsafe impl Send for Voice {}

impl Voice {
    fn played(&self) -> u64 {
        let mut st = XAUDIO2_VOICE_STATE::default();
        // SAFETY: querying our own voice.
        unsafe { self.voice.GetState(&mut st, 0) };
        st.SamplesPlayed
    }

    fn trim(&mut self) {
        let mut st = XAUDIO2_VOICE_STATE::default();
        // SAFETY: as above.
        unsafe { self.voice.GetState(&mut st, 0) };
        while self.queue.len() > st.BuffersQueued as usize {
            self.queue.pop_front();
        }
    }
}

/// Plays on XAudio2, one source voice per track; the voices go when it is dropped.
pub struct EngineSink {
    voices: BTreeMap<usize, Voice>,
    gains: BTreeMap<usize, f32>,
    paused: bool,
}

impl EngineSink {
    pub fn new() -> EngineSink {
        EngineSink { voices: BTreeMap::new(), gains: BTreeMap::new(), paused: false }
    }
}

impl Default for EngineSink {
    fn default() -> Self {
        EngineSink::new()
    }
}

impl AudioSink for EngineSink {
    fn push(&mut self, track: usize, rate: u32, channels: u8, samples: Vec<f32>) {
        if samples.is_empty() || channels == 0 {
            return;
        }
        let Some(e) = engine() else { return };
        if !self.voices.contains_key(&track) {
            let ch = u16::from(channels);
            let fmt = WAVEFORMATEX {
                wFormatTag: 3, // IEEE float
                nChannels: ch,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 4 * u32::from(ch),
                nBlockAlign: 4 * ch,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let mut v: Option<IXAudio2SourceVoice> = None;
            // SAFETY: a voice of our engine with a valid format.
            unsafe {
                if e.xa.CreateSourceVoice(&mut v, &fmt, 0, 2.0, None, None, None).is_err() {
                    return;
                }
            }
            let Some(v) = v else { return };
            // SAFETY: our voice.
            unsafe {
                let _ = v.SetVolume(self.gains.get(&track).copied().unwrap_or(1.0), 0);
                if !self.paused {
                    let _ = v.Start(0, 0);
                }
            }
            self.voices.insert(track, Voice { voice: v, rate, queue: VecDeque::new(), base: 0 });
        }
        let v = self.voices.get_mut(&track).unwrap();
        v.trim();
        let data: Box<[f32]> = samples.into_boxed_slice();
        let buf = XAUDIO2_BUFFER { AudioBytes: (data.len() * 4) as u32, pAudioData: data.as_ptr().cast(), ..Default::default() };
        // SAFETY: the data stays alive in the queue until played.
        if unsafe { v.voice.SubmitSourceBuffer(&buf, None) }.is_ok() {
            v.queue.push_back(data);
        }
    }

    fn flush(&mut self) {
        for v in self.voices.values_mut() {
            // SAFETY: our voice; its buffers are dropped only after the
            // flush finished with them (trim on the next push).
            unsafe {
                let _ = v.voice.FlushSourceBuffers();
            }
            v.base = v.played();
        }
    }

    fn position(&self) -> Option<Duration> {
        let v = self.voices.values().next()?;
        let played = v.played().saturating_sub(v.base);
        Some(Duration::from_secs_f64(played as f64 / f64::from(v.rate.max(1))))
    }

    fn set_gain(&mut self, track: usize, gain: f32) {
        self.gains.insert(track, gain);
        if let Some(v) = self.voices.get(&track) {
            // SAFETY: our voice.
            unsafe {
                let _ = v.voice.SetVolume(gain, 0);
            }
        }
    }

    fn pause(&mut self, paused: bool) {
        self.paused = paused;
        for v in self.voices.values() {
            // SAFETY: our voice.
            unsafe {
                let _ = if paused { v.voice.Stop(0, 0) } else { v.voice.Start(0, 0) };
            }
        }
    }
}

impl Drop for EngineSink {
    fn drop(&mut self) {
        for v in self.voices.values() {
            // SAFETY: our voice, destroyed with its buffers still alive here.
            unsafe { v.voice.DestroyVoice() };
        }
    }
}

