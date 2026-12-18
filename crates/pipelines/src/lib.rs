//! The game's pipelines, built before play: the recorded list, its programs compiled by our compiler, and a
//! pack of the programs and of what the driver made of each pipeline, so a later start loads them instead of
//! compiling.

pub mod desc;
pub mod driver;
pub mod list;
pub mod load;
pub mod pack;
pub mod programs;
pub mod rect;
