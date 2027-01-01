# Quality, size and picture

xdis2 encodes at a constant quality, like the RF slider of HandBrake. You choose how good it looks, and the size follows.

- **`crf`** is the quality, 0 to 63. Lower is better and larger. Six less makes a file roughly twice as large. The default is 23.
- **`preset`** is the time that the encoder takes, 0 to 12. Lower is slower, and makes a smaller file of the same
  quality. The default is 4.

```toml
[profile.film]
video = { crf = 20, preset = 4 }
```

If you do not want to choose, `xdis2 setup` offers three qualities. The rest of this page is for when you do.

> [!NOTE]
> The numbers in the outputs below are invented and only show the form. They will be replaced by those of a real film.

## Choose with your own eyes

`compare` encodes short samples of one file with several settings:

```bash
xdis2 compare film.mkv --crf 18,22,26,30
```

```text
  #  CRF  GRAIN  WHOLE FILE, ESTIMATED        VMAF     FPS
  1   18      0  9.8 GiB ± 1.6 GiB            97.6    21.4
  2   22      0  6.4 GiB ± 1.1 GiB            96.3    23.0
  3   26      0  4.1 GiB ± 720 MiB            94.4    24.9
  4   30      0  2.7 GiB ± 490 MiB            91.8    26.3
```

The samples are a dark, a bright, a moving and a grainy place of the film. They are also put into a folder,
`film-compare`, with one video for each place and a chapter for each setting, in the order of the table. Jump between
the chapters on the screen where you will watch, and take the highest CRF that you cannot tell from the first.

`--save film` asks for the number of the best row, and writes it into that profile. The samples go ahead of all queues,
so this works while the fleet is busy.

**VMAF** guesses how much a viewer would notice, from 0 to 100. Differences below about 2 are hard to see. It was not
made for HDR, and it counts added film grain as damage.

## Know the size before you start

```bash
xdis2 plan --estimate -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

It encodes 12 samples of 10 seconds, from up to four of the files, and says what to expect of all together:

```text
  expected: 28.4 GiB ± 3.9 GiB together, 2.8 GiB a file
```

## Name the quality, and let xdis2 find the CRF

```bash
xdis2 add --vmaf 95 -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

It tries several CRFs on samples and takes the highest one that reaches the score. All files of the title get the same,
also those that you add later.

With `--max-size 2G` it goes higher until no file is expected to be larger than that. That is a limit by samples, not a
promise. xdis2 cannot make a file of an exact size.

## Picture settings

They all go into `video` of a profile or recipe. The [reference](../reference/xdis2-toml.md#video) has every value.

| You have | Setting | |
|---|---|---|
| Interlaced video, from a DVD or TV | `deinterlace = "auto"`, the default | QTGMC makes full pictures at twice the rate of frames. It is slow and needs more memory |
| Black bars | `crop = "auto"` | They go when they are the same all through the file. `plan` says why they stay. Copied Blu-ray subtitles move with the picture |
| 4K, and a smaller screen | `height = 1080` | Smaller pictures stay as they are. Nothing is ever made larger |
| Noisy old film | `denoise = "light"` | Fine grain goes with the noise |
| Film with grain that you like | `svt_av1_params = "film-grain=8"` | The encoder takes the grain out and the player adds similar grain. Compare with `--film-grain 0,8,16` |
| 8-bit video with bands in the sky | `pixel_format = "yuv420p10le"` | 10 bits in the output |

## Your own filter

`script` names a VapourSynth script. It gets the source in the variable `clip`, and changes it:

```python
clip = vs.core.std.Median(clip)
```

```toml
[profile.old-film]
video = { crf = 20, script = "~/xdis2/clean.vpy" }
```

It must keep the size, the rate and the number of frames, and `plan` checks that. The text is taken when you add the
title, so a later change of the script counts for later titles. Its plugins must be in the runtime of every machine.
A script is a program that runs on all your machines: use only one that you trust.

## HDR and Dolby Vision

| Source | Result |
|---|---|
| HDR10, HLG | Kept, in 10 bits, with the data on the mastering display and the light levels |
| HDR10+ | HDR10. The data for each scene is dropped |
| Dolby Vision 8.1 and 8.4 | Kept, as AV1's Dolby Vision 10.1 and 10.4. Players without Dolby Vision show the HDR10 or HLG picture |
| Dolby Vision 7.6, from UHD discs | Kept as 10.1, without the enhancement layer. `plan` says so |
| Dolby Vision 8.2, which has an SDR layer, and AV1 with Dolby Vision | The picture without the Dolby Vision data |
| Dolby Vision profile 5, as many streams have it | Refused. It has no layer that a normal player shows correctly |

Each frame's Dolby Vision data goes into the joined file, and xdis2 reads it back from there. The encoded picture is
the same with and without it. Black bars that are cropped are taken out of the data too. Your player and TV must know
Dolby Vision in AV1 (profile 10), which fewer do than in HEVC; others show HDR10.

With `dolby_vision = "drop"` the file is plain HDR10 or HLG. A deinterlaced video never keeps Dolby Vision.

HDR is not turned into SDR.

---

Next: [Subtitles](subtitles.md) · [All pages](../README.md)
