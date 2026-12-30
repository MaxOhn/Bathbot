#[macro_use]
extern crate eyre;

#[macro_use]
extern crate tracing;

mod client;
mod discord;
mod error;
mod github;
mod lazerboard;
mod metrics;
mod miss_analyzer;
mod multipart;
mod ordr;
mod osekai;
mod osu;
mod osustats;
mod osutrack;
mod relax;
mod respektive;
mod site;
mod snipe;
mod twitch;

use self::site::{Ratelimiters, Site};
pub use self::{client::Client, error::ClientError, lazerboard::LazerboardTopCounts};

const MY_USER_AGENT: &str = env!("CARGO_PKG_NAME");
