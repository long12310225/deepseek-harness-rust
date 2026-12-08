; Per-user registration and uninstall cleanup for the Windows installer.
;
; Oracle: `apps/desktop/scripts/installer.nsh`, `apps/desktop/installer/uninstall.nsh`,
; `apps/desktop/src/main.ts` (`setAsDefaultProtocolClient('dsh')`) and
; `apps/desktop/scripts/uninstall-registration.ps1`.
;
; The oracle registers `dsh:` from the packaged application and removes the key
; on uninstall only while `shell\open\command` still names its own executable
; and `%1` (the PowerShell helper compares the value byte for byte). A
; registration that another installation owns survives, so uninstalling one
; copy never breaks the deep link of the copy that remains. This hook keeps
; that rule: the same four values Electron writes, the same owned-only delete.
;
; The installer is per-user (`tauri.windows.conf.json` -> `nsis.installMode`),
; so every write is HKCU. A per-machine MSI cannot use these hooks; it also
; cannot write HKCU from its deferred custom actions, which is one reason the
; MSI target is documented as secondary in docs/install.md.

!ifndef DSH_PROTOCOL_KEY
  !define DSH_PROTOCOL_KEY "Software\Classes\dsh"
!endif
!ifndef DSH_OWNER_KEY
  !define DSH_OWNER_KEY "Software\DeepSeekHarness\Desktop"
!endif
; Must equal `mainBinaryName` + ".exe" from tauri.conf.json.
; scripts/verify-release.sh fails when these drift.
!ifndef DSH_BINARY_NAME
  !define DSH_BINARY_NAME "deepseek-harness.exe"
!endif
!ifndef DSH_PROTOCOL_LABEL
  !define DSH_PROTOCOL_LABEL "URL:DeepSeek Harness Protocol"
!endif

; The Tauri NSIS template defines the finish page's "Run ..." action. MUI2
; renders that checkbox unchecked unless this define is present; check it by
; default so finishing the installer launches the application.
!ifndef MUI_FINISHPAGE_RUN_TEXT
  !define MUI_FINISHPAGE_RUN_TEXT "Launch DeepSeek Harness"
!endif
!ifndef MUI_FINISHPAGE_RUN_CHECKED
  !define MUI_FINISHPAGE_RUN_CHECKED
!endif

!macro NSIS_HOOK_PREINSTALL
  ; Installation needs no pre-copy work. The hook exists so every hook name the
  ; bundler may insert is defined, in both the installer and uninstaller build.
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Written after the files land so $INSTDIR is final; the application also
  ; registers itself on first launch, and both writes are idempotent.
  WriteRegStr HKCU "${DSH_PROTOCOL_KEY}" "" "${DSH_PROTOCOL_LABEL}"
  WriteRegStr HKCU "${DSH_PROTOCOL_KEY}" "URL Protocol" ""
  WriteRegStr HKCU "${DSH_PROTOCOL_KEY}\DefaultIcon" "" "$INSTDIR\${DSH_BINARY_NAME},0"
  WriteRegStr HKCU "${DSH_PROTOCOL_KEY}\shell\open\command" "" '"$INSTDIR\${DSH_BINARY_NAME}" "%1"'
  ; Ownership marker: names the installation that owns the registration above.
  WriteRegStr HKCU "${DSH_OWNER_KEY}" "InstallLocation" "$INSTDIR"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; $0 and $1 belong to the generated uninstaller script; save them across the
  ; comparison so this hook cannot disturb the caller's own registry work.
  Push $0
  Push $1
  ReadRegStr $0 HKCU "${DSH_PROTOCOL_KEY}\shell\open\command" ""
  StrCpy $1 '"$INSTDIR\${DSH_BINARY_NAME}" "%1"'
  StrCmp $0 $1 dsh_uninstall_remove
    DetailPrint "DeepSeek Harness: kept the dsh: registration, which names another installation: $0"
  Goto dsh_uninstall_done
  dsh_uninstall_remove:
  DeleteRegKey HKCU "${DSH_PROTOCOL_KEY}"
  DeleteRegKey HKCU "${DSH_OWNER_KEY}"
  dsh_uninstall_done:
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; No user data is removed here. Session state lives under DSH_HOME, which the
  ; oracle's uninstaller never touches, and the updater keeps no download cache
  ; under the installation directory.
!macroend
