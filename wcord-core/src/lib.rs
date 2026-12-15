//! wcord-core: Discord protocol, caches and configuration.
//!
//! No UI and no yhandi dependency, so it can be tested (and reused) on its own.

pub mod config;
pub mod devices;
pub mod discord;
pub mod network;
mod pulse;
pub mod pipewire;
pub mod player;
pub mod portal;
pub mod sounds;
pub mod rtp_video;
pub mod video_rx;
pub mod video_tx;
pub mod video;
pub mod state;
pub mod update;

pub use config::Config;
pub use network::{NetMsg, Network, Waker};
pub use state::{ClientState, Connection, MemberRow, SidebarRow};
