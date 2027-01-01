#![doc = include_str!("../LIBRARY.md")]

pub mod catalog;
mod client;
pub mod config;
pub mod direct;
pub mod downloads;
mod events;
mod files;
mod latest;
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
mod uploads;
pub mod wire;

pub use anyhow::Result;
pub use client::{Client, DownloadInfo, PeerInfo, Request, SearchInfo, Status};
pub use config::{Config, Mode, Profile};
pub use direct::{DirectListener, DirectRequest, IncomingDirect};
pub use downloads::{Hit, Job};
pub use events::Event;
pub use latest::Latest;
pub use results::ResultGroup;
pub use transport::Key;
pub use uploads::{Upload, UploadState};
pub use wire::{Offer, PeerError, Software};
