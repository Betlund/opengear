//! OpenGear — an open-source Linux configurator and driver for the
//! Endgame Gear OP1 8k v2 gaming mouse.
//!
//! The crate is split into:
//! * [`protocol`] — pure wire protocol codecs (no I/O),
//! * [`device`] — hidraw discovery/transport plus a hardware-free simulator,
//! * [`profiles`] / [`settings`] — persistent multi-profile store and app settings,
//! * [`firmware`] — firmware update support (opt-in feature),
//! * [`ui`] — GTK4/libadwaita user interface,
//! * [`app`] — application wiring and async device worker.

// Tests intentionally build configurations field by field; that is clearer than
// a wall of struct-update syntax and keeps each test focused on one setting.
#![allow(clippy::field_reassign_with_default)]

pub mod app;
pub mod app_update;
pub mod device;
pub mod firmware;
pub mod i18n;
pub mod profiles;
pub mod protocol;
pub mod settings;
pub mod ui;
