#!/usr/bin/env python3
"""Catalog completed video encodes without opening chunks or reading full media files."""
import argparse
import datetime as dt
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess as sp
import tempfile
import tomllib


EPISODE = re.compile(r'(?:S\d{2}E|[-.]E|Part[-.])(\d{2,3})(?!\d)', re.I)
OUTPUT = re.compile(r'(?:\.av1\.mkv|(?i:-xdis\.(?:mkv|mp4|webm)))$')
SKIP = re.compile(r'^(?:\..*|chunks|parts|inputs|review|previews?|samples?|smoke(?:[-_].*)?)$', re.I)
VIDEO_KEYS = ('codec_name', 'width', 'height', 'pix_fmt', 'avg_frame_rate', 'field_order',
              'color_space', 'color_primaries', 'color_transfer')


def load(path):
    with path.open('rb') as f:
        return tomllib.load(f)


def toml_value(value):
    if isinstance(value, bool):
        return 'true' if value else 'false'
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False).replace('\x7f', r'\u007f')
    if isinstance(value, dt.datetime):
        return value.isoformat(timespec='seconds')
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, list):
        return '[' + ', '.join(map(toml_value, value)) + ']'
    if isinstance(value, dict):
        return '{ ' + ', '.join(f'{toml_value(k)} = {toml_value(v)}' for k,v in value.items()) + ' }'
    raise TypeError(type(value))


def group_folders(rows):
    grouped = {}
    for row in rows:
        row['folder'] = Path(row['path']).parent.as_posix()
        grouped.setdefault(row['folder'], []).append((row, row.pop('settings', {})))
    folders = []
    for path, entries in sorted(grouped.items()):
        folder = {'path': path}
        collections = {row.get('collection') for row,_ in entries}
        if len(collections) == 1 and None not in collections:
            folder['collection'] = next(iter(collections))
        configurations = sorted({json.dumps(settings, sort_keys=True) for _,settings in entries})
        if len(configurations) == 1:
            if settings := json.loads(configurations[0]):
                folder['settings'] = settings
        else:
            ids = {key: f'profile_{i}' for i,key in enumerate(configurations, 1)}
            folder['settings_profiles'] = {ids[key]: json.loads(key) for key in configurations}
            for row,settings in entries:
                row['settings_profile'] = ids[json.dumps(settings, sort_keys=True)]
        folders.append(folder)
    return folders


def render(root, folders, rows):
    lines = ['# Generated video catalog. Paths are relative to library_root.',
             '# Each encode inherits its folder settings, or selects a settings_profile.',
             'schema_version = 2', f'library_root = {toml_value(str(root))}']
    if not rows:
        lines.extend(('folders = []', 'encodes = []'))
    for table, records in (('folders', folders), ('encodes', rows)):
        for row in records:
            lines.extend(('', f'[[{table}]]'))
            lines.extend(f'{key} = {toml_value(value)}' for key,value in row.items())
    text = '\n'.join(lines) + '\n'
    assert tomllib.loads(text) == dict(schema_version=2, library_root=str(root),
                                     folders=folders, encodes=rows)
    return text


def media_file(root, path):
    try:
        relative = path.relative_to(root)
    except ValueError:
        return False
    return (not any(SKIP.fullmatch(p) for p in relative.parts[:-1])
            and not path.is_symlink() and path.is_file())


def recipe_outputs(root, config_home, state_home, found, evidence):
    specs = []
    for p in sorted((config_home/'xcalibur/video-recipes').glob('*.toml')):
        specs.append((p, load(p)))
    for p in sorted((state_home/'xcalibur/xdis/queue').glob('video-*.json')):
        specs.append((p, json.loads(p.read_text())))
    receipts = {}
    for p, job in specs:
        output = (p.parent/job['output']).resolve()
        if not output.is_relative_to(root) or not output.is_dir():
            continue
        if output not in receipts:
            receipts[output] = {
                tuple(json.loads(r.read_text())) for r in (output/'.xdis/video').glob('*/published.json')}
        fields = {k:v for k,v in job.items() if k not in ('output_names','mux','buffer_episodes')}
        variants = (fields, dict(fields,buffer_episodes=1), dict(fields,buffer_episodes=2))
        identities = [hashlib.sha256(json.dumps(v,sort_keys=True).encode()).hexdigest()
                      for v in variants]
        names = job.get('output_names', {})
        inputs = []
        for arg in job['input']:
            source = (p.parent/arg).resolve()
            if source.is_dir():
                inputs.extend(f for f in source.rglob('*') if f.suffix.lower() in
                              {'.mkv','.mp4','.m2ts','.ts','.mov','.avi','.webm','.mpg','.mpeg','.m4v'})
            else:
                inputs.append(source)
        for source in inputs:
            dest = output/names.get(source.name, source.stem+'.av1.mkv')
            if not media_file(root, dest):
                continue
            item = found.setdefault(dest, {})
            item.update(provenance='xdis-video-recipe', collection=job['name'])
            part = EPISODE.search(source.name)
            if part:
                item['episode'] = int(part[1])
            if source.is_relative_to(root):
                item['source_path'] = source.relative_to(root).as_posix()
            # Snapshots describe submitted jobs. Editable recipes can change after publication.
            size = dest.stat().st_size
            matched = next((i for i in identities if (i,size) in receipts[output]),None)
            if p.suffix == '.json' and matched is not None:
                settings = job.get('video', {})
                item['settings'] = dict(encoder='SVT-AV1', **{
                    name: settings[name] for name in ('crf','preset','deinterlace','lp') if name in settings})
                if version := evidence.get(matched):
                    item['settings']['svt_av1_version'] = version


def candidates(root, config, config_home, state_home):
    found = {}
    roots = [str(root/d) for d in config.get('scan_directories', []) if (root/d).is_dir()]
    if roots:
        scan = sp.run(['rg', '--files', '--no-ignore', '-0', '--glob', '*.av1.mkv',
                       '--iglob', '*-xdis.mkv', '--iglob', '*-xdis.mp4', '--iglob', '*-xdis.webm',
                       '--iglob', '*.quality.json', '--', *roots], capture_output=True)
        if scan.returncode not in (0, 1):
            raise RuntimeError(scan.stderr.decode(errors='replace'))
        for value in scan.stdout.split(b'\0'):
            if not value:
                continue
            path = Path(os.fsdecode(value))
            is_report = path.name.endswith('.quality.json')
            path = path.with_name(path.name.removesuffix('.quality.json'))
            if (is_report or OUTPUT.search(path.name)) and media_file(root, path):
                found.setdefault(path, dict(provenance='xdis-filename'))
                if is_report:
                    found[path].update(provenance='xdis-quality-report',
                                       quality_report=path.relative_to(root).as_posix()+'.quality.json')
    recipe_outputs(root, config_home, state_home, found, config.get('recipe_svt_av1_versions', {}))
    for entry in config.get('collections', []):
        directory = root/entry['directory']
        for path in directory.glob(entry['glob']):
            if not media_file(root, path):
                continue
            item = found.setdefault(path, dict(provenance='registered-output-directory'))
            item['collection'] = entry['name']
            if 'settings' in entry:
                item.setdefault('settings', entry['settings'])
            if 'source_glob' in entry and 'source_path' not in item:
                episode = EPISODE.search(path.name)
                if episode:
                    pattern = entry['source_glob'].format(episode=int(episode[1]))
                    matches = list(root.glob(pattern))
                    if len(matches) == 1 and matches[0].is_file():
                        item['source_path'] = matches[0].relative_to(root).as_posix()
    return found


def probe(path, ffprobe):
    p = sp.run([ffprobe, '-v', 'error', '-show_streams', '-show_format', '-of', 'json', path],
               capture_output=True, check=True, timeout=35)
    doc = json.loads(p.stdout)
    streams = doc.get('streams', [])
    videos = [s for s in streams if s['codec_type'] == 'video'
              and not s.get('disposition', {}).get('attached_pic')]
    if not videos:
        raise ValueError('no video stream')
    info = doc['format']
    video = {k: videos[0][k] for k in VIDEO_KEYS if videos[0].get(k) not in (None, 'unknown', '0/0')}
    result = dict(video=video, audio=[], subtitles=[])
    tag = next((v for k,v in videos[0].get('tags', {}).items() if k.lower()=='xdis_encode_settings'), None)
    if tag:
        try:
            settings = json.loads(tag)
            if isinstance(settings, dict):
                result['settings'] = settings
        except ValueError:
            pass
    duration = float(info.get('duration', 'nan'))
    if math.isfinite(duration):
        result['duration_seconds'] = duration
    title = info.get('tags', {}).get('title')
    if title:
        result['embedded_title'] = title
    for stream in streams:
        key = {'audio': 'audio', 'subtitle': 'subtitles'}.get(stream['codec_type'])
        if key:
            track = dict(codec_name=stream['codec_name'])
            if 'channels' in stream:
                track['channels'] = stream['channels']
            track.update({k: v for k,v in stream.get('tags', {}).items() if k in ('language','title')})
            result[key].append(track)
    return result


def checksums(directory):
    manifest = directory/'BLAKE3SUMS'
    if not manifest.is_file():
        return 0, {}
    result = {}
    for line in manifest.read_text().splitlines():
        match = re.fullmatch(r'([0-9a-fA-F]{64}) [ *](.+)', line)
        if match:
            result[match[2]] = match[1].lower()
    return manifest.stat().st_mtime_ns, result


def merge_settings(defaults, observed):
    base = dict(defaults)
    if 'svt_av1_version' in observed or 'svt_av1_versions' in observed:
        for key in ('svt_av1_version', 'svt_av1_versions', 'svt_av1_version_incomplete'):
            base.pop(key, None)
    return {**base, **observed}


def refresh(root, output, config, config_home, state_home, ffprobe):
    previous = load(output) if output.exists() else {}
    if previous and (previous.get('schema_version') not in (1, 2)
                     or previous.get('library_root') != str(root)):
        raise ValueError(f'unrecognized catalog {output}')
    old = {row['path']: row for row in previous.get('encodes', [])}
    old_folders = {row['path']: row for row in previous.get('folders', [])}
    rows, manifests = [], {}
    for path, item in sorted(candidates(root, config, config_home, state_home).items()):
        rel = path.relative_to(root).as_posix()
        s = path.stat()
        if not s.st_size:
            continue
        row = dict(path=rel, **item, size_bytes=s.st_size, mtime_ns=s.st_mtime_ns,
                   modified_at=dt.datetime.fromtimestamp(s.st_mtime, dt.timezone.utc).replace(microsecond=0))
        found = EPISODE.search(path.name)
        if found and 'episode' not in row:
            row['episode'] = int(found[1])
        if path.parent not in manifests:
            manifests[path.parent] = checksums(path.parent)
        manifest_mtime, sums = manifests[path.parent]
        if manifest_mtime >= s.st_mtime_ns and (digest := sums.get(path.name)):
            row['blake3'] = digest
        report = path.parent/'mediainfo.txt'
        if report.is_file():
            row['mediainfo_path'] = report.relative_to(root).as_posix()
        cached = old.get(rel, {})
        if previous.get('schema_version') == 2 and (cached.get('size_bytes'),cached.get('mtime_ns')) == (s.st_size,s.st_mtime_ns):
            row.update({k: cached[k] for k in ('video','audio','subtitles','duration_seconds',
                                               'embedded_title') if k in cached})
            folder = old_folders.get(cached.get('folder'), {})
            saved = (folder.get('settings_profiles', {}).get(cached['settings_profile'], {})
                     if 'settings_profile' in cached else folder.get('settings', {}))
            row['settings'] = merge_settings(row.get('settings', {}),saved)
        if 'video' not in row:
            try:
                metadata = probe(path, ffprobe)
                row['settings'] = merge_settings(row.get('settings', {}),metadata.pop('settings', {}))
                row.update(metadata)
            except (ValueError, KeyError, sp.SubprocessError) as exc:
                print(f'Skipping unfinished or unreadable output {path}: {exc}')
                continue
            after = path.stat()
            if (s.st_size,s.st_mtime_ns,s.st_ino) != (after.st_size,after.st_mtime_ns,after.st_ino):
                continue
        rows.append(row)
    folders = group_folders(rows)
    text = render(root, folders, rows)
    if output.exists() and output.read_text() == text:
        print(f'{len(rows)} completed video encodes, catalog unchanged')
        return
    with tempfile.NamedTemporaryFile(dir=output.parent, prefix='.xdis-catalog-', delete=False) as tmp:
        name = Path(tmp.name)
        try:
            tmp.write(text.encode())
            tmp.flush()
            os.fchmod(tmp.fileno(), 0o644)
            os.fsync(tmp.fileno())
            name.replace(output)
        finally:
            name.unlink(missing_ok=True)
    print(f'Wrote {len(rows)} completed video encodes to {output}')


def main():
    h = Path.home()
    config_home = Path(os.environ.get('XDG_CONFIG_HOME') or h/'.config')
    state_home = Path(os.environ.get('XDG_STATE_HOME') or h/'.local/state')
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', type=Path, default=config_home/'xcalibur/xdis-catalog.toml')
    args = parser.parse_args()
    config = load(args.config)
    root = Path(config['library_root']).resolve(strict=True)
    if root == Path('/mnt/raid6') and not os.path.ismount(root):
        raise RuntimeError(f'{root} is not mounted')
    state = state_home/'xcalibur/xdis'
    state.mkdir(parents=True, exist_ok=True)
    with (state/'catalog.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        refresh(root, root/'xdis.txt', config, config_home, state_home, config.get('ffprobe', 'ffprobe'))


if __name__ == '__main__':
    main()
