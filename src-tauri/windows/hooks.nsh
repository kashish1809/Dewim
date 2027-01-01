; Dewim's own steps in the installer and the uninstaller that Tauri makes. Dewim changes the PATH
; itself (src/on_path.rs), because a long one would be cut off in this script language.

!macro NSIS_HOOK_POSTINSTALL
  ; Not in an update, so that someone who took it out of their PATH doesn't get it back each time.
  ${If} $UpdateMode <> 1
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --add-to-path'
    ClearErrors
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --remove-from-path'
    ClearErrors
  ${EndIf}
!macroend
