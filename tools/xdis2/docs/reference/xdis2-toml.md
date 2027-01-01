# xdis2.toml: the settings file

Queues, profiles, folders to watch and the tools of the coordinator. It is `~/.config/xcalibur/xdis2.toml` on the
coordinator, unless `--config` or `XCAL_XDIS2_CONFIG` names another file. Every key is optional, and so is the file.
The machines are in [hosts.toml](hosts-toml.md).

The coordinator reads the file again a moment after you save it. A misspelled key or a wrong value is an error:
nothing changes, and `xdis2 fleet` says what is wrong.

```toml
[fleet]
coordinator_scratch = "/fast-disk"
backup = "/other-disk/xdis2"

[queue.tv]
open = 3
profile = "tv"

[profile.tv]
video = { crf = 23, preset = 4, deinterlace = "auto" }
audio = { mode = "opus", stereo_kbps = 192, surround_kbps = 384 }
subtitles = { mode = "copy" }
track_names = "clean"
```

## Which value counts

A title's settings are put on top of each other, one key at a time. The last one that has a key wins:

1. the defaults on this page
2. **one** profile: the one of `--profile`, else of the recipe, else of the queue
3. the recipe's own `video`, `audio`, `subtitles`, `track_names` and `output_name`

With `--vmaf`, the CRF that the samples give goes on top of that.

The settings are read when you add a title. A later change in this file counts for titles that you add after it.

## `[fleet]`

| Key | Default | Meaning |
|---|---|---|
| `coordinator_scratch` | `~/.cache/xcalibur/xdis2` | The folder for work files on the coordinator. Use a fast disk. Counts when the coordinator starts |
| `mux_host` | the coordinator | The name of the machine that collects the parts of an episode and joins them |
| `backup` | `backups` beside the ledger | The folder for the daily copies of the ledger, on another disk if you can. It must exist |
| `max_watts` | no limit | The most power that all machines together may draw. Each machine needs a [sensor](#sensor) or another reading of its power |

## `[queue.NAME]`

The settings for a queue, **taken when the queue is made**, which the first title you add to it does. After that the
queue keeps its own settings, and you change them with `xdis2 queue set tv open=2`. `xdis2 queue show tv --json` prints them all.

A name has letters, digits, `-` and `_`. Titles that you add without `--queue` go to the queue `default`.

| Key | Default | Meaning |
|---|---|---|
| `priority` | `0` | The queue with the higher number always goes first. It can be negative |
| `weight` | `1` | The share among queues of the same priority: 3 gets three times as much as 1. At least 1 |
| `open` | `1` | How many of its episodes are in progress at once. At least 1 |
| `prepare_ahead` | `1` | How many more episodes are indexed, and copied where that is needed, before their turn |
| `hosts` | all | The machines it may use: `["workstation1", "main"]` |
| `profile` | none | The profile for its titles that name none. The profile must exist |

## `[profile.NAME]`

A profile has the settings of an encode under a name. The same keys stand in a [recipe](recipes.md) without the
`profile.NAME` part.

The last column is for finished episodes that you add again with other settings and `--replace`. **New**: the video is
encoded again. **Kept**: the finished video is taken as it is.

### `video`

| Key | Default | Values and meaning | Video |
|---|---|---|---|
| `crf` | `23` | 0 to 63. The quality: lower is better and larger | New |
| `preset` | `4` | 0 to 12. SVT-AV1's speed: lower is slower and compresses better | New |
| `deinterlace` | `"auto"` | `"auto"`: QTGMC for interlaced sources only. `"qtgmc"`: always. `"none"`: never | New |
| `crop` | `"none"` | `"auto"`: black bars go when they are the same all through the file. `plan` says why bars stay | New |
| `height` | the source's | An even number from 144 to 4320. A higher picture is made this high, a lower one stays. It counts for the whole picture with its bars: a wide film without them becomes 1920x800 with `1080` | New |
| `denoise` | `"none"` | `"light"`, for old film. Grain goes with the noise | New |
| `dolby_vision` | `"keep"` | `"keep"`: Dolby Vision 7.6, 8.1 and 8.4 become profile 10 in the joined file. `"drop"`: only HDR10 or HLG stays | Kept |
| `script` | none | A VapourSynth script of your own, such as `"~/xdis2/clean.vpy"`. It gets the source as `clip` and changes that variable. It must keep the size, the rate and the number of frames | New |
| `pixel_format` | the source's | `"yuv420p"` (8 bits) or `"yuv420p10le"` (10 bits). Without it, QTGMC gives 10 bits | New |
| `svt_av1_params` | none | More SVT-AV1 settings, such as `"tune=0:film-grain=10"`. `crf`, `preset` and `lp` have keys of their own and are refused here | New |
| `chunk_seconds` | `100` | 5 to 600. The length of a chunk | New |
| `lp` | `3` | 1 to 6. The encoder's level of parallelism: more threads and memory for each chunk. A machine can have [its own](hosts-toml.md#hostxdis) | Kept |
| `schedule` | `"chunks"` | `"chunks"`: a file is split over all machines. `"files"`: each file is encoded in one piece, on one machine | New |
| `settings_tag` | `false` | `true` writes the encoder's settings to the video track, as `XDIS_ENCODE_SETTINGS` | New |

There is a keyframe every 10 seconds. With `svt_av1_params`, the encoder chooses the interval, unless you set `keyint`
there too.

### `audio`

| Key | Default | Values and meaning |
|---|---|---|
| `mode` | `"opus"` | `"opus"`, `"copy"` (as the source has it) or `"none"` |
| `tracks` | all | The tracks to keep, counted from 0 within the audio tracks: `[0, 2]` |
| `mono_kbps` | `128` | 6 to 256. The bitrate of a track with one channel |
| `stereo_kbps` | `256` | 6 to 512. The bitrate of a track with two channels |
| `surround_kbps` | `512` | 6 to 768. The bitrate of a track with more channels |

### `subtitles`

| Key | Default | Values and meaning |
|---|---|---|
| `mode` | `"copy"` | `"copy"`, `"tesseract"` (picture subtitles become text, text is copied) or `"none"` |
| `tracks` | all | The tracks to keep, counted from 0 within the subtitle tracks |
| `prefer_text` | `false` | `true` leaves out the picture subtitles when the source has text ones. Only with `mode = "tesseract"` |
| `style` | `"plain"` | `"roboto"`: text subtitles in white Roboto with a black outline, as ASS with the font in the file. Languages that Roboto has no letters for stay plain |

### Beside them

| Key | Default | Values and meaning |
|---|---|---|
| `track_names` | `"source"` | `"clean"` names audio tracks and the subtitles that were read `English 5.1` in place of the disc's own titles, and marks commentary and subtitles for the hearing impaired |
| `output_name` | `{stem}.av1.mkv` | A [pattern for file names](recipes.md#name-patterns) |

With these, and with everything in `audio` and `subtitles`, the video is kept.

An episode that is queued but not finished keeps the settings that it was added with. Adding it again with others is
refused.

## `[tools]`

Where the coordinator finds its tools. You need this only when they are not in the [runtime](files.md#on-every-machine).
Each value is a path or the name of a program; `~/` is your home folder. Without a key, xdis2 looks in the runtime,
and then on the `PATH`.

| Key | Default | Meaning |
|---|---|---|
| `runtime` | `~/.local/share/xdis-runtime` | The runtime's folder |
| `ffmpeg`, `ffprobe`, `vspipe` | the runtime's | These programs |
| `ocr_python` | the runtime's, or `python3` | A Python with NumPy, OpenCV and Pillow, which reads picture subtitles |
| `tessdata` | Tesseract's own | The folder with Tesseract's language models |

A recipe can have the same table for one title.

## `[[watch]]`

A folder whose new files are queued by `xdis2 watch`. Write the table once for each folder.

```toml
[[watch]]
folder = "/media/incoming"
output = "/media/encodes"
queue = "tv"
```

| Key | Default | Meaning |
|---|---|---|
| `folder` and `output` | | The folder to watch, and the one for finished files, which must be outside of it |
| `recipe` | | Or a recipe, whose `input` is watched. Then without `folder` and `output` |
| `name` | the folder's | The title's name |
| `profile` | the queue's | The profile |
| `queue` | `"default"` | The queue |

## `[[sensor]]`

A command that reads something on a machine once a second, such as a power meter at the wall.

```toml
[[sensor]]
host = "workstation1"
command = ["/opt/meter/read-meter", "--json"]
```

| Key | Meaning |
|---|---|
| `host` | The machine that runs it |
| `command` | The program and its arguments, as a list. No shell reads them |

The command has 800 ms to write one object, such as `{"label":"Wall power","value":147.2,"unit":"W"}`. A reading in `W`
counts as the power of the whole machine.

---

[All pages](../README.md)
