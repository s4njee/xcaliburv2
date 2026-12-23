#!/usr/bin/env python3
"""Read the picture subtitles of published episodes again, and replace only those tracks.

    scripts/repair-subtitles.py JOB.json [--only S07E01,...] [--replace] [--follow] [--work DIR]

JOB.json is the Python runner's; it names each source's published file. Episodes without OCRed
tracks are skipped. Without --replace the repaired files stay in the work folder. With it, each
takes the place of the published file once its video and audio packets, track names, flags and
chapters have been found equal and its text complete. The old text is kept in the work folder.
Receipts that name the old size (the runner's, and xdis2's ledger) are updated.
With --follow it goes on until every episode is published and repaired, for a running encode whose
xdis2 still has the old reader.
"""
import argparse
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

HOME = Path.home()
RUNTIME = HOME / '.local/share/xdis-runtime'
FFMPEG, FFPROBE = RUNTIME / 'bin/ffmpeg', RUNTIME / 'bin/ffprobe'
OCR = Path(__file__).resolve().parent.parent / 'crates/xdis-pipeline/src/ocr.py'
LEDGER = HOME / '.local/state/xcalibur/xdis2/fleet.db'
DONE = 'SubRip read again'


def run(*command, **options):
    done = subprocess.run([str(c) for c in command], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, **options)
    if done.returncode:
        raise RuntimeError(f'{Path(str(command[0])).name}: {done.stderr.strip()[-600:]}')
    return done.stdout


def probe(path):
    return json.loads(run(FFPROBE, '-v', 'error', '-show_streams', '-show_chapters',
                          '-show_format', '-of', 'json', path))


def tracks(info):
    """What must not change: every track's kind, names and flags, and the chapters."""
    found = []
    for s in info['streams']:
        tags = {k: v for k, v in s.get('tags', {}).items() if k != 'DURATION' and not (
            k == 'ENCODER' and s['codec_type'] == 'subtitle')}
        found.append((s['codec_type'], s.get('codec_name'), tags, s['disposition'],
                      s.get('pix_fmt'), s.get('avg_frame_rate'), s.get('channels')))
    chapters = [(c['start_time'], c['end_time'], c.get('tags')) for c in info['chapters']]
    about = {k: v for k, v in info['format'].get('tags', {}).items() if k != 'ENCODER'}
    return found, chapters, about


def packets(path):
    """Each video and audio packet's times, size and hash."""
    return run(FFMPEG, '-nostdin', '-v', 'error', '-xerror', '-i', path, '-map', '0:v', '-map', '0:a',
               '-c', 'copy', '-f', 'framemd5', '-')


def cues(text):
    found = []
    for block in re.split(r'\n\s*\n(?=\d+\n)', text.strip()):
        parts = block.split('\n', 2)
        h, m, s = parts[1].split(' --> ')[0].replace(',', '.').split(':')
        found.append((round((int(h) * 3600 + int(m) * 60 + float(s)) * 1000),
                      parts[2].strip() if len(parts) > 2 else ''))
    return found


def subtitle(path, index):
    return run(FFMPEG, '-nostdin', '-v', 'error', '-i', path, '-map', f'0:s:{index}', '-f', 'srt', '-')


def read_again(source, info, published, work, tessdata):
    """The new text of every subtitle track, checked against the old one's times."""
    old = [s for s in info['streams'] if s['codec_type'] == 'subtitle']
    new = [s for s in probe(source)['streams'] if s['codec_type'] == 'subtitle']
    language = lambda s: s.get('tags', {}).get('language', 'und')
    if [language(s) for s in old] != [language(s) for s in new] or any(
            s['codec_name'] != 'hdmv_pgs_subtitle' for s in new):
        raise RuntimeError('the published subtitle tracks are not the source\'s picture tracks')
    sups = [work / f'{i}.sup' for i in range(len(new))]
    command = [FFMPEG, '-nostdin', '-v', 'error', '-xerror', '-y', '-i', source]
    for i, sup in enumerate(sups):
        command += ['-map', f'0:s:{i}', '-c', 'copy', '-f', 'sup', sup]
    run(*command)
    texts, changed = [], 0
    for i, sup in enumerate(sups):
        code = run(RUNTIME / 'ocr-venv/bin/python', OCR, '--language', language(new[i])).strip()
        run(RUNTIME / 'ocr-venv/bin/python', OCR, code, sup,
            env={**os.environ, 'TESSDATA_PREFIX': tessdata})
        text = sup.with_suffix('.srt')
        before = subtitle(published, i)
        (work / f'old-{i}.{language(new[i])}.srt').write_text(before)
        a, b = cues(before), cues(text.read_text())
        near = sum(any(abs(t - u) <= 60 for u, _ in b[max(0, n - 12):n + 12]) for n, (t, _) in enumerate(a))
        if near < 0.98 * len(a) or len(b) < 0.98 * len(a):
            raise RuntimeError(f'track {i}: {len(b)} subtitles for {len(a)}, {near} at the same time')
        changed += len({*b} ^ {*a}) and max(len({*b} - {*a}), 1)
        texts.append(text)
        sup.unlink()
    return texts, changed


def join(published, texts, info, part):
    command = [FFMPEG, '-nostdin', '-v', 'error', '-xerror', '-y', '-i', published]
    for text in texts:
        command += ['-i', text]
    command += ['-map', '0:v', '-map', '0:a']
    for n in range(len(texts)):
        command += ['-map', f'{n + 1}:s:0']
    command += ['-map', '0:t?', '-map_metadata', '0', '-map_chapters', '0', '-c', 'copy']
    for n, s in enumerate(s for s in info['streams'] if s['codec_type'] == 'subtitle'):
        command += [f'-c:s:{n}', 'srt']
        for key in ('language', 'title'):
            if key in s.get('tags', {}):
                command += [f'-metadata:s:s:{n}', f'{key}={s["tags"][key]}']
        flags = '+'.join(k for k, on in s['disposition'].items() if on)
        command += [f'-disposition:s:{n}', flags or '0']
    run(*command, '-avoid_negative_ts', 'disabled', '-f', 'matroska', part)


def check(published, info, texts, part):
    if tracks(info) != tracks(probe(part)):
        raise RuntimeError('a track, its name or a chapter would change')
    if packets(published) != packets(part):
        raise RuntimeError('a video or audio packet would change')
    for n, text in enumerate(texts):
        if [t for _, t in cues(subtitle(part, n))] != [t for _, t in cues(text.read_text())]:
            raise RuntimeError(f'subtitle track {n} is not what was read')


def receipts(published, old, new, work, write):
    """The records that vouch for this file by size: the runner's, and the ledger's."""
    legacy = []
    for path in (published.parent / '.xdis/video').glob('*/published.json'):
        saved = json.loads(path.read_text())
        if saved[1] == old:
            legacy.append((path, saved))
    ledger = sqlite3.connect(LEDGER, timeout=30)
    rows = ledger.execute("SELECT id, published_xxh3 FROM jobs WHERE output = ? AND state = 'published' "
                          'AND published_size = ?', (os.fsencode(published), old)).fetchall()
    if len(legacy) + len(rows) != 1:
        raise RuntimeError(f'{len(legacy)} runner receipts and {len(rows)} ledger rows for this file')
    if write:
        if legacy:
            path, saved = legacy[0]
            shutil.copy2(path, work / 'old-published.json')
            fresh = path.with_suffix('.tmp')
            fresh.write_text(json.dumps([saved[0], new]))
            fresh.replace(path)
        else:
            digest = run('xxh128sum', published).split()[0]
            (work / 'old-ledger.json').write_text(json.dumps([*rows[0], old]))
            with ledger:
                ledger.execute('UPDATE jobs SET published_size = ?, published_xxh3 = ? WHERE id = ?',
                               (new, digest, rows[0][0]))
    ledger.close()


def repair(source, published, work, options):
    info = probe(published)
    if not any('OCR' in s.get('tags', {}).get('title', '') for s in info['streams']):
        return 'has no OCRed subtitles'
    if (work / 'done').exists():
        return 'already repaired'
    work.mkdir(parents=True, exist_ok=True)
    before = published.stat()
    receipts(published, before.st_size, 0, work, False)
    texts, changed = read_again(source, info, published, work, options.tessdata)
    if not changed:
        (work / 'done').write_text(DONE)
        return 'already reads the same'
    part = (published.parent if options.replace else work) / f'.{published.name}.subtitles-part'
    try:
        join(published, texts, info, part)
        check(published, info, texts, part)
        size = part.stat().st_size
        if options.replace:
            with part.open('rb') as file:
                os.fsync(file.fileno())
            now = published.stat()
            if (now.st_ino, now.st_size, now.st_mtime_ns) != (before.st_ino, before.st_size, before.st_mtime_ns):
                raise RuntimeError('the published file changed meanwhile')
            part.chmod(before.st_mode & 0o7777)
            part.replace(published)
            receipts(published, before.st_size, size, work, True)
            (work / 'done').write_text(DONE)
        else:
            part.replace(work / published.name)
    finally:
        part.unlink(missing_ok=True)
    return f'{"replaced" if options.replace else "ready"}; {changed} subtitles changed'


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('job', type=Path)
    parser.add_argument('--only', help='a comma-separated list of SxxEyy')
    parser.add_argument('--replace', action='store_true')
    parser.add_argument('--follow', action='store_true')
    parser.add_argument('--work', type=Path, default=HOME / '.cache/xdis2-subtitles')
    options = parser.parse_args()
    job = json.loads(options.job.read_text())
    options.tessdata = job['tools']['tessdata']
    only = options.only and options.only.upper().split(',')
    if options.follow and not options.replace:
        parser.error('--follow needs --replace')
    tries, waiting = {}, [Path(source) for source in job['input']]
    while True:
        waiting = one_pass(job, waiting, only, options, tries)
        if not options.follow or not waiting:
            break
        time.sleep(300)
    failed = sorted(episode for episode, count in tries.items() if count)
    if failed:
        print('NOT repaired:', *failed)
    return 1 if failed else 0


def one_pass(job, sources, only, options, tries):
    """Repair what is published; return the sources to come back to."""
    waiting = []
    for source in sources:
        episode = re.search(r'S\d\dE\d\d', source.name)[0]
        published = Path(job['output']) / job['output_names'][source.name]
        if only and episode not in only:
            continue
        if not published.is_file():
            waiting.append(source)
            continue
        started = time.monotonic()
        try:
            result = repair(source, published, options.work / episode, options)
            tries[episode] = 0
        except Exception as error:
            # A file can be in place a moment before its ledger row says so.
            tries[episode] = tries.get(episode, 0) + 1
            if tries[episode] < 3:
                waiting.append(source)
            result = f'FAILED, left as it was: {error}'
        print(f'{time.strftime("%H:%M:%S")} {episode} {result} ({time.monotonic() - started:.0f} s)', flush=True)
    return waiting


if __name__ == '__main__':
    sys.exit(main())
