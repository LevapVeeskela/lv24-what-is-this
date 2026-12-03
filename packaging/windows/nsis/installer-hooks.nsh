; NSIS installer hooks for WhatIsThis (Tauri `bundle > windows > nsis > installerHooks`).
;
; Supported hook macros (Tauri 2): NSIS_HOOK_PREINSTALL / NSIS_HOOK_POSTINSTALL /
; NSIS_HOOK_PREUNINSTALL / NSIS_HOOK_POSTUNINSTALL. Only the three below are
; needed.
;
; Design notes:
; - The registry fallback (HKCU verbs + GuiPath/MenuDllPath values) is written
;   by the tested CLI path `what-is-this.exe menu install --no-top-level`,
;   not by raw NSIS registry writes. That command resolves the localized menu
;   title from the menu cache when present (concrete locale + all three title
;   sets) and falls back to English, exactly like the dev install in
;   `packaging/windows/msix/README.md`. No duplication, no NSIS JSON parsing.
;   The verb command it writes targets the windowed `wit-menu-open.exe`
;   launcher when the bundle has it (`"<launcher>" open --provider
;   wit-menu "%1"`; GUI subsystem, no console flash), otherwise the legacy
;   console CLI. Either way the sentinel provider marks a shell-menu
;   invocation so the shared coalescing engine merges the per-file Explorer
;   burst into one GUI launch.
; - The top-level sparse-MSIX registration is deliberately NOT done here: it
;   needs Developer Mode (dev `-Register`) or a signed package plus one UAC
;   prompt, so it stays an explicit first-run/wizard/Settings action
;   (`what-is-this menu install --dev`, or the Settings "Install menu" button
;   which calls `wit_shell::install` in-process).
; - Uninstall runs `menu uninstall` (package, then verbs, then managed cache)
;   in PREUNINSTALL while the CLI still exists; POSTUNINSTALL removes the same
;   HKCU keys natively so a half-removed install still uninstalls cleanly,
;   then deletes the bundled `msix\` payload recursively. A sparse package
;   registered with `-ExternalLocation "$INSTDIR"` makes AppX create
;   `msix\microsoft.system.package.metadata`, which survives Tauri's own
;   directory cleanup; removing the tree here (after the package is
;   deregistered) keeps no AppX residue behind. All uninstall steps are
;   best-effort: return codes are ignored.
; - Only core instructions (ExecWait/IntCmp/MessageBox) are used in the hook
;   bodies: the hooks are `!include`d before MUI2.nsh, so LogicLib (${If})
;   is not guaranteed to exist at insert time in every Tauri version.

!macro NSIS_HOOK_POSTINSTALL
  ; Per-user registry fallback via the tested CLI path (HKCU, no elevation).
  ExecWait '"$INSTDIR\what-is-this.exe" menu install --no-top-level' $0
  ; A non-zero exit means the Explorer menu entry is missing; keep the
  ; install valid but tell the user how to recover. `/SD IDOK` keeps silent
  ; installs non-interactive.
  IntCmp $0 0 wit_menu_install_ok wit_menu_install_warn wit_menu_install_warn
wit_menu_install_warn:
  MessageBox MB_ICONEXCLAMATION "The Explorer context menu could not be registered (what-is-this menu install exited with code $0).$\r$\nYou can retry later from the app: Settings, then Install menu." /SD IDOK
wit_menu_install_ok:
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ExecWait '"$INSTDIR\what-is-this.exe" menu uninstall'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\Classes\*\shell\LV24WhatIsThis"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\LV24WhatIsThis"
  DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\LV24WhatIsThis"
  DeleteRegValue HKCU "Software\LV24\WhatIsThis" "GuiPath"
  DeleteRegValue HKCU "Software\LV24\WhatIsThis" "MenuDllPath"
  ; The sparse package was deregistered by `menu uninstall` in PREUNINSTALL.
  ; AppX leaves `msix\microsoft.system.package.metadata` in the external
  ; location, and Tauri's directory cleanup runs before this hook, so remove
  ; the bundled manifest payload (and that metadata) explicitly.
  RMDir /r "$INSTDIR\msix"
!macroend
