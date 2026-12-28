# When something is wrong

Three commands find most causes:

```bash
xdis2 fleet
```

This shows every machine, and why it does nothing or less than it could. Mistakes in the settings files are there too.
Here, somebody uses `workstation2`, so it does less than usual. `by busy` names the rule in `hosts.toml` that did it:

<!-- made by a test: fleet -->
```text
main · online · 4/4 slots
workstation1 · online · 6/6 slots · pieces · from 18:00: slots 8
workstation2 · online · 2/2 slots by busy (normally 4) · cores 8 by busy (normally all) · yield on by busy (normally off) · pieces · stepped back: blender is running
```

```bash
xdis2 doctor
```

This connects to every machine, compares the tools, copies a file there and back and encodes two seconds.

```bash
xdis2 job show 3
```

This shows one episode with all its chunks and errors. `xdis2 job list` has the numbers, and `xdis2 job log 3` the end of
its log.

- [A machine does nothing](#a-machine-does-nothing)
- [It is slow](#it-is-slow)
- [The disk fills up](#the-disk-fills-up)
- [An episode failed](#an-episode-failed)
- [plan refuses a file](#plan-refuses-a-file)
- [add refuses a title](#add-refuses-a-title)
- [doctor says failed](#doctor-says-failed)
- [The coordinator does not answer](#the-coordinator-does-not-answer)
- [Report a fault](#report-a-fault)

## A machine does nothing

`xdis2 fleet` gives the reason next to a free slot:

| It says | What it means, and what to do |
|---|---|
| no work left | All chunks are given out. A higher [`open`](guides/queues.md#how-many-episodes-at-once) prepares more episodes |
| the queues with work are paused | `xdis2 queue resume tv` |
| the work left is for other machines | The queue's `hosts` leave this one out, or the episode is encoded whole on another machine |
| it has no … | The machine lacks a tool that the episode needs. Run `xdis2 doctor` for it |
| it cannot do the chunks that are left | They failed here before. `xdis2 job show` says why |
| waiting to try a failed chunk again | It tries by itself after some seconds |
| not enough memory: … | Close something there, or lower `min-free`: `xdis2 fleet set workstation1 min-free=3G` |
| the other machines finish what is left sooner | Nothing is wrong. At the end of a title a slow machine would only delay it |
| waiting for a piece of the source, waiting for the source, indexing the source | It starts soon. A whole source can take minutes to copy |

Other states:

- **offline**: `ssh workstation1 true` must work from the coordinator without a question. If Windows runs it in WSL2, see
  [Windows](guides/machines.md#windows).
- **paused or draining**: `xdis2 fleet resume workstation1`.
- **stepped back**: somebody uses the machine. [How that works](guides/limits.md#step-back-by-itself).
- **held back**: it is too hot, or draws more than its limit.

## It is slow

- **The processor is not full.** Another slot may help. `xdis2 fleet tune workstation1` measures it.
- **It was faster last month.** `xdis2 report --speed` shows when it changed, and what else changed then. Dust, heat and
  other programs are common causes.
- **Everything waits for the network.** Look at the network line in the monitor. A lower `bandwidth` does not help here;
  whole sources that several machines need can be [copied between workers](guides/machines.md#copies-from-one-worker-to-another).
- **QTGMC takes its time.** Deinterlacing is much slower than the encoder, and doubles the number of frames.
- **The preset is low.** Each step up is clearly faster. `xdis2 compare` shows what it costs.

## The disk fills up

- **On a worker.** Normally there are only the pieces for its next chunks. Whole sources that no job
  needs are deleted when less than 4 GiB is free, or would be after the next copy; `min_scratch_free_mib` in
  [hosts.toml](reference/hosts-toml.md#hostxdis) raises that.
- **On the coordinator.** The scratch folder has the checked chunks of unfinished episodes, and an index for each source. A lower `open`
  in the queue means fewer of them.
- **In the output folder.** A finished file that does not fit waits until there is room, and nothing is lost.

## An episode failed

A chunk that fails is tried again, on another machine if there is one. When it fails too often, the episode fails and the
others go on. `xdis2 job show 3` has the reason. When you have removed it:

```bash
xdis2 job retry 3
```

Checked chunks are kept. `xdis2 add` does not queue a failed episode again. It names it, and exits with 1.

**If every machine fails in the same way**, it is not the machines. Look at the source, at `video.script` and at
`svt_av1_params`.

**If the source changed** since you added it, the episode cannot be finished, because the chunks come from another file.
Stop the job, and add the file again.

## plan refuses a file

| It says | What to do |
|---|---|
| variable frame rate: … | Make a copy with a constant rate first, with another tool |
| the video has no usable frame rate, the frame count could not be read | The file is damaged or incomplete. Remux it, for example with MKVToolNix |
| the video starts at … s; a zero-start timeline is required | Remux it, so that picture and sound start at zero |
| expected exactly one video stream, found … | Remux it with the video you want. Covers do not count |
| the video is interlaced (…) | Your profile has `deinterlace = "none"`. Use `"auto"` |
| QTGMC needs a known interlaced field order, … | Your profile has `deinterlace = "qtgmc"`, and the video is not interlaced. Use `"auto"` |
| expected 8- or 10-bit 4:2:0 video, not … | xdis2 cannot encode this format |
| HDR (…) needs 10-bit output, not yuv420p | Remove `pixel_format` from the profile |
| Dolby Vision profile 5… has no HDR10, HLG or SDR base layer | You need another source |
| audio track … does not exist, subtitle track … does not exist | `tracks` names one that this file does not have. They count from 0 |
| subtitle track … is …, which Tesseract cannot read | It is a kind of picture subtitle that cannot be read. Copy the subtitles, or leave this track out |
| subtitle track … has no language tag | Set the language in the file, for example with MKVToolNix |
| the output folder must be an absolute path | Write the whole path, from `/` |
| the output would replace the source | Choose another folder, or another name |

## The picture is darker than its source

Files that xdis2 made before 2026-12-26 from standard dynamic range video with BT.709 colour tags are 2 to 5% darker
than their source, with a little less colour. Files of other sources are right. `ffprobe` shows a source's tags:

```bash
ffprobe -v error -select_streams v:0 -show_entries stream=color_space -of csv=p=0 video.mkv
```

If it says `bt709`, add the title again with `--replace`. The picture is encoded again. A title that was added before
the update keeps its old colours until you do that.

## add refuses a title

Nothing is queued then.

- **`already exists without a matching publication receipt`**: the output folder has a file of that name that xdis2 did
  not make, or that was changed since. Move it, or choose another folder or name.
- **`job 3 already publishes to …`**: the same file was added before with other settings. If it is finished, use
  [`--replace`](guides/library.md#encode-a-title-again). If not, it keeps the settings that it was added with.

## doctor says failed

| Line | What is wrong | What to do |
|---|---|---|
| `reachable` | ssh does not work | `ssh workstation1 true` must work on the coordinator without a question. Log in once by hand to accept the machine's key |
| `agent` | xdis2 does not start there, or is another build | `xdis2 fleet upgrade workstation1`. If that is no help, check `agent`, `xs` and `scratch` in [hosts.toml](reference/hosts-toml.md#hostxdis) |
| `runtime` | No runtime, or another one | `xdis2 runtime push workstation1` |
| `FFmpeg` | Another FFmpeg than on the coordinator | The same. If `[tools]` names an FFmpeg of your own, all machines need that one |
| `scratch` | The disk is full, or the folder cannot be read | Make room, or change `scratch` |
| `push` | A copy to the machine failed | Check the rights of the scratch folder, and `xs` in hosts.toml |
| `encode` | The two seconds could not be encoded | Usually `vspipe` is missing there. The line has the message |
| `pull` | The copy back failed | As for `push`, and check the room on the coordinator |

Later checks need the earlier ones, so begin with the first that failed.

## The coordinator does not answer

- `systemctl --user status xdis2.service` shows its last messages, if you installed the service.
- Encodes on the machines carry on without it. The next start finds them.
- **"stop the coordinator first"**: `systemctl --user stop xdis2.socket xdis2.service`.
- **After an update**, restart it, so that the program and the coordinator are the same version.

## Report a fault

Open an [issue](https://github.com/s4njee/xcaliburv2/issues) with:

- what you did and what you expected
- `xdis2 --version`, and the message
- the output of `xdis2 doctor` and `xdis2 job show`

**Read it before you send it.** These outputs contain the names of your machines, folders and videos, and the issue is
public. A recording of `xdis2 events --json` contains them too.

---

[Questions](faq.md) · [All pages](README.md)
