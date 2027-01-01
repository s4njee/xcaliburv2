# Titles and names

A *title* is what you add at once: a film, a season or a whole show. Look at it first, then start it with the same words:

```bash
xdis2 plan -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

```bash
xdis2 add -o /media/encodes/My-Show "/media/rips/My Show/Season 01"
```

You can give files, folders or [recipes](#when-to-write-a-recipe), several at once. Adding a folder again is safe: what
is queued or finished is not added twice, so you can do it when new episodes have arrived.

## Read the plan

```text
My Show  →  /media/encodes/My-Show
  My.Show.S01E01.Pilot.1080p.mkv
    → My.Show.S01E01.Pilot.1080p.av1.mkv
      1080p → 1080p23.98, 27 chunks, Opus 384k 5.1, copy pgs_subtitle
```

| Part | Meaning |
|---|---|
| `My Show  →  /media/…` | The title, and the folder for its files |
| `My.Show.S01E01…` | A source, and below it the name of its new file. `(exists)` means that the name is taken |
| `1080p → 1080p23.98` | The picture before and after, with the frame rate. `1080i` is interlaced, and `QTGMC` says that it is deinterlaced |
| `HDR10`, `HLG` | It stays HDR |
| `Dolby Vision 8.1 to 10.1` | Its Dolby Vision is kept, as the profile for AV1 |
| `cropped to …`, `scaled to …`, `denoised`, `filtered by …` | What happens to the picture |
| `drops …` | What cannot be kept, such as the enhancement layer of Dolby Vision |
| `27 chunks` | The number of pieces that are shared out |
| `Opus 384k 5.1 + copy ac3` | The audio tracks, in their order |
| `copy pgs_subtitle + OCR eng` | The subtitle tracks. `OCR` means that pictures are read as text |

A file that cannot be encoded says `refused:` and why. `add` then queues nothing of what you gave it, so repair the file
or leave it out. [Troubleshooting](../troubleshooting.md#plan-refuses-a-file) has the reasons.

## Choose tracks

All audio and subtitle tracks are kept, unless a profile or a recipe chooses some. They count from 0, each kind on its
own. This keeps the first audio track, and the first and third subtitles:

```toml
[profile.english]
audio = { tracks = [0] }
subtitles = { tracks = [0, 2] }
```

`plan` refuses a file that does not have such a track. With `track_names = "clean"`, audio tracks get names such as
`English 5.1` in place of what the disc calls them.

## When to write a recipe

A folder and a profile are enough for most titles. Write a [recipe](../reference/recipes.md) when one title needs
something of its own, or when you will want the same again:

```toml
name = "My Film"
input = ["/media/rips/my-film/title_t00.mkv"]
output = "/media/encodes/films"
video = { crf = 20 }
audio = { tracks = [0] }

[output_names]
"title_t00.mkv" = "My Film (2024).mkv"
```

```bash
xdis2 plan my-film.toml
```

It starts from the queue's profile, or from the one you name with `profile = "…"`, and changes only what it says.

## Name the files of a season

Without a pattern, a file keeps the name of its source, with `.av1.mkv` at the end. A pattern builds a new one from parts
of the source's name:

```toml
name = "My Show, season 1"
input = ["/media/rips/My Show/Season 01"]
output = "/media/encodes/My-Show"
output_name = "{title}.S{season:02}E{episode:02}.{episode_name}.{height}p.AV1.mkv"
```

`My.Show.S01E04.The.Fourth.1080p.BluRay.mkv` becomes `My.Show.S01E04.The.Fourth.1080p.AV1.mkv`. The
[reference](../reference/recipes.md#name-patterns) has all fields. `output_name` can also stand in a profile.

## Files from a disc: title_t03.mkv

Such names do not say which episode they are. `names` finds out:

```bash
xdis2 names --show "My Show" --season 2 -p tv -o /media/encodes/tv /media/rips/disc1 /media/rips/disc2
```

It gets the list of the season from [TVmaze](https://www.tvmaze.com) and compares it with the order of your files and
their lengths. Extras are left out. Then it shows its proposal, and after your `y` writes a recipe.

**Check the list before you say yes.** Episodes of the same length can be told apart only by their order, and some discs
have another order. A `?` marks a length that does not fit. You can correct the names in the recipe afterwards.

- Name the discs in their order. If the first one starts later in the season, say so with `--from 5`.
- Only the name of the show goes to TVmaze, nothing about your files.
- If it finds another show of the same name, give the number from the show's address at TVmaze: `--show 1234`.

---

Next: [Quality and picture](quality.md) · [All pages](../README.md)
