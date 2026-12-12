//! Encore's parts that aren't its screen: Soloist's WebSocket API, the
//! manager that downloads and runs Soloist, the bridge's sound into Matte's
//! audio stream, and the phone's setup page.

pub mod audio;
pub mod catalog;
pub mod episodes;
pub mod error;
pub mod http;
pub mod manager;
pub mod oauth;
pub mod pair;
pub mod soloist;
pub mod spotify;
pub mod ws;
