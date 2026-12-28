//! Desktop review GUI modules cleanly separating headless session state from eframe UI.
pub mod app;
pub mod args;
pub(crate) mod canvas;
pub mod icon;
pub mod logger;
pub(crate) mod numbering;
pub mod session;
pub mod theme;
pub mod update;
