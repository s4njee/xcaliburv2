# Windows shell verb spike (WIN-S08, WIN-DEC8)

Verified on Windows 11 Pro x64 with a standard user and Windows SDK 10.0.26100.0.

| Check | Result |
|---|---|
| Direct static verb | `ShellExecuteExW` passed the selected `β file.txt` as one unchanged argument to the fixture command. The class key was given explicitly with `SEE_MASK_CLASSKEY` and was outside the file association registry. |
| COM selection | The STA worker built an `IShellItemArray` through the Shell and called `GetState` and `Invoke` on the fixture's `IExplorerCommand`. The handler verified both selected paths, including the path with a space and a non-ASCII character. |
| Handler abort and timeout | The fixture received its selection and aborted with exit code 3 on the next run. A second worker received the same selection and hung. The parent terminated that worker after five seconds. A fresh worker then invoked the command successfully. |
| Installed registry forms | The read-only inspection found direct folder commands, extended commands, and entries that use `DelegateExecute`. The `Directory\shell\find` entry had both a direct command value and a delegate, so the presence of a command string alone does not identify a static verb. |

In an x64 Visual Studio Developer PowerShell, run from the repository root:

```powershell
$build = New-Item -ItemType Directory -Force target/win-s08-shell-verbs
cl.exe /nologo /W4 /WX /EHsc /std:c++20 /Fo"$($build.FullName)/probe.obj" `
    /Fe"$($build.FullName)/probe.exe" xxplorer/spikes/shell-verbs/probe.cpp `
    shell32.lib ole32.lib advapi32.lib
if ($LASTEXITCODE -ne 0) { throw 'Probe build failed' }
& xxplorer/spikes/shell-verbs/verify.ps1 -Probe "$($build.FullName)/probe.exe"
```

The verification script uses a temporary folder and a uniquely named private registry key. It removes both after the run. The COM fixture is constructed inside the worker and requires no COM registration, third-party DLL, or Explorer session.

For WIN-DEC8, static discovery must distinguish direct commands from delegates and account for extended, hidden, and cascading entries. The shell can receive the selected path and verb without xxplorer interpreting the registered command line. The owner still needs to choose which verbs xxplorer exposes. [Microsoft's Shell verb registration guide](https://learn.microsoft.com/en-us/windows/win32/shell/context) · [SHELLEXECUTEINFOW](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/ns-shellapi-shellexecuteinfow)

The worker result supports isolating both discovery and invocation. Explorer command metadata methods execute handler code too. Process isolation contains a crash or a hang in the worker. It gives a handler the worker's user permissions. A production adapter still needs to resolve and activate an installed handler, handle worker lifetime, and verify the result from the real menu. [IExplorerCommand](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-iexplorercommand)
