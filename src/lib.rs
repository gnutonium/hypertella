#![doc = include_str!("../LIBRARY.md")]

pub mod catalog;
mod client;
pub mod config;
pub mod downloads;
mod events;
mod files;
mod memory;
pub mod node;
mod overlay;
pub mod policy;
pub mod qrp;
mod results;
pub mod routing;
mod session;
pub mod transfer;
pub mod transport;
pub mod wire;

pub use anyhow::Result;
pub use client::{Client, PeerInfo, Request, SearchInfo, Status};
pub use config::{Config, Mode, Profile};
pub use downloads::{Hit, Job};
pub use events::Event;
pub use results::ResultGroup;
pub use transport::Key;
pub use wire::Offer;
