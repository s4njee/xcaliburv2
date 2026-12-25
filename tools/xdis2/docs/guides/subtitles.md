# Subtitles

| You want | In the profile or recipe |
|---|---|
| Everything as it is (the default) | `subtitles = { mode = "copy" }` |
| Text in place of pictures | `subtitles = { mode = "tesseract" }` |
| Only the text ones, when there are any | `subtitles = { mode = "tesseract", prefer_text = true }` |
| None | `subtitles = { mode = "none" }` |

The subtitles of a Blu-ray are pictures. Every player can show them, but only as they are. Text is smaller, can be
searched, and looks as you like. The price is that it is read by a program, which makes a mistake now and then.
Subtitles cannot be burned into the picture.

## Install what reads them

The coordinator reads the pictures. [Tesseract](https://github.com/tesseract-ocr/tesseract) and the model of the language
must be installed there. `plan` says when something is missing, with the command that gets it.

A second reader finds the mistakes of the first. It downloads its models, about once:

```bash
./scripts/install-ocr.sh
```

You need a language tag on the track. Without one, the reader does not know what to look for, and the file is refused.

## Two looks

`style = "plain"` makes SRT, and your player chooses the look. `style = "roboto"` makes ASS in white Roboto with a black
outline, with the font inside the file, so that it looks the same everywhere. It counts for all text subtitles. Languages
that Roboto has no letters for, such as Japanese or Arabic, stay plain.

## Correct what was read wrongly

xdis2 keeps a list of lines that it is not sure of: where the two readers disagree, or a word is in no dictionary. The
job number is in `xdis2 job list`.

**1. Look at them**, each with its picture, in a browser:

```bash
xdis2 job doubts 12 --html > doubts.html
```

Without `--html` they are printed in the terminal.

**2. Correct a line** by its time, with one argument for each row. An empty one, `""`, removes the subtitle:

```bash
xdis2 job correct 12 0:12:03.5 "Where have you been?" "I was worried."
```

**3. Make the file again** with your corrections. The picture and the sound are copied, so this takes minutes:

```bash
xdis2 redo subtitles 12
```

If the episode is not finished yet, leave out step 3: the correction is used when its subtitles are read.

The old file goes to the trash, or to the folder of `--keep-old`. Your corrections stay, also when you read the subtitles
again later. For step 3 the source must still be there, unchanged.

## A whole season again

When a new version of xdis2 reads better, give the title in place of a number:

```bash
xdis2 redo subtitles "My Show, season 1"
```

Episodes without subtitles that were read are left alone. To change from copied pictures to text, change the profile and
[add the title again](library.md#encode-a-title-again) with `--replace`. The video is kept then, too.

---

Next: [Finished files](library.md) · [All pages](../README.md)
