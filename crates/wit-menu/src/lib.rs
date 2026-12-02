//! Windows 11 top-level Explorer context-menu DLL (`WhatIsThis.Menu.dll`).
//!
//! The DLL serves a one-level [`IExplorerCommand`] tree built from the
//! secret-free `menu-cache.json`: a root item plus one child per configured
//! provider and an optional Settings entry. Activating an entry writes a v1
//! launch-request file and spawns the GUI detached. The DLL never touches
//! the network, the config, the keychain or file contents.
//!
//! The pure command tree ([`tree`]), the mtime-aware cache reader
//! ([`cache`]), the GUI discovery/launch helpers ([`spawn`]) and the shared
//! registry-fallback coalescing engine ([`menu_launch`]) compile everywhere
//! so the workspace builds on Linux; the COM server ([`com`]) ships its real
//! implementation on Windows and a constants-only stub elsewhere.
//!
//! The `wit-menu-open` binary target in this crate is the windowed
//! (GUI-subsystem) target of the registry fallback verb: it uses
//! [`menu_launch`] to merge Explorer's per-file burst and [`spawn`] to start
//! the GUI without a console window.
//!
//! [`IExplorerCommand`]: https://learn.microsoft.com/windows/win32/shell/iexplorercommand

pub mod cache;
pub mod com;
pub mod menu_launch;
pub mod spawn;
pub mod tree;
