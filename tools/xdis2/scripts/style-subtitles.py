#!/usr/bin/env python3
"""Give the text subtitles of published episodes the look of Crunchyroll's: ASS, Roboto Medium,
white with a black outline (a little thinner than theirs), with the fonts in the file.

    scripts/style-subtitles.py JOB.json [--only S07E01,...] [--replace] [--follow] [--work DIR]
                               [--new-reader]

JOB.json needs `input` (the sources), `output` (the folder) and `output_names` (source name to
published name); the options are those of repair-subtitles.py. An episode whose picture subtitles
that script has not read again yet is left for later, unless --new-reader says that the ocr.py of
2026-12-14 or later made them in the first place. Give each show its own --work folder. A file takes the place of the published one only
when its video and audio packets, track names, flags and chapters, and the words and times of every
subtitle are the same. The old text is kept in the work folder.

JOB.json may name subtitle tracks, by their place among the subtitles, and those names are then the
only ones that change: "subtitle_names": {"S05E01": {"13": "Spanish (Commentary)"}}. The commentary and
hearing-impaired flags of a named track follow its name, and if that takes the default track out of the
running, the next plain one in its language is the default. "audio_languages": {"S02E11": {"0": "eng"}}
does the same for the language of an audio track.
"""
import argparse
import importlib.util
import json
import os
import re
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('repair', HERE / 'repair-subtitles.py')
repair = importlib.util.module_from_spec(spec)
spec.loader.exec_module(repair)
run, probe, FFMPEG = repair.run, repair.probe, repair.FFMPEG

FONTS = HERE.parent / 'assets/fonts'
NOTO, CJK = Path('/usr/share/fonts/noto'), Path('/usr/share/fonts/noto-cjk/NotoSansCJK-Medium.ttc')
OUTLINE = 4.5  # at 1080p; Crunchyroll's is about 6
# Scripts Roboto has no letters for: the font, its number in a collection, its name, and the size
# at which its letters are as big as Roboto's at 78.
OTHER = {
    'ara': (NOTO / 'NotoSansArabic-Medium.ttf', 0, 'Noto Sans Arabic Med', 128),
    'heb': (NOTO / 'NotoSansHebrew-Medium.ttf', 0, 'Noto Sans Hebrew Medium', 80),
    'tha': (NOTO / 'NotoSansThai-Medium.ttf', 0, 'Noto Sans Thai Med', 89),
    'hin': (NOTO / 'NotoSansDevanagari-Medium.ttf', 0, 'Noto Sans Devanagari Medium', 113),
    'jpn': (CJK, 0, 'Noto Sans CJK JP Medium', 86),
    'kor': (CJK, 1, 'Noto Sans CJK KR Medium', 86),
    'chi': (CJK, 2, 'Noto Sans CJK SC Medium', 86),
    'chi-traditional': (CJK, 3, 'Noto Sans CJK TC Medium', 86),
}
HEADER = '''[Script Info]
ScriptType: v4.00+
PlayResX: 1920
PlayResY: 1080
WrapStyle: 0
ScaledBorderAndShadow: yes
YCbCr Matrix: TV.709

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, \
Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, \
Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,{font},{size},&H00FFFFFF,&H000000FF,&H00000000,&H00000000,\
0,0,0,0,100,100,0,0,1,{outline},0,2,60,60,60,{encoding}

[Events]
'''


def styled(published, streams, work):
    """An ASS file per subtitle track, and the fonts they name."""
    command = [FFMPEG, '-nostdin', '-v', 'error', '-xerror', '-y', '-i', published]
    for i in range(len(streams)):
        command += ['-map', f'0:s:{i}', '-c', 'copy', work / f'old-{i}.srt']
        command += ['-map', f'0:s:{i}', '-c', 'ass', work / f'plain-{i}.ass']
    run(*command)
    texts, letters = [], {}
    for i, stream in enumerate(streams):
        tags = stream.get('tags', {})
        key = tags.get('language', 'und')
        if key == 'chi' and 'traditional' in tags.get('title', '').lower():
            key = 'chi-traditional'
        plain = work / f'plain-{i}.ass'
        events = plain.read_text().split('[Events]\n', 1)[1].replace('\r', '')
        font, size = 'Roboto Medium', 78
        if key in OTHER:
            _, _, font, size = OTHER[key]
            letters.setdefault(key, set()).update(events)
        # -1 lets libass read each line's direction from its letters.
        header = HEADER.format(font=font, size=size, outline=OUTLINE,
                               encoding=-1 if key in ('ara', 'heb') else 1)
        text = work / f'{i}.ass'
        text.write_text(header + events)
        plain.unlink()
        texts.append(text)
    fonts = [FONTS / 'Roboto-Medium.ttf', FONTS / 'Roboto-MediumItalic.ttf']
    for key, used in letters.items():
        path, number, _, _ = OTHER[key]
        kind = 'otf' if path == CJK else 'ttf'
        font = work / f'{path.stem}{f"-{key}" if path == CJK else ""}.{kind}'
        wanted = work / 'letters.txt'
        wanted.write_text(''.join(sorted(used)))
        run('uvx', '--from', 'fonttools==4.60.1', 'pyftsubset', path, f'--font-number={number}',
            f'--text-file={wanted}', '--layout-features=*', '--name-IDs=*', '--notdef-outline',
            f'--output-file={font}')
        wanted.unlink()
        fonts.append(font)
    return texts, fonts


def join(published, info, streams, texts, fonts, part):
    command = [FFMPEG, '-nostdin', '-v', 'error', '-xerror', '-y', '-i', published]
    for text in texts:
        command += ['-i', text]
    command += ['-map', '0:v', '-map', '0:a']
    for n in range(len(texts)):
        command += ['-map', f'{n + 1}:s:0']
    command += ['-map_metadata', '0', '-map_chapters', '0', '-c', 'copy']
    for n, s in enumerate(s for s in info['streams'] if s['codec_type'] == 'audio'):
        if language := s.get('tags', {}).get('language'):
            command += [f'-metadata:s:a:{n}', f'language={language}']
    for n, s in enumerate(streams):
        for key in ('language', 'title'):
            if key in s.get('tags', {}):
                command += [f'-metadata:s:s:{n}', f'{key}={s["tags"][key]}']
        flags = '+'.join(k for k, on in s['disposition'].items() if on)
        command += [f'-disposition:s:{n}', flags or '0']
    for n, font in enumerate(fonts):
        kind = 'application/vnd.ms-opentype' if font.suffix == '.otf' else 'application/x-truetype-font'
        command += ['-attach', font, f'-metadata:s:t:{n}', f'mimetype={kind}',
                    f'-metadata:s:t:{n}', f'filename={font.name}']
    run(*command, '-avoid_negative_ts', 'disabled', '-f', 'matroska', part)


def words(path, streams, work):
    """Every track's cues: start in ms, and the text without markup."""
    found = []
    command = [FFMPEG, '-nostdin', '-v', 'error', '-i', path]
    names = [work / f'{n}.words' for n in range(len(streams))]
    for n, name in enumerate(names):
        command += ['-map', f'0:s:{n}', '-c', 'srt', '-f', 'srt', '-y', name]
    run(*command)
    for name in names:
        cues = repair.cues(name.read_text().replace('\r', ''))
        found.append([(at, re.sub(r'<[^>]*>|\{[^}]*\}|\s+', '', text)) for at, text in cues])
        name.unlink()
    return found


def same_tracks(info):
    """Like repair.tracks, but for the subtitles' format and the fonts."""
    streams = []
    for s in info['streams']:
        if s['codec_type'] == 'subtitle':
            # mkvmerge's counts of the old text's bytes are left out of the new file.
            tags = {k: v for k, v in s.get('tags', {}).items()
                    if not k.startswith(('BPS', 'DURATION', 'NUMBER_OF_', '_STATISTICS_'))}
            s = {**s, 'codec_name': 'text', 'tags': tags}
        if s['codec_type'] != 'attachment':
            streams.append(s)
    return repair.tracks({**info, 'streams': streams})


def check(published, info, streams, fonts, part, work):
    made = probe(part)
    if same_tracks(info) != same_tracks(made):
        raise RuntimeError('a track, its name or a chapter would change')
    if [s['tags']['filename'] for s in made['streams'] if s['codec_type'] == 'attachment'] != [
            f.name for f in fonts]:
        raise RuntimeError('a font is missing')
    # Stream by stream: how video and audio alternate in the file may change.
    stream = lambda line: line.split(',')[0]
    if sorted(repair.packets(published).splitlines(), key=stream) != sorted(
            repair.packets(part).splitlines(), key=stream):
        raise RuntimeError('a video or audio packet would change')
    for n, (a, b) in enumerate(zip(words(published, streams, work), words(part, streams, work))):
        a, b = ([c for c in track if c[1]] for track in (a, b))
        # ASS counts hundredths of a second, so order can change within one.
        if len(a) != len(b) or sorted(t for _, t in a) != sorted(t for _, t in b) or any(
                abs(x[0] - y[0]) > 10 for x, y in zip(a, b)):
            raise RuntimeError(f'subtitle track {n} would change its words or times')


def named(info, names, languages):
    """The probe with the subtitle names and audio languages that JOB.json asks for."""
    streams, place = [], {'subtitle': 0, 'audio': 0}
    for s in info['streams']:
        kind = s['codec_type']
        if kind == 'subtitle' and (title := names.get(str(place[kind]))):
            s = {**s, 'tags': {**s.get('tags', {}), 'title': title}, 'disposition': {
                **s['disposition'], 'comment': int('commentary' in title.lower()),
                'hearing_impaired': int('SDH' in title)}}
        if kind == 'audio' and (language := languages.get(str(place[kind]))):
            s = {**s, 'tags': {**s.get('tags', {}), 'language': language}}
        if kind in place:
            place[kind] += 1
        streams.append(s)
    for kind, asked in (('subtitle', names), ('audio', languages)):
        if unknown := [n for n in asked if not n.isdigit() or int(n) >= place[kind]]:
            raise RuntimeError(f'has no {kind} track {", ".join(unknown)} to name')
    subtitles = [n for n, s in enumerate(streams) if s['codec_type'] == 'subtitle']
    plain = lambda s: not s['disposition']['comment'] and not s['disposition']['hearing_impaired']
    for place, n in enumerate(subtitles):
        old = streams[n]
        if str(place) in names and old['disposition']['default'] and not plain(old):
            language = old.get('tags', {}).get('language')
            new = next((m for m in subtitles if plain(streams[m])
                        and streams[m].get('tags', {}).get('language') == language), None)
            if new is not None:
                for m, on in ((n, 0), (new, 1)):
                    streams[m] = {**streams[m], 'disposition': {**streams[m]['disposition'], 'default': on}}
    return {**info, 'streams': streams}


def style(published, work, options, names, languages):
    info = named(probe(published), names, languages)
    streams = [s for s in info['streams'] if s['codec_type'] == 'subtitle']
    if not streams or all(s['codec_name'] == 'ass' for s in streams):
        return 'has nothing to style'
    if any(s['codec_name'] != 'subrip' for s in streams) or any(
            s['codec_type'] == 'attachment' for s in info['streams']):
        raise RuntimeError('has tracks this script does not know')
    episode = work.name
    if any('OCR' in s.get('tags', {}).get('title', '') for s in streams) and not options.new_reader and not (
            options.repaired / episode / 'done').exists():
        return None
    work.mkdir(parents=True, exist_ok=True)
    owner = work / 'published'  # folders are named SxxEyy, so two shows could share one
    if (work / 'old-0.srt').exists() and not (owner.exists() and owner.read_text() == str(published)):
        raise RuntimeError(f'{work} holds the old text of another file; give another --work')
    owner.write_text(str(published))
    before = published.stat()
    repair.receipts(published, before.st_size, 0, work, False)
    texts, fonts = styled(published, streams, work)
    part = (published.parent if options.replace else work) / f'.{published.name}.style-part'
    try:
        join(published, info, streams, texts, fonts, part)
        check(published, info, streams, fonts, part, work)
        size = part.stat().st_size
        if options.replace:
            with part.open('rb') as file:
                os.fsync(file.fileno())
            now = published.stat()
            if (now.st_ino, now.st_size, now.st_mtime_ns) != (before.st_ino, before.st_size, before.st_mtime_ns):
                raise RuntimeError('the published file changed meanwhile')
            part.chmod(before.st_mode & 0o7777)
            part.replace(published)
            repair.receipts(published, before.st_size, size, work, True)
            for made in [*texts, *fonts[2:]]:
                made.unlink()
        else:
            part.replace(work / published.name)
    finally:
        part.unlink(missing_ok=True)
    return f'{"styled" if options.replace else "ready"}: {len(texts)} tracks, {len(fonts)} fonts'


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('job', type=Path)
    parser.add_argument('--only', help='a comma-separated list of SxxEyy')
    parser.add_argument('--replace', action='store_true')
    parser.add_argument('--follow', action='store_true')
    parser.add_argument('--work', type=Path, default=repair.HOME / '.cache/xdis2-subtitles/style')
    parser.add_argument('--new-reader', action='store_true',
                        help='the OCRed tracks were made by the new ocr.py')
    parser.add_argument('--repaired', type=Path, default=repair.HOME / '.cache/xdis2-subtitles')
    options = parser.parse_args()
    if options.follow and not options.replace:
        parser.error('--follow needs --replace')
    job = json.loads(options.job.read_text())
    only = options.only and options.only.upper().split(',')
    waiting, tries = [], {}
    for source in map(Path, job['input']):
        episode = re.search(r'S\d\dE\d\d', job['output_names'][source.name])[0]
        if not only or episode in only:
            waiting.append((episode, source))
    while waiting:
        later = []
        for episode, source in waiting:
            published = Path(job['output']) / job['output_names'][source.name]
            started = time.monotonic()
            try:
                result = published.is_file() and style(
                    published, options.work / episode, options, job.get('subtitle_names', {}).get(episode, {}),
                    job.get('audio_languages', {}).get(episode, {}))
                tries.pop(episode, None)
            except Exception as error:
                tries[episode] = tries.get(episode, 0) + 1
                result = f'FAILED, left as it was: {error}'
            if not result or episode in tries and tries[episode] < 3:
                later.append((episode, source))
            if result:
                print(f'{time.strftime("%H:%M:%S")} {episode} {result} ({time.monotonic() - started:.0f} s)', flush=True)
        waiting = later
        if not options.follow:
            break
        if waiting:
            time.sleep(60)
    left = sorted({*tries, *(episode for episode, _ in waiting)})
    if left:
        print('NOT styled:', *left)
    return 1 if left else 0


if __name__ == '__main__':
    sys.exit(main())
