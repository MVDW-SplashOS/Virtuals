//! SplashOS Virtuals (see README.md).

pub mod catalog;
pub mod disk;
pub mod display;
pub mod download;
pub mod firmware;
pub mod gui;
pub mod host;
pub mod keys;
pub mod model;
pub mod qemu;
pub mod qmp;
pub mod remote;
pub mod run;
pub mod sound;
pub mod spice;
pub mod store;
pub mod vnc;
pub use splash_ui as ui;

pub const APP_ID: &str = "com.splashos.Virtuals";
