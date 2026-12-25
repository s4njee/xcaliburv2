# Coming from HandBrake

xdis2 does one thing that HandBrake does not: it encodes one file on several computers. With one computer or a few files,
stay with HandBrake. It is simpler, and it can do more.

## The same things under other names

| In HandBrake | In xdis2 |
|---|---|
| RF (constant quality) | `crf`, on the same scale as HandBrake's SVT-AV1 encoder. Lower is better and larger |
| Encoder preset | `preset`, also SVT-AV1's scale. Lower is slower and compresses better |
| A saved preset | A **profile** in `xdis2.toml` |
| The queue | A **queue**. You can have several, for example `tv` and `films` |
| Start Encode | `xdis2 add` |
| Preview | `xdis2 compare`, with samples in several qualities |
| The Summary tab | `xdis2 plan` |
| Deinterlace | `deinterlace = "auto"`: QTGMC, for interlaced sources only |
| Cropping: Automatic | `crop = "auto"`. The default is none |
| Resolution limit | `height = 1080` |
| Audio and Subtitles tabs | `audio` and `subtitles` in a profile or recipe |
| Advanced options | `svt_av1_params` |
| Simultaneous encodes | **Slots**: how many pieces a machine encodes at once |

## A preset as a profile

A HandBrake preset with SVT-AV1 10-bit, RF 24, preset 5, automatic cropping, a limit of 1080p, the first audio track in
Opus with 192 kbit/s and all subtitles becomes this, in `~/.config/xcalibur/xdis2.toml`:

```toml
[profile.tv]
video = { crf = 24, preset = 5, pixel_format = "yuv420p10le", crop = "auto", height = 1080 }
audio = { mode = "opus", tracks = [0], stereo_kbps = 192 }
subtitles = { mode = "copy" }
```

Use it with `-p tv`, or for all titles of a queue: `xdis2 queue set tv profile=tv`. Every key is in the
[reference](reference/xdis2-toml.md#profilename).

## What is different

- **You type commands.** There is a [monitor](guides/monitor.md) to watch and control the work, and no window to choose
  files in.
- **It works in the background.** You can close the terminal.
- **Bitrates of audio are for the whole track,** and a surround track has its own: `surround_kbps`.
- **Audio is not mixed down.** A 5.1 track stays 5.1.
- **All tracks are kept** unless you choose some.
- **A file that cannot be encoded correctly is refused** before anything starts.

## What is missing

AV1 is the only codec, and only MKV files are made. There are no encoders on a graphics card, no subtitles burned into
the picture, no exact file size, no Dolby Vision, and no files with a variable frame rate.
The README has [the whole list](../README.md#what-it-cannot-do).

---

Next: [Install](install.md) · [All pages](README.md)
