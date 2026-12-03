//! Shared secret-free contracts for the desktop shell.
//!
//! `menu` owns the `menu-cache.json` schema read by the Windows shell menu.
//! `request` owns the v1 launch-request file contract used to hand a menu
//! invocation over to the GUI. Neither module touches the network, the
//! config or the keychain, and no secrets ever enter these types.

pub mod menu;
pub mod request;
pub mod safe_file;
