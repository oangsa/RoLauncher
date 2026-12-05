pub mod api;
pub mod bootstrapper;
pub mod capture;
pub mod customization;
#[cfg(any(windows, target_os = "linux"))]
pub mod desktop;
mod diagnostics;
pub mod discord;
pub mod discord_bot;
pub mod engine;
pub mod fastflags;
#[cfg(windows)]
pub mod login;
#[cfg(target_os = "linux")]
#[path = "login_linux.rs"]
pub mod login;
pub mod logs;
pub mod model;
pub mod platform;
pub mod resources;
pub mod roblox;
pub mod roblox_install;
pub mod store;
#[cfg(windows)]
pub mod ui;
#[cfg(target_os = "linux")]
#[path = "ui_linux.rs"]
pub mod ui;
pub mod updates;
