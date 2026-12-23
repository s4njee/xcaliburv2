# Plan: xs as the engine for an SFTP-style file manager

## Product boundary

The first release is a two-pane file manager for local files and **native xs over SSH**. A user can connect,
browse, upload, download, rename, move, delete, and resume interrupted copies without a terminal. Support macOS
and Linux first, with a matching C++ `xs` helper on the remote host. “SFTP-style” describes the experience, not
the wire protocol. A host that only exposes the SFTP subsystem needs an explicit adapter. If those hosts are a
launch requirement, move SF-13 into the launch scope before promising compatibility.

Keep [`xs --app`](../../../legacy/xs-cpp/docs/app-protocol.md) as the first app-facing interface. Use one supervised subprocess per
operation and reuse authenticated SSH connections where possible. Keep native bytes on the private transfer
channel, not in app events. Do not require a new daemon, rewrite the core in Rust, or treat the published Rust
CLI as an implementation of this interface.

| xs owns | App owns |
| --- | --- |
| Versioned requests, capability negotiation, SSH transport and typed authentication prompts | Connection profiles, trust and credential UX, secure storage |
| Filesystem enumeration and actions, transfer planning and execution, verification and safe publication | Panes, sorting, selection, previews, drag and drop, conflict dialogs, confirmation UX |
| Per-operation supervision, cancellation, progress, receipts, recovery identity, verified resume | Durable queue policy and persistence, job priority, notifications, applying refresh hints |
| Reference client behavior, engine packaging, and compatibility/failure tests | App distribution and the visual end-to-end tests |

## Starting point and release cuts

The [app protocol](../../../legacy/xs-cpp/docs/app-protocol.md) is the contract. The [GUI backlog](backlog-gui.md) holds the existing
G-series work and platform acceptance evidence. This plan is a product cut across that work. “Reuse” below means
the operation is implemented in the current C++ checkout, not that it has passed the new product release gate.

| Already available | Carry forward or close |
| --- | --- |
| Schema-1 NDJSON, literal byte paths, capability negotiation, bounded events, one supervised job | Adopt as-is first. Add fields and operations only with capability gates and fixtures. |
| Local and SSH `list`, `stat`, `lstat`, `resolve`, `probe`, and `fingerprint` | Add measured connection reuse, pagination for large directories, and explicit symlink navigation rules. |
| Local copy, SSH push/pull, progress, conflict decisions, atomic file publication, cancellation | Cover both directions on shipping builds. Do not infer completion from bytes or an exit code alone. |
| Local/SSH `mkdir`, same-parent `rename`, permanent `delete`, `metadata`, safe local↔SSH `move`, and same-profile remote cross-directory `move` | Remote-to-remote copy, cross-profile operations, and trash are not implemented. |
| Destination `preflight`, selected-copy preview, guarded mirror, and invalidation hints | Use preflight and refresh in ordinary transfers. Keep mirror out of routine drag-and-drop. Validate capabilities on the exact shipped build. |
| Private partials, confirmed pause/resume, recovery inspection, and a reference copy queue | Adopt the engine recovery controls. Prove restart and disconnect behavior with the app contract. Do not move queue ownership into xs. |

- **V0, integration preview:** connect to an installed helper, list and stat, upload and download, cancel, and
  explain failures. SF-01–04 plus the safety and test requirements that apply to these operations.
- **V1, daily use:** add normal file actions, same-host remote rename/move, private recovery, refresh, mixed
  browse/transfer responsiveness, and an explicit helper lifecycle. Complete SF-05.1–05.4, SF-06–08, and the
  SF-11 launch gates. Close SF-03 paging if the measured browse budget requires it.
- **V1.1, richer file management:** same-host remote copies if deferred, bounded preview and edit, and optional
  search/watch/trash. SF-05.5 and SF-09–10.
- **V2, interoperability:** cross-host relay/direct transfers and optional SFTP-only endpoints. SF-12–13.
  Neither should hold up the native SSH launch unless the product explicitly requires it.

Each story has an acceptance check. The phase on a story takes precedence over the epic's rough ordering.

## Implementation and verification ledger

These checks ran against the C++ source checkout on Linux. They do not qualify published artifacts
or stand in for the macOS and Linux arm64 release gates.

| Work | Evidence and next gate |
| --- | --- |
| SF-01.1 and SF-01.5 reference-client hardening | [Contract tests](../../../legacy/xs-cpp/tests/app_client_contract_test.py) cover malformed and foreign events, bounded pipe traffic and cancellation, a local probe that leaves the session open, terminal result/exit agreement, and cancellation during a blocked credential callback. The Linux x86_64 local regression suite ran 338 tests with six platform-dependent skips. |
| SF-02–04 and the SF-11.2 preview journey | All 115 tests in the [real SSH acceptance suite](../../../legacy/xs-cpp/tests/app_ssh_test.py) passed on the Linux rig. The headless reference client journey covers first-use trust, probe, home resolution, a raw byte name, upload, cancellation at an overwrite prompt, and download of the preserved file. The broader launch journey still needs shipping-build sign-off, including pause/restart, further actions, and refresh. |
| SF-05.2–05.4 same-profile moves | Linux SSH fixtures verify no-client-data rename by inode preservation, cross-filesystem copy/verification/cleanup, conflict controls, stale revisions, refusal of different profiles and incompatible helpers, and unknown receipts plus refresh after a completed move loses its receipts. The reference CLI supports `move --direction remote`. Cross-profile mutations and server-side copy remain out of scope for this increment. |
| SF-06.1 and SF-06.4 pause/resume and queue integration | Reuse the [documented copy-only journal](../../../legacy/xs-cpp/docs/app-protocol.md#persistent-copy-queue-foundation--g-12-in-progress). Local and SSH cases cover confirmed pause, verified resume, restart, fencing, bounded reconnect, and fresh verification before resume. Journaled copies do not grant authority to replay moves or deletes. |
| SF-03.3, SF-08.1–08.2, and SF-11.4 browsing | The [browse benchmark](../../../legacy/xs-cpp/tests/app_browse_bench.py) checks 1,000 and 100,000 entries on fresh and reused SSH connections, including browsing during throttled uploads and downloads. Keep bounded streaming for now. Measure WAN and controller/helper memory before deciding on paging or an app-managed master. |
| SF-08.3 and SF-11.1 packaged smoke | The static Linux amd64 checkout artifact ran in a scratch image and passed ordinary CLI copy, local app-contract checks, and real-SSH browse/copy/move smoke tests. The [native platform run](https://github.com/s4njee/xsyncv4/actions/runs/47639606650) built and smoke-tested static Linux ARM64 and verified a self-contained macOS universal binary with arm64 and x86_64 slices. The macOS installer suite ran natively on Apple Silicon. No release artifact was published. |
| SF-08.4 managed helper lifecycle | The [app protocol](../../../legacy/xs-cpp/docs/app-protocol.md#managed-ssh-helper-install-and-upgrade) now supports read-only inspection and explicit, digest-pinned install or upgrade to the SSH account's `~/.local/bin/xs`. The [installer suite](../../../legacy/xs-cpp/tests/app_install_test.py) passed all four tests on local Linux x86_64, native Linux ARM64, and macOS. It covers fresh install, legacy replacement, cancellation, stale observations, mismatched artifacts, downgrade refusal, and a fresh probe. |

The first benchmark used an isolated two-container Linux network and tmpfs directories. Five runs per
case are a smoke baseline, not release thresholds. End-to-end times include client launch and parsing.

| SSH mode | Entries | First batch p95 | Complete p95 | Cancel ack p95 | Cancel to exit p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fresh connection | 1,000 | 261 ms | 413 ms | — | — |
| Reused connection | 1,000 | 111 ms | 266 ms | — | — |
| Fresh connection | 100,000 | 257 ms | 1,494 ms | 1.28 ms | 73 ms |
| Reused connection | 100,000 | 110 ms | 1,293 ms | 1.04 ms | 23 ms |

In a follow-up run, 100,000-entry first-batch p95 was 108 ms idle, 110 ms during
upload, and 109 ms during download on a reused connection. The copy trials ran
at roughly 0.5 MB/s with a 512 KiB/s cap. Those are responsiveness samples, not
unlimited link throughput measurements.

Reproduce with `./tests/ssh-rig.sh app_browse_bench.py` and `./tests/ssh-rig.sh app_ssh_test.py`.
To smoke-test a standalone Linux binary on both ends, set `XSYNC_RIG_BINARY` to
its local path and select the journey or same-profile move tests. The full fault
suite expects the rig's own build and matching preload library.

## SF-01 — App contract and reference client (V0, reuse G-01/G-02/G-05/G-08)

- [x] **SF-01.1 — Freeze the first app contract.** Publish launch, hello, capabilities, one-job lifetime, IDs,
      event ordering, cancellation, shutdown, and terminal-result rules. The reference client handles supported,
      stale, malformed, and unsupported negotiations without parsing terminal text. CLI flags/defaults,
      fallback, and helper installation do not leak into app operations.
- [ ] **SF-01.2 — Represent endpoints and paths without loss.** Round-trip literal names, non-UTF-8 bytes where
      supported, spaces, newlines, colons, and leading dashes. Keep display strings separate from identity.
      Include the operation's original endpoint/profile and scope in correlation. Equal byte paths on two
      different servers do not match.
- [ ] **SF-01.3 — Version capabilities per operation and endpoint.** Distinguish local from SSH, helper from
      frontend support, unavailable from unknown, and read-only from writable. An old helper can browse when
      compatible. Unsupported mutation options fail before submission, even if safe read operations still work.
- [ ] **SF-01.4 — Ship reference fixtures and stable error categories.** Cover operation and side, exact
      affected path/item, native code where available, retryability, phase, and whether the request reached the
      helper. Clients can distinguish permission, conflict, missing helper, network failure, confirmed
      cancellation, partial success, and unknown outcome without matching diagnostic strings.
- [ ] **SF-01.5 — Preserve backpressure and isolation.** Cap frames, queued events, pending prompts, and
      diagnostic text. A slow, closed, or malformed client releases its job and descendants on a documented
      deadline. No other browse, copy, auth, or queue attempt inherits its IDs or effects.

## SF-02 — SSH connection, authentication, and admission (V0, reuse G-06)

- [ ] **SF-02.1 — Support desktop SSH profiles.** With no TTY, verify host, port, user, identity file, agent,
      config alias, and jump-host cases. Return distinct connect, authentication, negotiation, and idle
      outcomes. Profile edits invalidate old connection capabilities.
- [ ] **SF-02.2 — Make trust explicit.** Strict trust is the default. First-use acceptance binds to the host and
      observed key, and changed keys remain blocked. Reject expired or cross-job prompt responses. Tests prove
      secrets stay out of argv, event payloads, journals, logs, and any client-visible error.
- [ ] **SF-02.3 — Probe before offering jobs.** One read-only probe reports helper presence, supported modes,
      compatibility, remote home availability, and the effective connection scope. A refused exec session and an
      incompatible or missing helper are distinguishable when the transport supplies evidence. No probe installs
      a helper or silently switches backend.
- [ ] **SF-02.4 — Define connection lifetime and disconnect behavior.** Closing a pane cancels its query, not
      unrelated transfers. Closing a job stops only its channel. After channel loss, report remote cleanup as
      unknown unless verified, and require fresh negotiation before attempting recovery.

## SF-03 — File browsing, navigation, and refresh (V0/V1, G-03/G-14/G-15/G-22)

- [ ] **SF-03.1 — Ship local/SSH directory navigation.** Reuse immediate-child `list`, `stat`/`lstat`,
      `resolve`, and byte-safe link targets. Distinguish empty, nonexistent, permission denied, stale, and
      partial listings. Show the selected link in the parent and treat following it as a separate action.
      Preserve useful entries on a partial listing without calling the result complete.
- [ ] **SF-03.2 — Bind pane navigation and cache invalidation.** Old result IDs cannot replace a newer location.
      Route action/copy/move invalidation hints by endpoint and byte-component scope. Refresh both sides of
      rename and move, including when a job partially succeeds or ends unknown. Hints are not mutation receipts
      or fresh preconditions.
- [ ] **SF-03.3 — Add a bounded large-directory mode.** Decide whether a snapshot cursor or bounded streaming
      mode meets the budget before adding a cursor API. If paging is exposed, define stable ordering or an
      explicit enumeration generation, TTL, cancellation, and stale-cursor behavior under concurrent edits.
      Pages must not silently omit or duplicate entries or permit writes from stale snapshots.
- [ ] **SF-03.4 — Expose destination facts without writing.** Use read-only preflight for space, namespace
      constraints, read-only state, and metadata capabilities. Include temporary/staging requirements and
      distinguish quota/unknown information from a guarantee. Return symlink and changed-directory cases as
      typed outcomes.
- [ ] **SF-03.5 — Establish root and hidden-file semantics.** Clarify that the current `resolve root` provides
      an OS path, not a restricted export. State separately what is displayed, what is accessible, and what is
      engine-private. Keep private recovery items out of ordinary browsing, searching, and selections.

## SF-04 — Upload, download, and transfer safety (V0/V1, G-04/G-05/G-07/G-13)

- [ ] **SF-04.1 — Exercise exact-selection transfers.** Upload and download single files, nested trees, empty
      items, and literal mapped names over SSH. Reuse the same contract for local copies. Tests cover
      file↔directory conflicts, permission failures, hidden names, case/Unicode collisions, and dangling
      symlinks. Transfer only explicitly selected scope.
- [ ] **SF-04.2 — Preserve conflict and publication semantics.** Reuse revision-bound
      replace/skip/keep-both/cancel. Document safe defaults for unattended work. A stale response cannot approve
      a new target, no-replace uses an exclusive primitive where supported, and failed staging never displaces a
      good file. Expose published-content and metadata outcomes separately.
- [ ] **SF-04.3 — Validate planned work.** Reuse selected-copy preview and preflight. Allow the app to bind
      execution to the observed selection, mapping, and destination revision. Demonstrate a source or
      destination change after preview causes stale/conflict behavior, not a silent overwrite. Keep mirror as a
      separate opt-in operation with explicit deletion scope.
- [ ] **SF-04.4 — Publish truthful progress and completion.** Deliver live per-item and job progress through
      scan, hash, transfer, verification, metadata, and finish. Separate logical bytes, wire bytes, verified
      reuse, and published bytes. Success means required receiver and helper completion, not just that the
      progress bar reached 100%. State explicitly what is and is not durable across power loss.
- [ ] **SF-04.5 — Make cancellation and retry predictable.** Test cancel during connection, listing, conflicts,
      transfer, and publication. Retry only eligible failed leaves with fresh IDs and preserved mappings.
      Unknown outcomes go through reconciliation, not automatic re-copy or destructive action.

## SF-05 — Remote file actions and same-host moves (V1/V1.1, G-09/G-10/G-19)

- [ ] **SF-05.1 — Complete the everyday action contract.** Reuse `mkdir`, same-parent `rename`, explicit
      permanent `delete`, and supported metadata edits. Bind parent and entry revisions. Recursive delete
      requires explicit scope and a complete inventory. Symlinks are leaves. Report partial successes, stale
      entries, and actual refresh scopes.
- [x] **SF-05.2 — Add same-host cross-directory rename/move.** Start with source and destination on one verified
      connection profile and remote principal. Do not infer equivalence from hostname aliases. Use one remote
      job to pin both parents, bind source and target revisions, order locks, and attempt native same-filesystem
      rename. Prove no bulk bytes transit the client.
- [x] **SF-05.3 — Define cross-filesystem and conflict behavior.** Reuse safe copy→verify→remove when native
      rename cannot run, with explicit mode and dated revisions on both parents. Do not delete source content
      until destination data and required metadata are verified. Expose atomic rename vs. staged move, and
      retain sources on failed/cancelled copy, stale verification, or unsafe cleanup.
- [ ] **SF-05.4 — Reconcile ambiguous mutations.** After a lost channel, distinguish confirmed actions from
      unknown actions. Refresh both old and new paths and require new observations before retrying. No automatic
      replay of rename, delete, or source cleanup without proof of safe intent.
- [ ] **SF-05.5 — Add same-host server-side copy (V1.1 if deferred).** Run a remote local copy under the
      negotiated account with selection mappings, conflicts, limits, progress, and receipts. Distinguish
      server-side copying from relay. Refuse two profiles until identity and authorization for both paths have
      been established.

## SF-06 — Recovery, resumability, and queue integration (V1, G-11/G-12)

- [x] **SF-06.1 — Adopt confirmed pause and verified resume.** Use the existing private recovery IDs and engine
      controls instead of stopping a process. Source identity, transfer options, destination scope, and verified
      prefixes must still match before resume. Staged content is not visible as a finished file.
- [ ] **SF-06.2 — Prove restart and disconnect recovery.** Have the caller persist recovery identity before
      submitting a recoverable copy. Reconcile with recovery state, quiescence, and verification through a new
      authenticated connection. Cover disconnect before submission, during copy, and after file publication but
      before receipt. Missing proof stays unknown.
- [ ] **SF-06.3 — Define cleanup and space lifecycle.** Expose retained-byte estimates, scope, and guarded
      cleanup. Refuse cleanup of an active or uncertain writer. Test expired/private state, tampered state,
      insufficient storage, cleanup interruption, and restart after cancellation without losing the last good
      destination.
- [x] **SF-06.4 — Give the app a safe queue contract, not a new scheduler.** Document journal checkpoints, retry
      classifications, bounded reconnect/backoff, immutable request bindings, and attempt fencing. Reuse the
      [reference queue](../../../legacy/xs-cpp/tools/app_queue.py) as a test oracle. Test restarting the app with active copy work. Do
      not assume the copy journal can replay moves or deletes.

## SF-07 — Isolation and filesystem/security requirements (V0/V1, ongoing)

- [x] **SF-07.1 — State the access model.** V0 operates with the logged-in account's filesystem permissions. A
      UI starting directory is not confinement. If managed shares are required, add an independently enforced
      server-side root and read/write/delete policy before advertising that mode. Never use a client-side prefix
      check as authorization.
- [ ] **SF-07.2 — Verify anchored traversal and revision checks.** Apply descriptor-relative operations and
      guarded no-follow behavior to new mutation paths. Test root and ancestor replacement, symlink aliases,
      hard-link aliases, mount boundaries, overlap, and observed name changes. Document where external writers
      can still race a check and syscall. Do not claim a transaction or an atomic compare-and-swap where the
      platform cannot provide one.
- [ ] **SF-07.3 — Bound resources and sensitive data.** Enforce per-operation framing, listing depth/count,
      handle lifetime, file size, bandwidth/job admission, staging room, authentication deadlines, and
      cancellation limits where applicable. Redact credentials and bound diagnostics. Do not send arbitrary
      shell text or turn file names into executable arguments.
- [ ] **SF-07.4 — Validate release artifacts and updates.** Verify provenance and digests against a trusted
      release manifest, publish the verification policy, and reject unapproved downgrades or mismatched host
      artifacts. Exercise malformed peer messages and old capabilities in tests. Separate intentional helper
      installation from all transfer jobs.

## SF-08 — Responsive connections and helper lifecycle (V1, G-14/G-16/G-17/G-22)

- [ ] **SF-08.1 — Measure reuse before changing the process model.** Start with OpenSSH control reuse and
      supervised per-operation jobs. Benchmark authenticate→first entry and warm navigation. Add an app-owned
      managed master if measurements justify it, with endpoint scoping, idle expiry, explicit ownership, and
      independent cancellation. Do not terminate a user's independently managed master.
- [ ] **SF-08.2 — Keep browsing responsive under bulk work.** Separate browse and transfer admission. Expose
      worker slots and per-job limits. Provide enough counters and controls for an app to enforce independent
      global/per-host job and bandwidth budgets. Prove that queued work cannot monopolize the next browse
      request or starve cancellation.
- [ ] **SF-08.3 — Package a pinned C++ engine.** Provide a predictable executable path on macOS and Linux,
      distinct from whatever `xs` the user's shell finds. Check engine/helper features against the support
      matrix. Desktop launch works with a minimal environment and a normal OpenSSH setup.
- [x] **SF-08.4 — Make remote install/update an explicit operation.** Reuse the existing
      [installer](../../../legacy/xs-cpp/src/install.cpp) primitives, but expose structured probe, confirmation, progress, and failure
      results. Verify the selected artifact, publish atomically at an allowed path, avoid unexpected elevation,
      and handle a running older helper safely. Re-probe after any update. Offer manual instructions when
      automating installation is not allowed.

## SF-09 — Preview, open, and guarded edit-in-place (V1.1, G-23)

- [ ] **SF-09.1 — Add bounded file reads.** Negotiate a range-read capability with byte offsets and lengths,
      revision-bound open/read/close, EOF and cancellation. Do not move arbitrary binary into unbounded NDJSON.
      For example, start with a bounded read to an app-owned temporary file or a dedicated binary channel.
      Reject unsupported file types and handle stale reads without silently reopening a different object.
- [ ] **SF-09.2 — Support open/download to app-owned staging.** Keep temporary files private and isolated by
      job/profile. Return verified revision, size, and outcomes. The app chooses how to display, open, or retain
      a file. Test truncated previews, range boundaries, and very large files without buffering the whole
      object.
- [ ] **SF-09.3 — Add guarded save-back.** Upload edited data only against the saved remote revision and parent.
      Remote replacement, rename, or deletion since download causes a conflict and preserves the user's edited
      copy. Publish atomically and refresh on success. No background replay of an unresolved save.

## SF-10 — Optional file-manager extensions (V1.1+)

- [ ] **SF-10.1 — Watch or poll with explicit consistency.** Start with targeted refresh and a bounded polling
      fallback. If watch is added, define cursor generation, overflow/rescan, reconnect and deduplication. A
      watcher invalidates state but never proves authorization or serves as a transfer receipt.
- [ ] **SF-10.2 — Add bounded search and deeper metadata if needed.** Scope server-side name search to a
      selected root, cancel promptly, and report partial results. Extend owner/group, timestamps, permissions,
      ACL/xattr display and changes only where negotiated, with explicit unsupported or partial outcomes.
- [ ] **SF-10.3 — Consider trash separately from permanent delete.** Advertise only where destination and
      restore semantics are defined. Test moved originals, name collisions, restore scope, and quotas. No silent
      fallback to permanent delete or claim of general undo.
- [ ] **SF-10.4 — Keep CLI-only features opt-in for the app.** If the product needs remote pack/unpack, URL
      downloads, or hashes beyond those used for recovery, give them independent versioned capabilities and
      cancellation/limit contracts. Treat block-device imaging as outside this file manager's ordinary operation
      set.

## SF-11 — Acceptance, observability, and release gates (V0/V1, G-18/G-22)

- [ ] **SF-11.1 — Extend the existing reference harness.** Use [the client](../../../legacy/xs-cpp/tools/app_client.py), [the SSH fixture](../../../legacy/xs-cpp/tests/rig/app_host.py), and existing [app](../../../legacy/xs-cpp/tests/app_test.py), [SSH](../../../legacy/xs-cpp/tests/app_ssh_test.py),
      [actions](../../../legacy/xs-cpp/tests/app_actions_test.py), [move](../../../legacy/xs-cpp/tests/app_move_test.py),
      [refresh](../../../legacy/xs-cpp/tests/app_refresh_test.py), and [queue](../../../legacy/xs-cpp/tests/app_queue_test.py) tests. Test shipped local and
      helper builds with no TTY on Linux amd64/arm64 and macOS, including older-peer refusal and ordinary CLI
      regressions.
- [ ] **SF-11.2 — Automate the launch journey.** Probe → authenticate → resolve home → list → upload/download →
      conflict → cancel/pause → reconcile/resume → move/rename/delete → refresh. Compare final trees and
      per-item receipts. Include aliases, byte paths, symlinks, and unknown outcomes. Verify no implicit
      install, fallback, destructive retry, or data loss.
- [ ] **SF-11.3 — Build a fault matrix.** Test disk full, no access, changed keys, old helper, source/target
      races, stalled event consumers, channel loss before and after publication, engine/app crash, and
      concurrent jobs. Assert files, artifacts, engine exit and reaping, and documented recovery states, not
      just status codes.
- [ ] **SF-11.4 — Establish measurable budgets.** Record cold and warm connect→first entry, first batch and
      completion for 1k/100k-entry directories, browse latency during upload/download, cancellation time,
      controller/helper RSS, and transfer throughput. Cover LAN and induced WAN latency, with and without SSH
      reuse. Propose initial gates of warm first batch p95 ≤ 500 ms on LAN, cancellation acknowledgment p95 ≤
      250 ms on a responsive client, and teardown ≤ 5 s under normal OS scheduling. Calibrate on supported hosts
      before converting those targets into CI gates.
- [ ] **SF-11.5 — Publish support and failure evidence.** Ship version/platform/backend matrices, example
      transcripts, machine-readable limits, and a redacted local diagnostic path. For each advertised capability
      record the test matrix or explicit limitation. Do not advertise a feature from one host's successful smoke
      test.

## SF-12 — Cross-host remote transfers (V2, G-19)

- [ ] **SF-12.1 — Define a client relay.** With two independently authenticated profiles, disclose where bytes
      flow, staging quota and retention, and how each side reports success. Begin with copy, prove cleanup, and
      never relay silently if the user chose a direct path.
- [ ] **SF-12.2 — Specify any direct peer-to-peer leg separately.** Require explicit authority and identity for
      both endpoints. No implicit SSH agent or credential forwarding. Tests cover incompatible peers,
      independent auth failures, cancellation of one leg, and honest throughput/byte accounting.
- [ ] **SF-12.3 — Enable cross-host move only after copy and verification are proven.** Retain sources on
      partial or unknown delivery. Verify destination data and required metadata against the selected source
      before guarded cleanup. Cover abrupt failure after remote publication and before source removal.

## SF-13 — SFTP-only compatibility, if required (V2 or separate launch gate, G-20)

- [ ] **SF-13.1 — Decide which product is needed.** Connecting to an SFTP-only SSH host is an adapter in xs.
      Accepting connections from third-party SFTP clients is a separate server/subsystem project. Document and
      ship neither as an implied property of native xs over SSH.
- [ ] **SF-13.2 — Add an explicitly selected structured client adapter.** Fit SFTP-only sessions to the same
      app-facing connection, listing, transfer, and outcome contracts without trusting terminal output. A host
      with no shell or xs helper must work when this backend is selected. Do not silently downgrade to SFTP or
      invoke native helper operations on such a host.
- [ ] **SF-13.3 — Report backend feature differences.** Negotiate what the server can actually provide for
      rename, replace, metadata, checksums, resume, revision checks, and recovery. Mark weaker or unavailable
      guarantees. Refuse any operation whose requested guarantees cannot be met. Test read-only and restricted
      hosts, varied server behavior, and disconnect mid-transfer.
- [ ] **SF-13.4 — If external clients must connect, scope a separate server epic.** Design a restricted SSH
      subsystem with its own version/extension matrix, export roots, permission enforcement, handle limits,
      logging, compatibility fixtures, and security review. Reuse xs primitives where suitable without
      conflating the app protocol and SFTP protocol.

## Implementation order

1. Close V0 with a small reference-client journey on real SSH using the current app bridge. Establish what works
   before adding APIs.
2. Prioritize same-host rename/move and reliable restart recovery for V1. Pair those with refresh, managed
   connection reuse, and the helper upgrade path.
3. Measure large directories and mixed workloads before replacing process isolation or committing to pagination
   semantics. Add bounded content access only when needed.
4. Decide SFTP-only compatibility early as a product requirement, but keep it a separate backend and release
   gate. Leave relay, server protocol compatibility, Windows, and a native library ABI out of the first
   native-SSH release.
