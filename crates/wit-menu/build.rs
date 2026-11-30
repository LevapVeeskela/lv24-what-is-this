//! Reserved for future DLL resources.
//!
//! The registry fallback verb localizes via an MUI `STRINGTABLE` (ids 1001+)
//! and the top-level item can carry an icon (`WhatIsThis.Menu.dll,-101`) as
//! described in `menu-research.md` §5.1. When those `.rc` assets land, this
//! script compiles them with `windres`; today it only pins rebuild
//! conditions so the DLL relinks when the script itself changes.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
