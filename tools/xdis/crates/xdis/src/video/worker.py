"""Encode an exact span of an indexed video, with the same argv on every worker."""
import fcntl
from fractions import Fraction
import json
from pathlib import Path
import subprocess as sp
import sys

work = Path(__file__).resolve().parent
cfg = json.loads((work / 'worker.json').read_text())
source = Path(cfg['source']).expanduser()
expected_rate = Fraction(cfg['rate'])
exp_fmt = cfg['format']
video = cfg['video']
progress = work / 'results'
progress.mkdir(exist_ok=True)
vp = [cfg['vspipe'], '--arg', f'source={source}', '--arg', f'index_path={work / "source-index"}',
      '--arg', f'track={cfg["video_index"]}', '--arg', f'filter_mode={video["deinterlace"]}',
      '--arg', f'order={cfg["field_order"]}', '--arg', f'runtime={cfg["runtime"] or ""}']
tail = [work / 'frames.vpy', '-']


def verify(path, count):
    raw = sp.check_output([cfg['ffprobe'], '-v', 'error', '-select_streams', 'v:0', '-count_packets',
                           '-show_entries', 'stream=codec_name,avg_frame_rate,start_time,pix_fmt,nb_read_packets',
                           '-of', 'json', path])
    s = json.loads(raw)['streams'][0]
    if (s['codec_name'], s['pix_fmt'], int(s['nb_read_packets']), Fraction(s['start_time'])) != (
            'av1', exp_fmt, count, 0):
        raise RuntimeError(f'Incorrect video packet count or stream properties: {path}')
    # Matroska's integer nanosecond DefaultDuration rounds 60000/1001 slightly.
    if abs(Fraction(s['avg_frame_rate']) - expected_rate) > Fraction(1, 1000):
        raise RuntimeError(f'Unexpected output frame rate: {path}')


def index():
    with (work / 'index.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        ready = work / 'index.json'
        identity = [source.stat().st_size, source.stat().st_mtime_ns, cfg]
        if ready.is_file():
            previous = json.loads(ready.read_text())
            if previous['identity'] == identity and any(work.glob('source-index*.bsindex')):
                return
        result = sp.check_output([*vp, '--info', *tail], text=True)
        fields = dict(line.split(': ', 1) for line in result.splitlines() if ': ' in line)
        if (int(fields['Frames']), Fraction(fields['FPS'].split()[0])) != (cfg['frames'], expected_rate):
            raise RuntimeError(f'Index differs from the planned frame count/rate: {result}')
        ready.write_text(json.dumps({'identity': identity}) + '\n')


def encode(number, start, count):
    if not (0 <= start < start + count <= cfg['frames']):
        raise RuntimeError('Invalid output frame range')
    name = f'{number:05d}'
    dest = progress / f'{name}.mkv'
    part = progress / f'{name}.partial.mkv'
    status = progress / f'{name}.progress'
    with (progress / f'{name}.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if dest.is_file():
            verify(dest, count)
            return
        part.unlink(missing_ok=True)
        status.unlink(missing_ok=True)
        with sp.Popen([*vp, '--start', str(start), '--end', str(start + count - 1),
                       '-r', '8', '-c', 'y4m', *tail], stdout=sp.PIPE) as vspipe:
            try:
                ff = sp.run([cfg['ffmpeg'], '-nostdin', '-hide_banner', '-v', 'warning', '-xerror',
                             '-nostats', '-n', '-stats_period', '1', '-progress', status,
                             '-f', 'yuv4mpegpipe', '-i', 'pipe:0', '-map', '0:v:0', '-an', '-sn',
                             '-c:v', 'libsvtav1', '-crf', str(video['crf']),
                             '-preset', str(video['preset']), '-svtav1-params', f'lp={video["lp"]}',
                             '-pix_fmt', exp_fmt, '-g', str(round(expected_rate * 10)),
                             '-enc_time_base', f'{expected_rate.denominator}/{expected_rate.numerator}',
                             '-fps_mode', 'passthrough', *cfg['color_args'],
                             '-avoid_negative_ts', 'disabled', part], stdin=vspipe.stdout)
            finally:
                vspipe.stdout.close()
            if ff.returncode or vspipe.wait():
                raise RuntimeError('Frame source or FFmpeg failed')
        end = dict(line.split('=', 1) for line in status.read_text().splitlines() if '=' in line)
        if end.get('progress') != 'end' or int(end['frame']) != count:
            raise RuntimeError(f'Expected {count} encoded frames')
        verify(part, count)
        part.replace(dest)


if __name__ == '__main__':
    if sys.argv[1:] == ['index']:
        index()
    elif len(sys.argv) == 5 and sys.argv[1] == 'encode':
        encode(*map(int, sys.argv[2:]))
    else:
        raise SystemExit('expected index or encode NUMBER START COUNT')
