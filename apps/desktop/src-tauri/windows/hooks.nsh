; DuoSense installer hooks (Tauri NSIS).
;
; After a fresh install, if the virtual camera (OBS) or virtual microphone
; (VB-CABLE) is missing, offer to download and install them from their official
; sites. The PowerShell script checks each download's signature first.
; Updates (/UPDATE) and silent installs never ask.

!macro NSIS_HOOK_POSTINSTALL
  ${If} $UpdateMode <> 1
  ${AndIfNot} ${Silent}
    nsExec::Exec 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\install-drivers.ps1" -Check'
    Pop $0
    ${If} $0 == 2
      MessageBox MB_YESNO|MB_ICONQUESTION "DuoSense needs two free drivers so other apps can use your phone:$\r$\n$\r$\n  - OBS Studio (for the OBS Virtual Camera)$\r$\n  - VB-CABLE by VB-Audio (for the microphone)$\r$\n$\r$\nDownload and install the missing ones now from their official websites?$\r$\n(About 150 MB. You can also do this later from the app.)" /SD IDNO IDNO duosense_skip_drivers
        DetailPrint "Installing drivers. This can take a few minutes..."
        nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\install-drivers.ps1"'
        Pop $0
        ${If} $0 == 3
          MessageBox MB_OK|MB_ICONINFORMATION "Drivers installed. Restart Windows before using the DuoSense microphone." /SD IDOK
        ${ElseIf} $0 == 1
          MessageBox MB_OK|MB_ICONEXCLAMATION "Some drivers could not be installed (see the details). You can retry from DuoSense: Use it in your apps > Install." /SD IDOK
        ${EndIf}
      duosense_skip_drivers:
    ${EndIf}
  ${EndIf}
!macroend
