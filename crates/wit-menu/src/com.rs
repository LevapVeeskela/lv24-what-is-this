//! Windows 11 `IExplorerCommand` COM server (`WhatIsThis.Menu.dll`).
//!
//! Real implementation on Windows; a constants-only stub elsewhere so the
//! workspace builds on Linux.
//!
//! The server exposes one [`IExplorerCommand`] class (see [`CLSID_MENU`])
//! through `DllGetClassObject`. The root command and its children are plain
//! in-memory snapshots of [`MenuTree`](crate::tree::MenuTree): title, state
//! and flags resolve without disk reads, and all real work (path
//! enumeration, request-file write, GUI spawn) happens in `Invoke`.
//!
//! Reliability rules for the Explorer UI path:
//!
//! - every COM entry point is wrapped in `catch_unwind`: a Rust panic must
//!   never unwind across the COM boundary;
//! - every out-param string is allocated with `SHStrDupW` (`CoTaskMemAlloc`
//!   compatible — Explorer frees it with `CoTaskMemFree`);
//! - `Invoke` returns `S_OK` on every expected outcome, even when the GUI
//!   cannot start (the failure surfaces in a message box, never as Explorer
//!   UI); only an internal panic maps to `E_FAIL`, because a Rust unwind must
//!   never cross the COM boundary.

#![cfg_attr(windows, allow(unsafe_code))]
// SAFETY (Windows): this module is the COM FFI boundary, which is
// inherently unsafe: raw `PWSTR` out-params allocated with `SHStrDupW` for
// Explorer to free, `CoTaskMemFree` of shell-allocated display names, raw
// vtable exports (`DllMain`, `DllGetClassObject`, `DllCanUnloadNow`), and a
// registry read into a caller-owned buffer. No other module in this crate
// uses `unsafe`; the workspace `deny` stays in force everywhere else.

/// Class id of the menu command (the 3rd `com:Class/@Id` and
/// `desktop5:Verb/@Clsid` place in `AppxManifest.xml`).
pub const CLSID_MENU_STR: &str = "6F1E9C2A-4B3D-4E7A-9C51-8A2B0D3E4F02";
/// Surrogate AppId (`com:SurrogateServer/@AppId` in `AppxManifest.xml`).
pub const APPID_SURROGATE_STR: &str = "6F1E9C2A-4B3D-4E7A-9C51-8A2B0D3E4F01";

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Foundation::{
        CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOTIMPL, E_POINTER, FALSE,
        S_FALSE, S_OK, TRUE,
    };
    use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl};
    use windows::Win32::UI::Shell::{
        ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECF_SEPARATORBEFORE, ECS_DISABLED, ECS_ENABLED,
        ECS_HIDDEN, IEnumExplorerCommand, IEnumExplorerCommand_Impl, IExplorerCommand,
        IExplorerCommand_Impl, IShellItemArray, SHStrDupW, SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW};
    use windows::core::{
        BOOL, Error, GUID, HRESULT, HSTRING, IUnknown, Interface, Ref, Result, implement,
    };

    use wit_contract::request::{LaunchRequest, REQUEST_VERSION};

    use crate::cache;
    use crate::spawn;
    use crate::tree::{MenuTree, NodeKind, NodeState, RootAction};

    /// Class id of the menu command (matches `CLSID_MENU_STR`).
    pub const CLSID_MENU: GUID = GUID::from_values(
        0x6F1E_9C2A,
        0x4B3D,
        0x4E7A,
        [0x9C, 0x51, 0x8A, 0x2B, 0x0D, 0x3E, 0x4F, 0x02],
    );
    /// Surrogate AppId (matches `APPID_SURROGATE_STR`).
    pub const APPID_SURROGATE: GUID = GUID::from_values(
        0x6F1E_9C2A,
        0x4B3D,
        0x4E7A,
        [0x9C, 0x51, 0x8A, 0x2B, 0x0D, 0x3E, 0x4F, 0x01],
    );

    /// Live COM objects plus server locks; `DllCanUnloadNow` reads these.
    static OBJECT_COUNT: AtomicU32 = AtomicU32::new(0);
    static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

    /// What activating a command does.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum CommandKind {
        Provider { id: String },
        Settings,
        Setup,
    }

    impl From<&NodeKind> for CommandKind {
        fn from(kind: &NodeKind) -> Self {
            match kind {
                NodeKind::Provider { id } => Self::Provider { id: id.clone() },
                NodeKind::Settings => Self::Settings,
                NodeKind::Setup => Self::Setup,
            }
        }
    }

    /// One submenu child snapshot.
    #[derive(Debug, Clone)]
    struct ChildDef {
        title: String,
        kind: CommandKind,
        state: NodeState,
        separator_before: bool,
    }

    /// One `IExplorerCommand`: the root or a leaf child.
    #[implement(IExplorerCommand)]
    struct MenuCommand {
        title: String,
        kind: CommandKind,
        state: NodeState,
        has_subcommands: bool,
        separator_before: bool,
        children: Vec<ChildDef>,
    }

    impl MenuCommand {
        fn new(
            title: String,
            kind: CommandKind,
            state: NodeState,
            has_subcommands: bool,
            separator_before: bool,
            children: Vec<ChildDef>,
        ) -> Self {
            OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
            Self {
                title,
                kind,
                state,
                has_subcommands,
                separator_before,
                children,
            }
        }

        fn from_tree(tree: &MenuTree) -> Self {
            let mut children: Vec<ChildDef> = tree
                .children()
                .iter()
                .map(|node| ChildDef {
                    title: node.title.clone(),
                    kind: CommandKind::from(&node.kind),
                    state: node.state,
                    separator_before: false,
                })
                .collect();
            // Visual separator between the provider entries and Settings.
            let has_leading_entries = children.len() > 1;
            if let Some(last) = children.last_mut()
                && matches!(last.kind, CommandKind::Settings)
                && has_leading_entries
            {
                last.separator_before = true;
            }
            let kind = match tree.root_action() {
                RootAction::InvokeProvider { id } => CommandKind::Provider { id: id.clone() },
                // The root is never invoked with `Submenu`; `Setup` is an
                // inert placeholder for that case.
                RootAction::InvokeSetup | RootAction::Submenu => CommandKind::Setup,
            };
            Self::new(
                tree.root_title().to_string(),
                kind,
                tree.root_state(),
                !children.is_empty(),
                false,
                children,
            )
        }

        fn root_from_cache() -> Self {
            Self::from_tree(&cache::load())
        }

        fn flags(&self) -> u32 {
            let mut flags = if self.has_subcommands {
                ECF_HASSUBCOMMANDS.0 as u32
            } else {
                ECF_DEFAULT.0 as u32
            };
            if self.separator_before {
                flags |= ECF_SEPARATORBEFORE.0 as u32;
            }
            flags
        }
    }

    impl Drop for MenuCommand {
        fn drop(&mut self) {
            OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
    }

    impl IExplorerCommand_Impl for MenuCommand_Impl {
        fn GetTitle(&self, _items: Ref<IShellItemArray>) -> Result<windows::core::PWSTR> {
            let title = self.title.clone();
            match catch_unwind(AssertUnwindSafe(|| unsafe {
                SHStrDupW(&HSTRING::from(title))
            })) {
                Ok(result) => result,
                Err(_) => Err(Error::from(E_FAIL)),
            }
        }

        fn GetIcon(&self, _items: Ref<IShellItemArray>) -> Result<windows::core::PWSTR> {
            // Optional: no icon resource is embedded yet (`build.rs`
            // reserves the slot for `WhatIsThis.Menu.dll,-101`).
            Err(Error::from(E_NOTIMPL))
        }

        fn GetToolTip(&self, _items: Ref<IShellItemArray>) -> Result<windows::core::PWSTR> {
            Err(Error::from(E_NOTIMPL))
        }

        fn GetCanonicalName(&self) -> Result<GUID> {
            Ok(CLSID_MENU)
        }

        fn GetState(&self, _items: Ref<IShellItemArray>, _slow: BOOL) -> Result<u32> {
            // The tree is memoized in memory (single-digit milliseconds),
            // so `_slow` never matters here.
            Ok(match self.state {
                NodeState::Enabled => ECS_ENABLED.0 as u32,
                NodeState::Disabled => ECS_DISABLED.0 as u32,
                NodeState::Hidden => ECS_HIDDEN.0 as u32,
            })
        }

        fn Invoke(&self, items: Ref<IShellItemArray>, _bind: Ref<IBindCtx>) -> Result<()> {
            let kind = self.kind.clone();
            let title = self.title.clone();
            let selected = items.as_ref().cloned();
            match catch_unwind(AssertUnwindSafe(|| {
                invoke_command(&kind, &title, selected.as_ref())
            })) {
                Ok(result) => result,
                Err(_) => Err(Error::from(E_FAIL)),
            }
        }

        fn GetFlags(&self) -> Result<u32> {
            Ok(self.flags())
        }

        fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
            if self.children.is_empty() {
                return Err(Error::from(E_NOTIMPL));
            }
            let items: Vec<IExplorerCommand> = self
                .children
                .iter()
                .map(|child| {
                    let command: IExplorerCommand = MenuCommand::new(
                        child.title.clone(),
                        child.kind.clone(),
                        child.state,
                        false,
                        child.separator_before,
                        Vec::new(),
                    )
                    .into();
                    command
                })
                .collect();
            let enumerator: IEnumExplorerCommand = MenuEnumerator::new(items).into();
            Ok(enumerator)
        }
    }

    fn invoke_command(
        kind: &CommandKind,
        title: &str,
        items: Option<&IShellItemArray>,
    ) -> Result<()> {
        let request = match kind {
            CommandKind::Provider { id } => {
                let paths = selection_paths(items);
                if paths.is_empty() {
                    // Nothing selected: Explorer invoked a provider with no
                    // target. Stay silent and succeed.
                    return Ok(());
                }
                LaunchRequest {
                    version: REQUEST_VERSION,
                    provider: Some(id.clone()),
                    paths,
                    settings: false,
                    setup: false,
                }
            }
            CommandKind::Settings => LaunchRequest {
                version: REQUEST_VERSION,
                provider: None,
                paths: Vec::new(),
                settings: true,
                setup: false,
            },
            CommandKind::Setup => LaunchRequest {
                version: REQUEST_VERSION,
                provider: None,
                paths: Vec::new(),
                settings: false,
                setup: true,
            },
        };
        if let Err(error) = spawn::launch(&request) {
            // Never fail Explorer UI: report the problem and succeed.
            show_warning(title, &error.to_string());
        }
        Ok(())
    }

    /// Filesystem paths of the current selection (`SIGDN_FILESYSPATH`).
    fn selection_paths(items: Option<&IShellItemArray>) -> Vec<PathBuf> {
        let Some(items) = items else {
            return Vec::new();
        };
        let count = unsafe { items.GetCount().unwrap_or(0) };
        let mut paths = Vec::new();
        for index in 0..count.min(1000) {
            let Ok(item) = (unsafe { items.GetItemAt(index) }) else {
                continue;
            };
            let name = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) };
            let Ok(name) = name else { continue };
            if let Some(path) = pwstr_to_pathbuf(name)
                && path.is_absolute()
            {
                paths.push(path);
            }
        }
        paths
    }

    /// Convert a shell-allocated `PWSTR` to a path and free it.
    fn pwstr_to_pathbuf(name: windows::core::PWSTR) -> Option<PathBuf> {
        if name.is_null() {
            return None;
        }
        let text = unsafe {
            let mut len = 0usize;
            while *name.0.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(name.0, len);
            let text = String::from_utf16_lossy(slice);
            CoTaskMemFree(Some(name.0.cast::<c_void>()));
            text
        };
        if text.is_empty() {
            None
        } else {
            Some(PathBuf::from(text))
        }
    }

    /// Best-effort warning; failures are swallowed so `Invoke` stays `S_OK`.
    fn show_warning(caption: &str, message: &str) {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(message),
                &HSTRING::from(caption),
                MB_OK | MB_ICONWARNING,
            )
        }));
    }

    /// Snapshot enumerator over one command's children.
    #[implement(IEnumExplorerCommand)]
    struct MenuEnumerator {
        items: Vec<IExplorerCommand>,
        cursor: Mutex<usize>,
    }

    impl MenuEnumerator {
        fn new(items: Vec<IExplorerCommand>) -> Self {
            Self::with_cursor(items, 0)
        }

        fn with_cursor(items: Vec<IExplorerCommand>, cursor: usize) -> Self {
            OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
            Self {
                items,
                cursor: Mutex::new(cursor),
            }
        }

        fn next_inner(
            &self,
            count: u32,
            out: *mut Option<IExplorerCommand>,
            fetched: *mut u32,
        ) -> HRESULT {
            // Enum contract: a zero-count call fetches nothing, writes 0 to
            // `*fetched` and succeeds even with a null output array.
            if count == 0 {
                if !fetched.is_null() {
                    unsafe {
                        *fetched = 0;
                    }
                }
                return S_OK;
            }
            if out.is_null() {
                return E_POINTER;
            }
            let Ok(mut cursor) = self.cursor.lock() else {
                return E_FAIL;
            };
            let mut done = 0u32;
            while done < count {
                let Some(item) = self.items.get(*cursor) else {
                    break;
                };
                unsafe {
                    // Each out-param carries its own reference.
                    out.add(done as usize).write(Some(item.clone()));
                }
                *cursor += 1;
                done += 1;
            }
            if !fetched.is_null() {
                unsafe {
                    *fetched = done;
                }
            }
            if done == count { S_OK } else { S_FALSE }
        }

        /// Advance the cursor by at most `count` remaining items. `S_FALSE`
        /// when the enumerator ended before the requested count (the COM
        /// enumerator contract), never a silent no-op.
        fn skip_inner(&self, count: u32) -> Result<()> {
            if count == 0 {
                return Ok(());
            }
            let Ok(mut cursor) = self.cursor.lock() else {
                return Err(Error::from(E_FAIL));
            };
            let remaining = self.items.len().saturating_sub(*cursor);
            let skipped = (count as usize).min(remaining);
            *cursor += skipped;
            if skipped == count as usize {
                Ok(())
            } else {
                Err(Error::from(S_FALSE))
            }
        }

        /// Snapshot clone: the item list is immutable, only the cursor is
        /// copied, so the clone is independent of the original.
        fn clone_inner(&self) -> Result<IEnumExplorerCommand> {
            let cursor = *self.cursor.lock().map_err(|_| Error::from(E_FAIL))?;
            Ok(MenuEnumerator::with_cursor(self.items.clone(), cursor).into())
        }
    }

    impl Drop for MenuEnumerator {
        fn drop(&mut self) {
            OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
    }

    impl IEnumExplorerCommand_Impl for MenuEnumerator_Impl {
        fn Next(
            &self,
            count: u32,
            out: *mut Option<IExplorerCommand>,
            fetched: *mut u32,
        ) -> HRESULT {
            match catch_unwind(AssertUnwindSafe(|| self.next_inner(count, out, fetched))) {
                Ok(status) => status,
                Err(_) => E_FAIL,
            }
        }

        fn Skip(&self, count: u32) -> Result<()> {
            match catch_unwind(AssertUnwindSafe(|| self.skip_inner(count))) {
                Ok(result) => result,
                Err(_) => Err(Error::from(E_FAIL)),
            }
        }

        fn Reset(&self) -> Result<()> {
            match catch_unwind(AssertUnwindSafe(|| {
                if let Ok(mut cursor) = self.cursor.lock() {
                    *cursor = 0;
                }
                Ok(())
            })) {
                Ok(result) => result,
                Err(_) => Err(Error::from(E_FAIL)),
            }
        }

        fn Clone(&self) -> Result<IEnumExplorerCommand> {
            match catch_unwind(AssertUnwindSafe(|| self.clone_inner())) {
                Ok(result) => result,
                Err(_) => Err(Error::from(E_FAIL)),
            }
        }
    }

    /// Class factory for [`CLSID_MENU`]; served from `DllGetClassObject`.
    #[implement(IClassFactory)]
    struct MenuClassFactory;

    impl MenuClassFactory {
        fn new() -> Self {
            OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
            Self
        }
    }

    impl Drop for MenuClassFactory {
        fn drop(&mut self) {
            OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
    }

    impl IClassFactory_Impl for MenuClassFactory_Impl {
        fn CreateInstance(
            &self,
            outer: Ref<IUnknown>,
            id: *const GUID,
            out: *mut *mut c_void,
        ) -> Result<()> {
            let result = catch_unwind(AssertUnwindSafe(|| {
                if !outer.is_null() {
                    // No aggregation.
                    return Err(Error::from(CLASS_E_NOAGGREGATION));
                }
                if id.is_null() || out.is_null() {
                    return Err(Error::from(E_POINTER));
                }
                let command: IExplorerCommand = MenuCommand::root_from_cache().into();
                unsafe { command.query(id, out).ok() }
            }));
            match result {
                Ok(result) => result,
                Err(_) => Err(Error::from(E_FAIL)),
            }
        }

        fn LockServer(&self, lock: BOOL) -> Result<()> {
            if lock != FALSE {
                SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
            } else {
                // Unbalanced unlock calls must not wrap the counter: a
                // wrapped value would keep `DllCanUnloadNow` at S_FALSE
                // forever and pin the surrogate.
                let _ = SERVER_LOCKS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |locks| {
                    Some(locks.saturating_sub(1))
                });
            }
            Ok(())
        }
    }

    /// Entry point: do nothing but return `TRUE` (no `LoadLibrary`, no COM
    /// init under the loader lock).
    #[unsafe(no_mangle)]
    pub extern "system" fn DllMain(
        _module: *mut c_void,
        _reason: u32,
        _reserved: *mut c_void,
    ) -> BOOL {
        TRUE
    }

    /// Serve the class factory for [`CLSID_MENU`].
    #[unsafe(no_mangle)]
    pub extern "system" fn DllGetClassObject(
        class: *const GUID,
        id: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        match catch_unwind(AssertUnwindSafe(|| {
            if class.is_null() || id.is_null() || out.is_null() {
                return E_POINTER;
            }
            if unsafe { *class } != CLSID_MENU {
                return CLASS_E_CLASSNOTAVAILABLE;
            }
            let factory: IClassFactory = MenuClassFactory::new().into();
            unsafe { factory.query(id, out) }
        })) {
            Ok(status) => status,
            Err(_) => E_FAIL,
        }
    }

    /// Unloadable once every command, enumerator and factory is released and
    /// no server lock is held.
    #[unsafe(no_mangle)]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        if OBJECT_COUNT.load(Ordering::Relaxed) == 0 && SERVER_LOCKS.load(Ordering::Relaxed) == 0 {
            S_OK
        } else {
            S_FALSE
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn command(title: &str) -> IExplorerCommand {
            MenuCommand::new(
                title.to_string(),
                CommandKind::Settings,
                NodeState::Enabled,
                false,
                false,
                Vec::new(),
            )
            .into()
        }

        #[test]
        fn next_with_zero_count_fetches_nothing_and_writes_zero() {
            let enumerator = MenuEnumerator::new(vec![command("a")]);
            let mut fetched = 99u32;
            let status = enumerator.next_inner(0, std::ptr::null_mut(), &mut fetched);
            assert_eq!(status, S_OK);
            assert_eq!(fetched, 0);
        }

        #[test]
        fn skip_advances_and_reports_an_early_end() {
            let enumerator = MenuEnumerator::new(vec![command("a"), command("b")]);
            enumerator.skip_inner(1).expect("skip one");
            assert_eq!(*enumerator.cursor.lock().expect("cursor"), 1);
            let err = enumerator.skip_inner(5).expect_err("early end");
            assert_eq!(err.code(), S_FALSE);
            assert_eq!(*enumerator.cursor.lock().expect("cursor"), 2);
            enumerator.skip_inner(0).expect("zero skip is a no-op");
            assert_eq!(*enumerator.cursor.lock().expect("cursor"), 2);
        }

        #[test]
        fn clone_copies_the_cursor_snapshot() {
            let enumerator = MenuEnumerator::new(vec![command("a"), command("b")]);
            enumerator.skip_inner(1).expect("skip one");
            let cloned: IEnumExplorerCommand = enumerator.clone_inner().expect("clone");
            let mut out: [Option<IExplorerCommand>; 1] = [None];
            let mut fetched = 0u32;
            let status = unsafe { cloned.Next(&mut out, Some(&mut fetched)) };
            assert_eq!(status, S_OK);
            assert_eq!(fetched, 1);
            let title =
                unsafe { out[0].as_ref().expect("item").GetTitle(None) }.expect("title out-param");
            assert_eq!(
                pwstr_to_pathbuf(title),
                Some(PathBuf::from("b")),
                "the clone continues from the copied cursor"
            );
        }

        #[test]
        fn lock_server_saturates_instead_of_wrapping() {
            let factory: IClassFactory = MenuClassFactory::new().into();
            // Normalize any pre-existing count, then check that extra
            // unlocks cannot wrap the u32 and pin the surrogate.
            for _ in 0..3 {
                unsafe { factory.LockServer(false) }.expect("unlock");
            }
            assert_eq!(SERVER_LOCKS.load(Ordering::Relaxed), 0);
            unsafe { factory.LockServer(true) }.expect("lock");
            unsafe { factory.LockServer(true) }.expect("lock");
            assert_eq!(SERVER_LOCKS.load(Ordering::Relaxed), 2);
            for _ in 0..4 {
                unsafe { factory.LockServer(false) }.expect("unlock");
            }
            assert_eq!(
                SERVER_LOCKS.load(Ordering::Relaxed),
                0,
                "saturating decrement, no wrap"
            );
        }
    }
}

#[cfg(windows)]
pub use sys::{APPID_SURROGATE, CLSID_MENU};
