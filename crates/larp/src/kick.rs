//! The movie decoder threads only work when kicked (`fn_206d290`), and the game kicks them from a render phase that
//! is built at session start, long after the boot's intro movie opens; until then a movie stays on its first frame.
//! A thread of ours kicks them once a frame (30 Hz) whenever the movie system is up; a kick the game makes as well
//! only lets the decoders look once more. The same thread asks loaded movies to play (see `request_play`).

use std::time::Duration;

use base::{log, place};

const KICK: usize = 0x206D290;
const MOVIES_UP: usize = 0x91874B2;
const SLOTS: usize = 0x9165B98;
const SLOT_COUNT: usize = 0x9187418;
const SLOT_SIZE: usize = 0x940;
const PLAY_REQUESTED: u32 = 1 << 30;
const PLAYING: u32 = 1 << 29;
const READY: u8 = 9;

pub fn install() {
    if std::env::var("LARP_MOVIE_KICK").is_ok_and(|v| v == "0") {
        return;
    }
    let _ = std::thread::Builder::new().name("larp movie kick".into()).spawn(|| {
        let game = place::game();
        // SAFETY: the game's kick, which takes its own lock and no arguments.
        let kick: extern "system" fn() = unsafe { std::mem::transmute(game + KICK) };
        let mut kicked = false;
        let autoplay = !std::env::var("LARP_MOVIE_AUTOPLAY").is_ok_and(|v| v == "0");
        let mut asked = std::collections::HashSet::new();
        loop {
            std::thread::sleep(Duration::from_millis(33));
            // SAFETY: a byte of the game's own data.
            if unsafe { ((game + MOVIES_UP) as *const u8).read_volatile() } != 1 {
                continue;
            }
            if !kicked {
                kicked = true;
                log::line("movies: decoder threads kicked once a frame");
            }
            base::error::kept(|| kick());
            if autoplay {
                base::error::kept(|| request_play(game, &mut asked));
            }
        }
    });
}

/// Stands in for the play request nothing sends during boot (`LARP_MOVIE_AUTOPLAY=0` turns it off): each movie that
/// is loaded and waiting (state 9) and was never asked to play is asked once, as the game's request would.
fn request_play(game: usize, asked: &mut std::collections::HashSet<usize>) {
    // SAFETY: the game's movie slot table, read and flagged as its own per-frame update does.
    unsafe {
        let count = ((game + SLOT_COUNT) as *const i32).read_volatile().clamp(0, 64) as usize;
        for k in 0..count {
            let slot = game + SLOTS + k * SLOT_SIZE;
            let movie = ((slot + 8) as *const *const u8).read_volatile();
            if movie.is_null() || movie.add(0x1C4).read_volatile() != READY {
                continue;
            }
            let flags = &*((slot + 0x298) as *const std::sync::atomic::AtomicU32);
            let now = flags.load(std::sync::atomic::Ordering::Relaxed);
            if now & (PLAY_REQUESTED | PLAYING) == 0 && asked.insert(movie as usize) {
                flags.fetch_or(PLAY_REQUESTED, std::sync::atomic::Ordering::Relaxed);
                log::line(&format!("movies: slot {k} asked to play"));
            }
        }
    }
}
