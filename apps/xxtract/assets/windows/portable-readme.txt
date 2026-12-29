xxtract for Windows 11 x64

Extract this ZIP to a folder and run xxtract.exe. Keep the runtime DLLs and
xxtract.portable alongside the executable when moving the folder.
See WINDOWS-RELEASE.md for checksum verification, format limits and recovery.

xxtract uses your normal Windows user folders for its preferences and history.
Taskbar progress and job details in the app are available in portable mode.
System completion notifications are available in the installed MSIX.

To opt in to the classic Explorer menu, run this from PowerShell in the
extracted folder:

    .\register-windows.ps1 -Program .\xxtract.exe

List any classic commands to omit with -DisableCommand.

    .\register-windows.ps1 -Program .\xxtract.exe -DisableCommand extract-here,compress

The available values are extract-here, extract-to-folder, extract-to, test and
compress. Re-register without -DisableCommand to restore all five commands.

To remove that registration before moving or deleting the folder, run:

    .\register-windows.ps1 -Remove

Choose your default archive app in Windows Settings under Apps, Default apps.
