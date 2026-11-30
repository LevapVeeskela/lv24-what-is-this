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
; - The top-level sparse-MSIX registration is deliberately NOT done here: it
;   needs Developer Mode (dev `-Register`) or a signed package plus one UAC
;   prompt, so it stays an explicit first-run/wizard/Settings action
;   (`what-is-this menu install --dev`, or the Settings "Install menu" button
;   which calls `wit_shell::install` in-process).
; - Uninstall runs `menu uninstall` (package, then verbs, then managed cache)
;   in PREUNINSTALL while the CLI still exists; POSTUNINSTALL removes the same
;   HKCU keys natively so a half-removed install still uninstalls cleanly.
;   All uninstall steps are best-effort: return codes are ignored.

!macro NSIS_HOOK_POSTINSTALL
  ExecWait '"$INSTDIR\what-is-this.exe" menu install --no-top-level'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ExecWait '"$INSTDIR\what-is-this.exe" menu uninstall'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\Classes\*\shell\LV24WhatIsThis"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\LV24WhatIsThis"
  DeleteRegValue HKCU "Software\LV24\WhatIsThis" "GuiPath"
  DeleteRegValue HKCU "Software\LV24\WhatIsThis" "MenuDllPath"
!macroend
