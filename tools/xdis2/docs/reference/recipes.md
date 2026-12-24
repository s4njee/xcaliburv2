# Recipes and name patterns

A recipe is a small file for one title: a show, a season or a film. It says which files belong to it, where they go, and
what is different from the profile. `plan`, `add` and `compare` take it in place of files and folders:

```bash
xdis2 plan my-show.toml
```

```toml
name = "My Show, season 1"
input = ["/media/rips/My Show/Season 01"]
output = "/media/encodes/My-Show"
output_name = "{title}.S{season:02}E{episode:02}.{height}p.AV1.mkv"
profile = "tv"
video = { crf = 20 }
audio = { tracks = [0] }
```

## Keys

| Key | | Meaning |
|---|---|---|
| `name` | required | The title's name, in one line |
| `input` | required | Files and folders, as a list |
| `output` | required | The folder for the finished files |
| `profile` | | A profile of [xdis2.toml](xdis2-toml.md#profilename), on which the rest goes. Without it, the queue's |
| `video`, `audio`, `subtitles`, `track_names` | | Settings that differ from the profile, with [the same keys](xdis2-toml.md#profilename) |
| `output_name` | | A pattern for the names of finished files, see below |
| `[output_names]` | | The whole name for single files: `"title_t00.mkv" = "My Film (2024).mkv"`. It wins over `output_name` |
| `[names]` | | A better name for a source, which `output_name` then reads: `"title_t03.mkv" = "My.Show.S01E04.The.Fourth"`. When two discs have files of the same name, write more of the path: `"disc2/title_t03.mkv"`. `xdis2 names` writes this table |
| `[tools]` | | The tools for this title, as in [xdis2.toml](xdis2-toml.md#tools) |

A path that does not start with `/` is read from the recipe's own folder. A key that a recipe does not know is an error.

## Name patterns

`output_name` is a file name with fields in braces. It must end in `.mkv`, and it must not start with a dot or have a `/`.

| Field | Where it comes from | Example |
|---|---|---|
| `{title}` | The source's name, up to the season and episode. Without those, up to the resolution or a word such as `BluRay` | `My.Show` |
| `{season}`, `{episode}` | `S01E04` in the source's name | `1`, `4` |
| `{episode_name}` | The source's name after `S01E04`, up to the resolution or a word such as `BluRay` | `The.Fourth` |
| `{height}` | The height of the finished picture. Bars that were cropped still count, so a wide film stays `1080` | `1080` |
| `{channels}` | The first audio track that is kept | `5.1` |
| `{stem}` | The whole name of the source without its ending | `My.Show.S01E04.The.Fourth.1080p` |

`{season:02}` fills a number up with zeros to two digits. No other format exists.

With the source `My.Show.S01E04.The.Fourth.1080p.BluRay.mkv`:

| Pattern | Result |
|---|---|
| none | `My.Show.S01E04.The.Fourth.1080p.BluRay.av1.mkv` |
| `{title}.S{season:02}E{episode:02}.{height}p.AV1.mkv` | `My.Show.S01E04.1080p.AV1.mkv` |
| `{title}.{season}x{episode:02}.{episode_name}.{channels}.mkv` | `My.Show.1x04.The.Fourth.5.1.mkv` |

When a pattern needs a field that the source's name does not have, `plan` refuses the file and says which one. Put the
missing name into `[names]`, or let [`xdis2 names`](../../QUICKSTART.md#use-a-recipe-for-anything-special) find it.

---

[All pages](../README.md)
