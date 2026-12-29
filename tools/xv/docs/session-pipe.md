# Viewer session pipe, version 1

Run `xv HOST --session-pipe` or `xv connect --session-pipe -- HOST` for a windowed viewer controlled
by another local process. Pipe its stdin and stdout. Use ordinary viewer flags to select the starting
mode, display and codec. `--invited` requests the guest flow. `xv ssh DEST --session-pipe` starts
the remote xv server over SSH before opening the window. `xv play --session-pipe -- HOST APP`
launches a host-announced app and uses the play profile. The pipe is compatible with the viewer-only
build.

Each record is a UTF-8 JSON object followed by a newline and is at most 64 KiB including the
newline. Every object carries `"version":1`. The viewer starts with
`{"version":1,"event":"hello"}`. Commands go to stdin and events come from stdout. Read stdout
continuously. The writer runs off the viewer thread, with a bounded queue. A lagging reader can
miss events. An unsupported command version produces a rejection. Invalid input closes the command
reader. Closing either pipe leaves an established session running. A process that wants to end it
sends `disconnect` and waits for `ended` or process exit.

## Commands

All commands have a `command` field.

| Command | Additional fields | Behaviour |
|---|---|---|
| `display` | `display` | Temporarily choose `"next"`, `"all"` or a one-based display, for example `{"number":2}`. |
| `scaling` | `scaling` | Use `"fit"`, `"fill"` or `"actual"`. |
| `mode` | `mode` | Apply the saved viewer profile for `"work"` or `"play"`. |
| `view_only` | `enabled` | Stop or resume input. Guest and self-view limits apply. |
| `mute` | `enabled` | Mute or unmute playback if the session requested audio. |
| `microphone` | `enabled` | Request or stop microphone capture. The peer's microphone grant applies. |
| `clipboard` | `enabled` | Enable or disable clipboard sync for this session. The peer's grants apply. |
| `fullscreen` | `enabled` | Enter or leave fullscreen. Matched monitor layouts stay fullscreen. |
| `connection_panel` | `enabled` | Show or hide the connection overlay. |
| `raise` | Optional `activation_token` | Request window focus. On Wayland, pass a fresh xdg-activation token from the launcher. |
| `send_files` | `paths` | Queue up to 32 local paths for the current host. Each offer waits for host approval. |
| `receive_file` | `offer`, `directory`, optional `rename` | Save an offered file or folder to an existing local directory. A rename is a single filename. Existing destinations are preserved. |
| `refuse_file` | `offer` | Decline an offer from the current host. |
| `cancel_transfer` | `id` | Cancel a queued or active job using the ID from `file_progress`. |
| `disconnect` | | Cancel startup or end the session. Pairing can be cancelled while awaiting the other side. |
| `pin` | `pin` | A four-digit string, in response to `need_pin`. Keep leading zeroes. |

For example, `{"version":1,"command":"scaling","scaling":"actual"}` requests native-size pixels.
Ordinary window actions use the same setting paths as pipe commands. The viewer retains control
over permissions and session lifecycle.

## Events

All events have an `event` field. Use the launcher and viewer from the same build for the
session controls below.

| Event | Additional fields | When |
|---|---|---|
| `hello` | | Before the first progress event. |
| `connecting` | `stage` | `configuration`, `resolve`, `ssh`, `route`, `connect`, `pair`, `negotiate`, `start_stream` or `open_window`. Some steps are optional. |
| `waking` | `elapsed_seconds`, `limit_seconds` | A Wake-on-LAN request was sent and xv is waiting for the pinned server to answer. The limit can extend if xv switches to a relay. |
| `show_pin` | `pin`, `fingerprint`, `timeout_seconds` | Show this PIN to the viewer's user so it can be entered on the server. |
| `need_pin` | | Ask for the server's invitation PIN and reply with `pin`. |
| `identity_changed` | `expected`, `presented` | A pinned server presented a different fingerprint. This event precedes `ended` with exit code 4. The expected fingerprint can be null. |
| `first_frame` | `width`, `height` | After submitting the first actual picture to the presentation surface. The optional `adapter` describes the local renderer and `route` gives a route category without addresses. |
| `settings` | `settings` | The initial settings or a change. Fields are `display`, `scaling`, `mode`, `view_only`, `muted`, `microphone`, `clipboard`, `fullscreen` and `connection_panel`. The microphone field reports whether the stream is active. The optional `clipboard_kind` names the last transferred type. |
| `stats` | `stats` | About once a second, with `presented`, `mailbox_overwrites`, `received`, `lost`, `recovered`, `fps`, `mbps`, `rtt_ms`, `decode_ms` and `queue_to_present_ms`. `presented` spans the viewer's lifetime. Transport counters describe the current connection. The optional `route` gives its current category. |
| `cycle_session` | `forward`, optional `activation_token` | Ask the launcher to focus another open session after Ctrl+Alt+Shift+Left or Right. The token comes from the source window on Wayland. |
| `choose_files` | | Open the launcher's file picker for this viewer. The launcher returns the paths with `send_files`. |
| `file_offer_changed` | `offer` | A pending offer with `id`, `name` and `bytes`, or null when cleared. |
| `file_progress` | `transfer` | A job with `id`, `name`, `direction`, `phase`, `bytes`, `total`, `elapsed_ms` and optional `error`. |
| `reconnecting` | `reason` | The viewer lost the link or is switching displays. |
| `reconnected` | | The viewer presented the first picture from the replacement stream. |
| `rejected` | `reason` | A command could not be accepted. |
| `ended` | `reason`, `code`, `message` | The viewer is exiting. Exit code 11 means another device is viewing the host. Reasons are `closed`, `disconnected`, `stopped`, `done`, `lost` and `error`. `code` is the xv process exit code. `message` can be null. |

Treat process exit without `ended` as an interruption. Keep PINs out of command arguments,
environment variables, logging and saved state. Display a pairing PIN only during the pairing step.

File transfer phases are `queued`, `waiting`, `moving`, `reconnecting`, `complete`,
`cancelled` and `failed`. Job IDs are local to the viewer process. Offer IDs come from
the host, and identify files offered by that host in the current session. Controllers that
need full ID precision should parse them as unsigned 64-bit integers.

For a host without an open viewer, `xv send --json -- HOST PATH...` reports the same
transfer fields as one object per stdout line. Add `--control-stdin` to request cancellation
with a line containing `cancel`. The structured send checks host occupancy before starting.
On the host, `xv server files status --json` returns a list with string IDs, names,
directions (`incoming`), phases and byte counts. Use `xv server files approve ID DIR
[--rename NAME]` or `xv server files cancel ID [--outgoing]` to act on an offer.
