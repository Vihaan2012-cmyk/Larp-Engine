//! The 23 `Bink2Scarlett.dll` imports, as the executable calls them.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::decoder::{StreamInfo, decoder_factory};
use super::header::{HEADER_BYTES, MovieHeader, PREFIX_BYTES, parse_audio_tracks, parse_header};
use super::player::{Player, SystemClock, WAIT_CAP};
use super::sound::EngineSink;
use super::source::{ByteSource, FileSource, MemorySource, loader, read_fully};
use crate::note;

const WORDS: usize = 0x1C0;
const WIDTH: usize = 0;
const HEIGHT: usize = 1;
const FRAMES: usize = 0x08 / 4;
const FRAME_NUM: usize = 0x0C / 4;
const LAST_FRAME_NUM: usize = 0x10 / 4;
const RATE: usize = 0x14 / 4;
const RATE_DIV: usize = 0x18 / 4;
const AUDIO_TRACKS: usize = 0x38 / 4;
const PAUSED: usize = 0x11C / 4;
/// The YCrCb-to-RGB conversion the game's movie shader takes from the handle (`006f0380` copies `+0x60..+0xa0` into
/// its constant buffer, and `006f0560` reads `+0x60` and `+0x74` again): four rows of four floats, the Cr, Cb,
/// constant and Y terms of red, green and blue. The BT.709 limited-range conversion of HD video (the title's
/// movies keep their luma within 16..235), chroma read as 0 to 1.
const COLOR_SPACE: usize = 0x60 / 4;
const COLOR_SPACE_ROWS: [[f32; 4]; 4] = [
    [1.792_741, -0.532_909, 0.0, 0.0],
    [0.0, -0.213_249, 2.112_402, 0.0],
    [-0.972_942, 0.301_484, -1.133_402, 0.0],
    [1.164_383, 1.164_383, 1.164_383, 0.0],
];

/// `BinkOpen` flags: a stream in memory, and the sound-track option list.
const FLAG_FROM_MEMORY: u32 = 0x0400_0000;
const FLAG_SOUND_TRACK: u32 = 0x4000;
const VIDEO_ALPHA: u32 = 0x0010_0000;

type OpenFn = unsafe extern "win64" fn(*mut u64, *const c_void, u32) -> i32;
type ReadFn = unsafe extern "win64" fn(*mut u64, *mut u8, u64) -> u64;
type CloseFn = unsafe extern "win64" fn(*mut u64);

/// The four functions of `BinkSetOSFileCallbacks`. The third (seek) takes `(file, position)`; playback reads
/// each stream once from its start, so it is never called.
#[derive(Clone, Copy)]
struct FileCallbacks {
    open: usize,
    read: usize,
    close: usize,
}

static CALLBACKS: Mutex<Option<FileCallbacks>> = Mutex::new(None);

/// A file the executable's own callbacks opened. The first word of the 256-byte block is the executable's
/// file object, which is all its callbacks touch.
struct CallbackSource {
    callbacks: FileCallbacks,
    file: Box<[u64; 32]>,
}

// SAFETY: the callbacks are the executable's own and are made to be called from Bink's threads.
unsafe impl Send for CallbackSource {}

impl CallbackSource {
    /// # Safety
    /// `name` is what the executable passed to `BinkOpenWithOptions`, which its open callback understands.
    unsafe fn open(
        callbacks: FileCallbacks,
        name: *const c_void,
        flags: u32,
    ) -> Option<CallbackSource> {
        let mut file = Box::new([0u64; 32]);
        // SAFETY: the address was registered as the open callback, which has this shape.
        let open: OpenFn = unsafe { std::mem::transmute(callbacks.open) };
        // SAFETY: as above; `file` is a stable block.
        let ok = unsafe { open(file.as_mut_ptr(), name, flags) } & 0xFF != 0;
        ok.then_some(CallbackSource { callbacks, file })
    }
}

impl ByteSource for CallbackSource {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        // SAFETY: the address was registered as the read callback, which has this shape.
        let read: ReadFn = unsafe { std::mem::transmute(self.callbacks.read) };
        // SAFETY: `buf` is valid for its length.
        let n = unsafe { read(self.file.as_mut_ptr(), buf.as_mut_ptr(), buf.len() as u64) };
        (n as usize).min(buf.len())
    }
}

impl Drop for CallbackSource {
    fn drop(&mut self) {
        // SAFETY: the address was registered as the close callback, which has this shape.
        let close: CloseFn = unsafe { std::mem::transmute(self.callbacks.close) };
        // SAFETY: the block the open callback filled in.
        unsafe { close(self.file.as_mut_ptr()) };
    }
}

struct Movie {
    player: Player,
    image: Box<[u32; WORDS]>,
}

impl Movie {
    fn word(&mut self, index: usize, value: u32) {
        // SAFETY: inside the image; the game reads it without a lock, so the writes are volatile.
        unsafe { self.image.as_mut_ptr().add(index).write_volatile(value) }
    }

    fn sync(&mut self) {
        let (cur, last, paused) = (
            self.player.current(),
            self.player.last_word(),
            self.player.paused(),
        );
        self.word(FRAME_NUM, cur);
        self.word(LAST_FRAME_NUM, last);
        self.word(PAUSED, u32::from(paused));
    }
}

static MOVIES: Mutex<BTreeMap<usize, Arc<Mutex<Movie>>>> = Mutex::new(BTreeMap::new());

/// Counts the game's calls of each export, logged at 1, 2, 4, 8, ... calls.
fn calls(name: &'static str) {
    static COUNTS: Mutex<BTreeMap<&'static str, u64>> = Mutex::new(BTreeMap::new());
    let n = {
        let mut counts = COUNTS.lock().unwrap_or_else(|p| p.into_inner());
        let n = counts.entry(name).or_default();
        *n += 1;
        *n
    };
    if n.is_power_of_two() {
        base::log::line(&format!("movies: {name} called {n} times, from {}", base::place::here(5)));
    }
}

static NOTED: [AtomicBool; 6] = [const { AtomicBool::new(false) }; 6];

fn note_once(slot: usize, text: &str) {
    if !NOTED[slot].swap(true, Ordering::Relaxed) {
        note(text.to_string());
    }
}

fn find(handle: usize) -> Option<Arc<Mutex<Movie>>> {
    MOVIES.lock().ok()?.get(&handle).cloned()
}

fn with<R>(handle: usize, f: impl FnOnce(&mut Movie) -> R) -> Option<R> {
    let movie = find(handle)?;
    let mut movie = movie.lock().unwrap_or_else(|p| p.into_inner());
    let result = f(&mut movie);
    movie.sync();
    Some(result)
}

/// The caller's name or stream: opens whatever it is and reads its first bytes.
fn open_source(source: *const u8, flags: u32) -> Option<Box<dyn ByteSource>> {
    if source.is_null() {
        return None;
    }
    let callbacks = CALLBACKS.lock().ok().and_then(|c| *c);
    let magic = |at: usize| {
        // SAFETY: a name is NUL-terminated, so a byte is read only after every byte before it matched
        // `KB2` and a revision letter, which no name starts with.
        unsafe { source.add(at).read() }
    };
    let in_memory = flags & FLAG_FROM_MEMORY != 0
        || (magic(0) == b'K'
            && magic(1) == b'B'
            && magic(2) == b'2'
            && magic(3).is_ascii_lowercase());
    if in_memory {
        // SAFETY: a stream in memory holds at least its fixed header; the size is raised once it is read.
        return Some(Box::new(unsafe { MemorySource::new(source, HEADER_BYTES) }));
    }
    if let Some(callbacks) = callbacks {
        // SAFETY: the executable's own name block, passed through to its own callback.
        let file = unsafe { CallbackSource::open(callbacks, source as *const c_void, flags) }?;
        return Some(Box::new(file));
    }
    let mut name = Vec::new();
    for at in 0..1024 {
        // SAFETY: bounded read of a NUL-terminated string.
        let byte = unsafe { source.add(at).read() };
        if byte == 0 {
            break;
        }
        name.push(byte);
    }
    let file = crate::open_read(&String::from_utf8(name).ok()?).ok()?;
    Some(Box::new(FileSource(file)))
}

/// The audio tracks the options pick: `+0x1c` is how many ids and `+0x20` points at them. Without options
/// (or without the sound-track flag) the first track plays.
fn selected_tracks(options: *const u8, flags: u32, info: &StreamInfo) -> Vec<usize> {
    if info.audio.is_empty() {
        return Vec::new();
    }
    if options.is_null() || flags & FLAG_SOUND_TRACK == 0 {
        return vec![0];
    }
    // SAFETY: the options block is at least 0x28 bytes (`movies.md` notes in the module docs).
    let (count, ids) = unsafe {
        (
            (options.add(0x1C) as *const u32).read_unaligned(),
            (options.add(0x20) as *const usize).read_unaligned(),
        )
    };
    let mut selected = Vec::new();
    for i in 0..count.min(32) as usize {
        // SAFETY: `count` ids at the pointer.
        let id = unsafe { ((ids + i * 4) as *const u32).read_unaligned() };
        if let Some(track) = info.audio.iter().position(|t| t.id == id)
            && !selected.contains(&track)
        {
            selected.push(track);
        }
    }
    selected
}

/// `HBINK BinkOpenWithOptions(name_or_stream, options, flags)`
#[unsafe(export_name = "BinkOpenWithOptions")]
pub extern "win64" fn open_with_options(
    source: *const u8,
    options: *const c_void,
    flags: u32,
) -> usize {
    base::guard("BinkOpenWithOptions", Default::default(), || {
    calls("BinkOpenWithOptions");
    let mut byte_source = open_source(source, flags);
    let mut prefix = vec![0u8; PREFIX_BYTES];
    let header = byte_source.as_mut().and_then(|s| {
        let n = read_fully(s.as_mut(), &mut prefix[..HEADER_BYTES]);
        prefix.truncate(n);
        let header = parse_header(&prefix).ok()?;
        s.set_limit(header.stream_bytes as usize);
        let more = (header.stream_bytes as usize).min(PREFIX_BYTES);
        let have = prefix.len();
        prefix.resize(more.max(have), 0);
        let n = read_fully(s.as_mut(), &mut prefix[have..]);
        prefix.truncate(have + n);
        Some(header)
    });
    let (header, byte_source) = match (header, byte_source) {
        (Some(header), Some(source)) => (header, Some(source)),
        _ => {
            note_once(
                0,
                "Bink: a movie's header could not be read; it is treated as one 1920x1080 frame",
            );
            (MovieHeader::FALLBACK, None)
        }
    };
    let audio = parse_audio_tracks(&prefix, header.audio_tracks);
    let info = StreamInfo {
        width: header.width,
        height: header.height,
        frames: header.frames,
        fps_num: header.rate,
        fps_den: header.rate_divisor,
        has_alpha: header.video_flags & VIDEO_ALPHA != 0,
        audio,
    };
    let selected = selected_tracks(options as *const u8, flags, &info);
    let loader = match (byte_source, decoder_factory()) {
        (Some(source), Some(factory)) => Some(loader(source, prefix, header.stream_bytes, factory)),
        (Some(_), None) => {
            note_once(
                1,
                "Bink: no Bink 2 decoder is installed, so every movie ends at once and shows black",
            );
            None
        }
        (None, _) => None,
    };
    let player = Player::new(
        info,
        selected,
        loader,
        Box::new(EngineSink::new()),
        Arc::new(SystemClock::new()),
    );
    let mut movie = Movie {
        player,
        image: Box::new([0u32; WORDS]),
    };
    let info = movie.player.info().clone();
    movie.word(WIDTH, info.width);
    movie.word(HEIGHT, info.height);
    movie.word(FRAMES, info.frames);
    movie.word(RATE, info.fps_num);
    movie.word(RATE_DIV, info.fps_den);
    let tracks = movie.player.track_count();
    movie.word(AUDIO_TRACKS, tracks);
    for (i, value) in COLOR_SPACE_ROWS.iter().flatten().enumerate() {
        movie.word(COLOR_SPACE + i, value.to_bits());
    }
    movie.sync();
    let handle = movie.image.as_ptr() as usize;
    crate::OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if info.width >= 1280 {
        crate::overlay::starting();
    }
    note(format!(
        "Bink: opened {} ({}x{}, {} frames at {}/{} fps, {} audio track(s) of {}, alpha {}, flags {flags:#x}, handle {handle:#x})",
        movie_name(source, flags),
        info.width,
        info.height,
        info.frames,
        info.fps_num,
        info.fps_den.max(1),
        tracks,
        info.audio.len(),
        info.has_alpha
    ));
    if let Ok(mut movies) = MOVIES.lock() {
        movies.insert(handle, Arc::new(Mutex::new(movie)));
    }
    handle
})
}

/// The path the game asked for, from its name block (`+0x10` resolved path, else `+0x00` raw), or "a stream".
fn movie_name(source: *const u8, flags: u32) -> String {
    const FROM_MEMORY: u32 = 0x0400_0000;
    if source.is_null() || flags & FROM_MEMORY != 0 {
        return "a movie in memory".into();
    }
    let text_at = |field: usize| -> Option<String> {
        let words = crate::read_memory(source as usize + field, 8)?;
        let pointer = usize::from_le_bytes(words.try_into().ok()?);
        let bytes = crate::read_memory(pointer, 260)?;
        let end = bytes.iter().position(|&b| b == 0)?;
        (end > 0).then(|| String::from_utf8_lossy(&bytes[..end]).into_owned())
    };
    text_at(0x10)
        .or_else(|| text_at(0))
        .unwrap_or_else(|| "a movie".into())
}

#[unsafe(export_name = "BinkClose")]
pub extern "win64" fn close(handle: usize) {
    base::guard("BinkClose", Default::default(), || {
    calls("BinkClose");
    let movie = MOVIES.lock().ok().and_then(|mut m| m.remove(&handle));
    if let Some(movie) = movie {
        let mut movie = movie.lock().unwrap_or_else(|p| p.into_inner());
        note(format!(
            "Bink: closed handle {handle:#x} at frame {} of {} (ended {})",
            movie.player.current(),
            movie.player.info().frames,
            movie.player.ended()
        ));
        movie.player.close();
    }
})
}

#[unsafe(export_name = "BinkDoFrame")]
pub extern "win64" fn do_frame(handle: usize) -> i32 {
    base::guard("BinkDoFrame", Default::default(), || {
    calls("BinkDoFrame");
    with(handle, |m| m.player.do_frame());
    0
})
}

#[unsafe(export_name = "BinkDoFrameAsyncMulti")]
pub extern "win64" fn do_frame_async_multi(
    handle: usize,
    _threads: *const u32,
    _count: u32,
) -> i32 {
    base::guard("BinkDoFrameAsyncMulti", Default::default(), || {
    calls("BinkDoFrameAsyncMulti");
    with(handle, |m| m.player.do_frame_start());
    1
})
}

/// A negative time waits as long as the player allows.
#[unsafe(export_name = "BinkDoFrameAsyncWait")]
pub extern "win64" fn do_frame_async_wait(handle: usize, microseconds: i32) -> i32 {
    base::guard("BinkDoFrameAsyncWait", Default::default(), || {
    calls("BinkDoFrameAsyncWait");
    let patience = if microseconds < 0 {
        WAIT_CAP
    } else {
        Duration::from_micros(microseconds as u64).min(WAIT_CAP)
    };
    with(handle, |m| i32::from(m.player.do_frame_wait(patience))).unwrap_or(1)
})
}

#[unsafe(export_name = "BinkFreeGlobals")]
pub extern "win64" fn free_globals() {
    base::guard("BinkFreeGlobals", Default::default(), || {
    calls("BinkFreeGlobals");})
}

#[unsafe(export_name = "BinkGetFrameBuffersInfo")]
pub extern "win64" fn get_frame_buffers_info(handle: usize, info: *mut c_void) {
    base::guard("BinkGetFrameBuffersInfo", Default::default(), || {
    calls("BinkGetFrameBuffersInfo");
    if info.is_null() {
        return;
    }
    crate::watch::described(handle, info as usize);
    // SAFETY: the game passes its 0x108-byte description.
    with(handle, |m| unsafe { m.player.describe(info as *mut u8) });
})
}

#[unsafe(export_name = "BinkGetKeyFrame")]
pub extern "win64" fn get_key_frame(handle: usize, frame: u32, _flags: i32) -> u32 {
    base::guard("BinkGetKeyFrame", Default::default(), || {
    calls("BinkGetKeyFrame");
    with(handle, |m| match frame {
        0 => m.player.current(),
        f => f.min(m.player.info().frames),
    })
    .unwrap_or(0)
})
}

#[unsafe(export_name = "BinkGetPlatformInfo")]
pub extern "win64" fn get_platform_info(_which: i32, _out: *mut c_void) -> i32 {
    base::guard("BinkGetPlatformInfo", Default::default(), || {
    calls("BinkGetPlatformInfo");
    0
})
}

#[unsafe(export_name = "BinkGoto")]
pub extern "win64" fn goto(handle: usize, frame: u32, _flags: i32) {
    base::guard("BinkGoto", Default::default(), || {
    calls("BinkGoto");
    with(handle, |m| m.player.goto(frame));
})
}

#[unsafe(export_name = "BinkNextFrame")]
pub extern "win64" fn next_frame(handle: usize) {
    base::guard("BinkNextFrame", Default::default(), || {
    calls("BinkNextFrame");
    with(handle, |m| m.player.next_frame());
})
}

#[unsafe(export_name = "BinkPause")]
pub extern "win64" fn pause(handle: usize, pause: i32) -> i32 {
    base::guard("BinkPause", Default::default(), || {
    calls("BinkPause");
    with(handle, |m| i32::from(m.player.pause(pause != 0))).unwrap_or(0)
})
}

#[unsafe(export_name = "BinkRegisterFrameBuffers")]
pub extern "win64" fn register_frame_buffers(handle: usize, buffers: *const c_void) {
    base::guard("BinkRegisterFrameBuffers", Default::default(), || {
    calls("BinkRegisterFrameBuffers");
    if buffers.is_null() {
        return;
    }
    // SAFETY: the description is the game's own, which it keeps until it closes the movie.
    with(handle, |m| unsafe { m.player.register(buffers as usize) });
})
}

#[unsafe(export_name = "BinkRequestStopAsyncThreadsMulti")]
pub extern "win64" fn request_stop_async_threads_multi(_count: u32) -> i32 {
    base::guard("BinkRequestStopAsyncThreadsMulti", Default::default(), || {
    calls("BinkRequestStopAsyncThreadsMulti");
    1
})
}

#[unsafe(export_name = "BinkSetMemory")]
pub extern "win64" fn set_memory(_alloc: *const c_void, _free: *const c_void) -> i32 {
    base::guard("BinkSetMemory", Default::default(), || {
    calls("BinkSetMemory");
    note_once(
        3,
        "Bink: BinkSetMemory's allocators are not used (the shim allocates its own handles)",
    );
    1
})
}

#[unsafe(export_name = "BinkSetOSFileCallbacks")]
pub extern "win64" fn set_os_file_callbacks(
    open: usize,
    read: usize,
    _seek: usize,
    close: usize,
) -> i32 {
    base::guard("BinkSetOSFileCallbacks", Default::default(), || {
    calls("BinkSetOSFileCallbacks");
    if let Ok(mut callbacks) = CALLBACKS.lock() {
        *callbacks =
            (open != 0 && read != 0 && close != 0).then_some(FileCallbacks { open, read, close });
    }
    1
})
}

#[unsafe(export_name = "BinkSetSoundSystem")]
pub extern "win64" fn set_sound_system(_open: *const c_void, _parameter: usize) -> i32 {
    base::guard("BinkSetSoundSystem", Default::default(), || {
    calls("BinkSetSoundSystem");
    note_once(
        2,
        "Bink: BinkSetSoundSystem's sound system (a BINKSND table) is not used; movie audio goes to the shared mixer",
    );
    1
})
}

#[unsafe(export_name = "BinkSetVolume")]
pub extern "win64" fn set_volume(handle: usize, track: u32, volume: i32) -> i32 {
    base::guard("BinkSetVolume", Default::default(), || {
    calls("BinkSetVolume");
    with(handle, |m| m.player.set_volume(track as usize, volume));
    1
})
}

#[unsafe(export_name = "BinkSetWillLoop")]
pub extern "win64" fn set_will_loop(handle: usize, on: i32) {
    base::guard("BinkSetWillLoop", Default::default(), || {
    calls("BinkSetWillLoop");
    with(handle, |m| m.player.set_will_loop(on != 0));
})
}

#[unsafe(export_name = "BinkShouldSkip")]
pub extern "win64" fn should_skip(handle: usize) -> i32 {
    base::guard("BinkShouldSkip", Default::default(), || {
    calls("BinkShouldSkip");
    with(handle, |m| i32::from(m.player.should_skip())).unwrap_or(0)
})
}

#[unsafe(export_name = "BinkStartAsyncThread")]
pub extern "win64" fn start_async_thread(_thread: i32, _parameter: *const c_void) -> i32 {
    base::guard("BinkStartAsyncThread", Default::default(), || {
    calls("BinkStartAsyncThread");
    1
})
}

#[unsafe(export_name = "BinkWait")]
pub extern "win64" fn wait(handle: usize) -> i32 {
    base::guard("BinkWait", Default::default(), || {
    calls("BinkWait");
    with(handle, |m| i32::from(m.player.wait())).unwrap_or(0)
})
}

#[unsafe(export_name = "BinkWaitStopAsyncThreadsMulti")]
pub extern "win64" fn wait_stop_async_threads_multi(_count: u32) -> i32 {
    base::guard("BinkWaitStopAsyncThreadsMulti", Default::default(), || {
    calls("BinkWaitStopAsyncThreadsMulti");
    1
})
}
