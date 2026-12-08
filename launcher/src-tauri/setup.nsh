!include nsDialogs.nsh

!define MUI_WELCOMEPAGE_TITLE "Set up umemVI"
!define MUI_WELCOMEPAGE_TEXT "This installs umemVI and the VIctory engine. Keep the suggested install location.$\r$\n$\r$\nOpen umemVI after setup to choose the folder where you copied your game files.$\r$\n$\r$\nIf Windows needs the Microsoft WebView2 Runtime, setup will download it."

Var SimpleLauncherOption
Var AdvancedLauncherOption
!define UMEMVI_UPDATE_RECEIPT "umemvi-update-receipt.txt"

Function ChooseLauncherMode
  Call SkipIfPassive
  ${If} $UpdateMode = 1
    Abort
  ${EndIf}
  !insertmacro MUI_HEADER_TEXT "Choose your launcher" "Choose the view umemVI opens with."

  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}

  ${NSD_CreateRadioButton} 0 6u 100% 14u "&Simple (recommended)"
  Pop $SimpleLauncherOption
  ${NSD_CreateLabel} 12u 24u 90% 20u "Choose your game folder, press Play, and get guided help."
  Pop $0
  ${NSD_CreateRadioButton} 0 54u 100% 14u "&Advanced"
  Pop $AdvancedLauncherOption
  ${NSD_CreateLabel} 12u 72u 90% 26u "Open with shader preparation, diagnostics, and session logs on the home screen."
  Pop $0
  ${NSD_CreateLabel} 0 113u 100% 22u "Both views use the same engine. You can try either view from the launcher."
  Pop $0

  ${NSD_Check} $SimpleLauncherOption
  ClearErrors
  FileOpen $0 "$INSTDIR\launcher-mode.txt" r
  ${IfNot} ${Errors}
    FileRead $0 $1
    FileClose $0
    ${If} $1 == "advanced"
      ${NSD_Uncheck} $SimpleLauncherOption
      ${NSD_Check} $AdvancedLauncherOption
    ${EndIf}
  ${EndIf}
  nsDialogs::Show
FunctionEnd

Function SaveLauncherMode
  ${NSD_GetState} $AdvancedLauncherOption $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $1 "advanced"
  ${Else}
    StrCpy $1 "simple"
  ${EndIf}

  ClearErrors
  FileOpen $0 "$INSTDIR\launcher-mode.txt" w
  ${IfNot} ${Errors}
    FileWrite $0 $1
    FileClose $0
  ${EndIf}
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "Setup couldn't save your launcher choice. Close any program using the install folder and try again."
    Abort
  ${EndIf}
FunctionEnd

!macro NSIS_HOOK_PREFINISHPAGE
  Page custom ChooseLauncherMode SaveLauncherMode
  !define MUI_FINISHPAGE_TITLE "umemVI is ready"
  !define MUI_FINISHPAGE_TEXT "Click Finish to open umemVI. Choose your game folder, then click Play."
  !define MUI_FINISHPAGE_RUN_TEXT "Open umemVI"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Delete "$INSTDIR\${UMEMVI_UPDATE_RECEIPT}"
  ${If} $UpdateMode = 1
    Push $0
    ClearErrors
    FileOpen $0 "$INSTDIR\${UMEMVI_UPDATE_RECEIPT}" w
    ${IfNot} ${Errors}
      FileWrite $0 "${VERSION}"
      FileClose $0
    ${EndIf}
    Pop $0
  ${EndIf}
  ClearErrors
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    Delete "$INSTDIR\launcher-mode.txt"
    Delete "$INSTDIR\${UMEMVI_UPDATE_RECEIPT}"
    RMDir "$INSTDIR"
  ${EndIf}
!macroend
