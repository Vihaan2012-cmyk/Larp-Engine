//! The console's audio decoder (`xapu.dll`) done on the CPU: Opus packets
//! in, float PCM out, one command at a time per stream.
//!
//! The layouts are the GDK's (`xapu.h`), which packs to 4 bytes: a
//! process command's input pointer sits at +44 and a result is 80 bytes
//! (checked against the game's own code: it stores the input pointer with a
//! `movq` at +0x2C of the command and reads results from an 80-byte block).
//!
//! The game (play137 and earlier) connects once for `DecodeOpus` with 256
//! streams of 2 queued commands, `DisableFifoOrdering`, and a 1 MiB block
//! it splits into 640-byte packet slots and 7680-byte output slots; it
//! activates a stream (mono or stereo), sends one 20 ms packet per process
//! command (its stored u16 length dropped, frame count 960) and reads one
//! result per command.

use crate::opus::{Decoder, MAX_FRAME};

pub const S_OK: i32 = 0;
pub const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
pub const QUEUE_FULL: i32 = 0x8AC8_1000u32 as i32;
/// No result ready yet.
pub const PENDING_RESULTS: i32 = 0x8AC8_1001u32 as i32;
pub const INVALID_COMMAND: i32 = 0x8AC8_1002u32 as i32;
pub const INVALID_STREAM_INDEX: i32 = 0x8AC8_1003u32 as i32;
pub const ALREADY_ACTIVE: i32 = 0x8AC8_1005u32 as i32;
pub const PROCESSING_ERROR: i32 = 0x8AC8_1007u32 as i32;
pub const BAD_OPUS_PACKET: i32 = 0x8AC8_1008u32 as i32;

/// `XApuCommandType`.
pub const ACTIVATE: u32 = 1;
pub const DEACTIVATE: u32 = 2;
pub const PROCESS: u32 = 3;
pub const NOTIFY: u32 = 4;
pub const RESET: u32 = 5;

/// `XApuCommandOptions`.
pub const SIGNAL_ON_COMPLETION: u32 = 1;
pub const FLUSH: u32 = 2;
pub const RESET_DECODER: u32 = 4;

/// `XApuProcessType`.
pub const DECODE_OPUS: u32 = 1;
pub const DECODE_CONVERT_OPUS: u32 = 2;
pub const CONVERT_PCM: u32 = 3;

/// `XApuConnectOptions`.
pub const DISABLE_FIFO_ORDERING: u32 = 1;
pub const DEINTERLEAVED_INPUT: u32 = 2;
pub const DEINTERLEAVED_OUTPUT: u32 = 4;
pub const ENABLE_RESULT_READY_EVENT: u32 = 8;

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// `XApuConnectInputParameters` (24 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ConnectParams {
    pub process: u32,
    pub max_streams: u32,
    pub per_stream: u32,
    pub base_len: u32,
    pub frames_per_output: u32,
    pub options: u32,
}

impl ConnectParams {
    pub const SIZE: usize = 24;

    pub fn read(b: &[u8]) -> ConnectParams {
        ConnectParams { process: u32_at(b, 0), max_streams: u32_at(b, 4), per_stream: u32_at(b, 8), base_len: u32_at(b, 12), frames_per_output: u32_at(b, 16), options: u32_at(b, 20) }
    }
}

/// `XApuCommandId` (24 bytes): what every command starts with and every
/// result echoes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CommandId {
    pub kind: u32,
    pub stream: u32,
    pub sequence: u32,
    pub options: u32,
    pub context: u64,
}

impl CommandId {
    pub const SIZE: usize = 24;

    pub fn read(b: &[u8]) -> CommandId {
        CommandId { kind: u32_at(b, 0), stream: u32_at(b, 4), sequence: u32_at(b, 8), options: u32_at(b, 12), context: u64_at(b, 16) }
    }

    fn write(&self, out: &mut [u8]) {
        out[0..4].copy_from_slice(&self.kind.to_le_bytes());
        out[4..8].copy_from_slice(&self.stream.to_le_bytes());
        out[8..12].copy_from_slice(&self.sequence.to_le_bytes());
        out[12..16].copy_from_slice(&self.options.to_le_bytes());
        out[16..24].copy_from_slice(&self.context.to_le_bytes());
    }
}

/// A command, by its type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// `XApuDecodeConvertActivateCommand` (56 bytes).
    Activate { id: CommandId, channels: u32, start_pitch: f32, processing_len: u32, processing: u64 },
    /// `XApuDecodeConvertCommand` (64 bytes, packed: input at +44).
    Process { id: CommandId, pitch_ramp: f32, target_pitch: f32, first_frame: u32, frame_count: u32, input_len: u32, input: u64, max_output_len: u32, output: u64 },
    /// Deactivate, notify, reset: the id alone.
    Plain(CommandId),
}

impl Command {
    /// The bytes a command of `kind` takes.
    pub fn size(kind: u32) -> usize {
        match kind {
            ACTIVATE => 56,
            PROCESS => 64,
            _ => CommandId::SIZE,
        }
    }

    /// Reads a command from its bytes (at least `size(kind)` of them).
    pub fn read(b: &[u8]) -> Option<Command> {
        if b.len() < CommandId::SIZE {
            return None;
        }
        let id = CommandId::read(b);
        if b.len() < Command::size(id.kind) {
            return None;
        }
        Some(match id.kind {
            ACTIVATE => Command::Activate { id, channels: u32_at(b, 24), start_pitch: f32::from_bits(u32_at(b, 40)), processing_len: u32_at(b, 44), processing: u64_at(b, 48) },
            PROCESS => Command::Process {
                id,
                pitch_ramp: f32::from_bits(u32_at(b, 24)),
                target_pitch: f32::from_bits(u32_at(b, 28)),
                first_frame: u32_at(b, 32),
                frame_count: u32_at(b, 36),
                input_len: u32_at(b, 40),
                input: u64_at(b, 44),
                max_output_len: u32_at(b, 52),
                output: u64_at(b, 56),
            },
            _ => Command::Plain(id),
        })
    }

    pub fn id(&self) -> CommandId {
        match *self {
            Command::Activate { id, .. } | Command::Process { id, .. } | Command::Plain(id) => id,
        }
    }
}

/// `XApuResult` (80 bytes, packed).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ApuResult {
    pub id: CommandId,
    pub state: u32,
    pub state_data: u64,
    pub usec: u64,
    pub error: i32,
    pub frames: u32,
    pub output_len: u32,
    pub output: u64,
    pub pitch: f32,
    pub input_len: u32,
    pub input: u64,
}

impl ApuResult {
    pub const SIZE: usize = 80;

    pub fn to_bytes(&self) -> [u8; ApuResult::SIZE] {
        let mut b = [0u8; ApuResult::SIZE];
        self.id.write(&mut b);
        b[24..28].copy_from_slice(&self.state.to_le_bytes());
        b[28..36].copy_from_slice(&self.state_data.to_le_bytes());
        b[36..44].copy_from_slice(&self.usec.to_le_bytes());
        b[44..48].copy_from_slice(&self.error.to_le_bytes());
        b[48..52].copy_from_slice(&self.frames.to_le_bytes());
        b[52..56].copy_from_slice(&self.output_len.to_le_bytes());
        b[56..64].copy_from_slice(&self.output.to_le_bytes());
        b[64..68].copy_from_slice(&self.pitch.to_bits().to_le_bytes());
        b[68..72].copy_from_slice(&self.input_len.to_le_bytes());
        b[72..80].copy_from_slice(&self.input.to_le_bytes());
        b
    }
}

/// Where packets come from and PCM goes: the title's memory.
pub trait Guest {
    fn read(&self, addr: u64, len: usize) -> Option<Vec<u8>>;
    /// Writes samples at `addr` (room for `samples.len()` floats checked by
    /// the caller against the command's output length).
    fn write_f32(&self, addr: u64, samples: &[f32]);
}

/// One stream: its decoder and channels, made at activation.
struct Stream {
    decoder: Decoder,
    channels: usize,
    /// The pitch a decode-convert stream plays at (decode only: 1).
    pitch: f32,
}

/// A connection's streams and how it outputs. Commands of one stream must
/// be executed in order (the caller keeps one stream on one thread).
pub struct Streams {
    pub params: ConnectParams,
    streams: Vec<Option<Stream>>,
    pcm: Vec<f32>,
}

impl Streams {
    pub fn new(params: ConnectParams) -> Streams {
        let n = params.max_streams.clamp(1, 500) as usize;
        Streams { params, streams: (0..n).map(|_| None).collect(), pcm: Vec::with_capacity(MAX_FRAME * 2) }
    }

    /// Runs one command and gives its result (the decoded samples already in
    /// the guest's output buffer).
    pub fn execute(&mut self, cmd: &Command, guest: &dyn Guest) -> ApuResult {
        let id = cmd.id();
        let mut r = ApuResult { id, ..Default::default() };
        let Some(slot) = self.streams.get_mut(id.stream as usize) else {
            r.error = INVALID_STREAM_INDEX;
            return r;
        };
        match *cmd {
            Command::Activate { channels, start_pitch, .. } => {
                if slot.is_some() {
                    r.error = ALREADY_ACTIVE;
                } else if !(1..=2).contains(&channels) {
                    r.error = E_INVALIDARG;
                } else {
                    match Decoder::new(channels as usize) {
                        Ok(decoder) => {
                            let pitch = if start_pitch > 0.0 && self.params.process != DECODE_OPUS { start_pitch } else { 1.0 };
                            *slot = Some(Stream { decoder, channels: channels as usize, pitch });
                            r.pitch = pitch;
                        }
                        Err(_) => r.error = PROCESSING_ERROR,
                    }
                }
            }
            Command::Plain(CommandId { kind: DEACTIVATE, .. }) => {
                if slot.take().is_none() {
                    r.error = INVALID_STREAM_INDEX;
                }
            }
            Command::Plain(CommandId { kind: RESET, .. }) => match slot {
                Some(s) => match Decoder::new(s.channels) {
                    Ok(d) => s.decoder = d,
                    Err(_) => r.error = PROCESSING_ERROR,
                },
                None => r.error = INVALID_STREAM_INDEX,
            },
            Command::Plain(CommandId { kind: NOTIFY, .. }) => {}
            Command::Plain(_) => r.error = INVALID_COMMAND,
            Command::Process { first_frame, frame_count, input_len, input, max_output_len, output, target_pitch, .. } => {
                r.input_len = input_len;
                r.input = input;
                r.output = output;
                let Some(s) = slot.as_mut() else {
                    r.error = INVALID_STREAM_INDEX;
                    return r;
                };
                if self.params.process != DECODE_OPUS && target_pitch > 0.0 {
                    s.pitch = target_pitch;
                }
                r.pitch = s.pitch;
                if self.params.process == CONVERT_PCM {
                    // Not used by the game: the samples pass through at
                    // pitch 1.
                    let n = (input_len as usize / 4).min(max_output_len as usize / 4);
                    if let Some(b) = guest.read(input, n * 4) {
                        let f: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
                        guest.write_f32(output, &f);
                        r.frames = (n / s.channels) as u32;
                        r.output_len = (n * 4) as u32;
                    }
                    return r;
                }
                let Some(packet) = guest.read(input, input_len as usize) else {
                    r.error = E_INVALIDARG;
                    return r;
                };
                self.pcm.clear();
                let decoded = match s.decoder.decode(&packet, &mut self.pcm) {
                    Ok(n) => n,
                    Err(_) => {
                        r.error = BAD_OPUS_PACKET;
                        return r;
                    }
                };
                let ch = s.channels;
                let first = (first_frame as usize).min(decoded);
                let room = max_output_len as usize / (4 * ch);
                let frames = (decoded - first).min(frame_count as usize).min(room);
                let kept = &self.pcm[first * ch..(first + frames) * ch];
                if self.params.options & DEINTERLEAVED_OUTPUT != 0 && ch == 2 {
                    // Left frames first, then right; the midpoint is the
                    // frame count for decode only, the output size for
                    // decode-convert.
                    let mid = if self.params.process == DECODE_OPUS { frames } else { self.params.frames_per_output as usize };
                    let left: Vec<f32> = kept.chunks_exact(2).map(|f| f[0]).collect();
                    let right: Vec<f32> = kept.chunks_exact(2).map(|f| f[1]).collect();
                    guest.write_f32(output, &left);
                    guest.write_f32(output + (mid * 4) as u64, &right);
                } else {
                    guest.write_f32(output, kept);
                }
                r.frames = frames as u32;
                r.output_len = (frames * ch * 4) as u32;
                if self.params.process != DECODE_OPUS {
                    // Output ready, nothing held back (no rate conversion).
                    r.state = 1;
                }
            }
        }
        r
    }

    /// Whether a stream is active.
    pub fn active(&self, stream: u32) -> bool {
        self.streams.get(stream as usize).is_some_and(|s| s.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Guest memory: one byte vector at address 0x1000.
    struct Mem(RefCell<Vec<u8>>);

    impl Guest for Mem {
        fn read(&self, addr: u64, len: usize) -> Option<Vec<u8>> {
            let o = addr.checked_sub(0x1000)? as usize;
            self.0.borrow().get(o..o + len).map(|s| s.to_vec())
        }
        fn write_f32(&self, addr: u64, samples: &[f32]) {
            let o = (addr - 0x1000) as usize;
            let mut m = self.0.borrow_mut();
            for (i, s) in samples.iter().enumerate() {
                m[o + i * 4..o + i * 4 + 4].copy_from_slice(&s.to_le_bytes());
            }
        }
    }

    fn params() -> ConnectParams {
        ConnectParams { process: DECODE_OPUS, max_streams: 4, per_stream: 2, base_len: 0x10000, frames_per_output: 0, options: DISABLE_FIFO_ORDERING }
    }

    /// The game's own command bytes (play137): activate stream 0, mono.
    #[test]
    fn reads_the_games_activate_command() {
        let words = [1u32, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        let b: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        match Command::read(&b).unwrap() {
            Command::Activate { id, channels, .. } => {
                assert_eq!((id.kind, id.stream), (ACTIVATE, 0));
                assert_eq!(channels, 1);
            }
            c => panic!("{c:?}"),
        }
    }

    /// A process command laid out as the game builds it (game+0x4f20b1c):
    /// type 3 at +0, frame count at +0x24, input length +0x28, input
    /// pointer +0x2C, output length +0x34, output +0x38.
    #[test]
    fn reads_a_packed_process_command() {
        let mut b = vec![0u8; 64];
        b[0..4].copy_from_slice(&3u32.to_le_bytes());
        b[4..8].copy_from_slice(&7u32.to_le_bytes());
        b[0x24..0x28].copy_from_slice(&960u32.to_le_bytes());
        b[0x28..0x2C].copy_from_slice(&123u32.to_le_bytes());
        b[0x2C..0x34].copy_from_slice(&0x1122_3344_5566u64.to_le_bytes());
        b[0x34..0x38].copy_from_slice(&0xF00u32.to_le_bytes());
        b[0x38..0x40].copy_from_slice(&0xAABB_CCDDu64.to_le_bytes());
        match Command::read(&b).unwrap() {
            Command::Process { id, frame_count, input_len, input, max_output_len, output, .. } => {
                assert_eq!(id.stream, 7);
                assert_eq!((frame_count, input_len, input, max_output_len, output), (960, 123, 0x1122_3344_5566, 0xF00, 0xAABB_CCDD));
            }
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn a_result_is_80_bytes_with_lengths_where_the_game_reads_them() {
        let r = ApuResult { id: CommandId { kind: PROCESS, stream: 3, ..Default::default() }, frames: 960, output_len: 3840, ..Default::default() };
        let b = r.to_bytes();
        assert_eq!(u32_at(&b, 0), PROCESS);
        assert_eq!(u32_at(&b, 4), 3);
        assert_eq!(u32_at(&b, 48), 960);
        // The game keeps +0x34 of the result (game+0x4eaa8d5).
        assert_eq!(u32_at(&b, 52), 3840);
    }

    #[test]
    fn decodes_a_packet_into_the_output_buffer() {
        let mem = Mem(RefCell::new(vec![0x55; 0x4000]));
        // A silent 20 ms CELT packet at 0x1000, output at 0x2000.
        mem.0.borrow_mut()[0] = 0xF8;
        let mut s = Streams::new(params());
        let act = Command::Activate { id: CommandId { kind: ACTIVATE, stream: 1, ..Default::default() }, channels: 1, start_pitch: 0.0, processing_len: 0, processing: 0 };
        assert_eq!(s.execute(&act, &mem).error, S_OK);
        assert_eq!(s.execute(&act, &mem).error, ALREADY_ACTIVE);
        let p = Command::Process {
            id: CommandId { kind: PROCESS, stream: 1, sequence: 9, ..Default::default() },
            pitch_ramp: 0.0,
            target_pitch: 1.0,
            first_frame: 0,
            frame_count: 960,
            input_len: 1,
            input: 0x1000,
            max_output_len: 0xF00,
            output: 0x2000,
        };
        let r = s.execute(&p, &mem);
        assert_eq!((r.error, r.frames, r.output_len, r.id.sequence), (S_OK, 960, 3840, 9));
        let out = mem.read(0x2000, 3840).unwrap();
        assert!(out.chunks_exact(4).all(|c| f32::from_le_bytes(c.try_into().unwrap()).abs() < 1e-3), "silence written");
        // Past the samples the buffer is untouched.
        assert_eq!(mem.read(0x2000 + 3840, 4).unwrap(), vec![0x55; 4]);
        // First frames skipped and the count truncated.
        let p2 = match p {
            Command::Process { id, input, output, .. } => Command::Process { id, pitch_ramp: 0.0, target_pitch: 1.0, first_frame: 100, frame_count: 200, input_len: 1, input, max_output_len: 0xF00, output },
            _ => unreachable!(),
        };
        let r = s.execute(&p2, &mem);
        assert_eq!((r.frames, r.output_len), (200, 800));
        let d = Command::Plain(CommandId { kind: DEACTIVATE, stream: 1, ..Default::default() });
        assert_eq!(s.execute(&d, &mem).error, S_OK);
        assert_eq!(s.execute(&p, &mem).error, INVALID_STREAM_INDEX);
    }

    #[test]
    fn a_bad_packet_is_reported() {
        let mem = Mem(RefCell::new(vec![0; 0x4000]));
        // TOC code 3 with a frame count of 0: invalid.
        mem.0.borrow_mut()[0..2].copy_from_slice(&[0xFB, 0x00]);
        let mut s = Streams::new(params());
        let act = Command::Activate { id: CommandId { kind: ACTIVATE, stream: 0, ..Default::default() }, channels: 2, start_pitch: 0.0, processing_len: 0, processing: 0 };
        s.execute(&act, &mem);
        let p = Command::Process { id: CommandId { kind: PROCESS, ..Default::default() }, pitch_ramp: 0.0, target_pitch: 1.0, first_frame: 0, frame_count: 960, input_len: 2, input: 0x1000, max_output_len: 0x1E00, output: 0x2000 };
        let r = s.execute(&p, &mem);
        assert_eq!((r.error, r.frames), (BAD_OPUS_PACKET, 0));
    }

    #[test]
    fn real_game_audio_decodes() {
        // A stored stream from the game's banks, if the archive is here.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../GTA6.Xbox.v1.0.2.1/audio.rpf");
        let Ok(file) = std::fs::File::open(&path) else { return };
        // SAFETY: the archive is only read.
        let map = unsafe { memmap2::Mmap::map(&file).unwrap() };
        let banks = crate::awc::find_banks(&map, 0, 8);
        let mut decoded = 0;
        for (at, streams) in banks {
            let bank = &map[at..];
            for st in streams {
                let (Some(0x0B), Some(data)) = (st.codec(bank), st.data(bank)) else { continue };
                let packets = crate::opus::packets(data);
                let Some(first) = packets.first() else { continue };
                // Through the engine as the game would send it.
                let mut mem_bytes = vec![0u8; 0x4000];
                mem_bytes[..first.len()].copy_from_slice(first);
                let mem = Mem(RefCell::new(mem_bytes));
                let mut s = Streams::new(params());
                s.execute(&Command::Activate { id: CommandId { kind: ACTIVATE, ..Default::default() }, channels: 1, start_pitch: 0.0, processing_len: 0, processing: 0 }, &mem);
                let r = s.execute(
                    &Command::Process { id: CommandId { kind: PROCESS, ..Default::default() }, pitch_ramp: 0.0, target_pitch: 1.0, first_frame: 0, frame_count: 0xFFFF_FFFF, input_len: first.len() as u32, input: 0x1000, max_output_len: 0x1E00, output: 0x2000 },
                    &mem,
                );
                assert_eq!(r.error, S_OK);
                assert!(r.frames > 0);
                decoded += 1;
                if decoded >= 5 {
                    return;
                }
            }
        }
        assert!(decoded > 0, "no Opus stream in the first banks");
    }
}
