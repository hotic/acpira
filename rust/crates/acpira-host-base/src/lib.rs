//! Host-side OS, locking, localization and utility primitives shared by the engine, gateway and desktop shell.

pub mod data_dir;
pub mod file_lock;
pub mod i18n;
pub mod json_file;
pub mod keyring;
pub mod limits;
pub mod log;
pub mod origin;
pub mod paths;
pub mod private_dir;
pub mod util;
pub mod vault;
