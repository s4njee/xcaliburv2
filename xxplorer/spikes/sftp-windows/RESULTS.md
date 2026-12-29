# Windows SFTP publication (WIN-N06, WIN-DEC3)

`python xxplorer/spikes/sftp-windows/probe.py` exercised the inbox Windows OpenSSH SFTP subsystem as a standard user on Windows 11 Pro. It started the subsystem over private pipes with a temporary directory of its own. Host authentication was outside this probe.

The first session created an exclusive stage, wrote its bytes, and received success from `fsync@openssh.com`. After that session exited, the final name was absent and the stage contained the original bytes. A new session sent ordinary SFTP v3 `RENAME` to an occupied name. Windows OpenSSH returned failure and preserved both files. Renaming to a new Unicode name with a space published exactly the staged bytes. This verifies the protocol operations on this server, including its acknowledgement of the flush. [OpenSSH protocol extensions](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL)

| Option | Integration with XXplorer | Acceptance work |
|---|---|---|
| WinFsp | A mounted filesystem gives the panes, previews, and Windows job engine paths they can open. WinFsp's rename callback carries the caller's replace policy. | Verify with the installed driver that handle-relative opens preserve identity and no-replace publication. Exercise cache invalidation, a server that stops replying, and an unmount with handles open. [WinFsp tutorial](https://github.com/winfsp/winfsp/blob/master/doc/WinFsp-Tutorial.asciidoc) |
| Cloud Files | A Windows sync root provides local paths and lazy reads. The provider owns the remote synchronization after a local filesystem operation. | Report when a remote write actually completes or conflicts. Cross-volume moves need a remote acknowledgement before taking the source away, including when the connection drops after local publication. [Microsoft Cloud Files sync engine guide](https://learn.microsoft.com/en-us/windows/win32/cfapi/build-a-cloud-file-sync-engine) |
| In-app provider | The app can send a staged write and an ordinary SFTP rename directly, as demonstrated here. | Adapt listing, previews, and jobs to remote identities and file operations. Verify reconnect, conflicts, retries, explicit overwrite, and progress across the real network connection. |

All three options need the existing host-key review, OpenSSH configuration and agent behavior on Windows. This spike did not install WinFsp, register a sync root, or choose the backend. The owner and engineering lead still choose it under WIN-DEC3.
