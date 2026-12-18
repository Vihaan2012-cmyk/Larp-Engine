//! DirectStorage (`XCRDAPI.dll`): the game's streaming reads. Each queue runs its requests in order on a thread
//! of its own: the source (a file, memory or physical pages) is read, inflated (zlib) and BCPack-decoded when
//! the request asks, and written to its destination (memory or physical pages, `memory::resolve`). Statuses,
//! fence signals and events queued after a request are set once everything before them is done.

pub mod factory;
pub mod file;
pub mod queue;
pub mod request;
pub mod status;
