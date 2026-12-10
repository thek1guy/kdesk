//! kDesk host as a library: the CLI (`kdesk-host`) and the Qt GUI both drive
//! the same server through [`server::run`].

pub mod adb;
pub mod audio;
pub mod capture;
pub mod config;
pub mod display;
pub mod eis;
pub mod gamepad;
pub mod portal;
pub mod server;
pub mod wifi;
