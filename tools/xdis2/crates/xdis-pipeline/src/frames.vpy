"""Open the complete source before trimming so temporal filters see neighboring frames."""
import os
from pathlib import Path
import sys

import vapoursynth as vs

if runtime:
    root = Path(os.path.expanduser(runtime))
    sys.path.insert(0, str(root / 'python'))
    for plugin in sorted((root / 'plugins').glob('*.so')):
        vs.core.std.LoadPlugin(str(plugin))

vs.core.num_threads = 6
vs.core.max_cache_size = 900
clip = vs.core.bs.VideoSource(source=source, track=int(track), cachemode=4,
                              cachepath=index_path, threads=4)
if globals().get('assume_fps'):
    # The planner checked that the source has this rate, and BestSource may read another from its
    # timestamps. Decoded frames keep their order and number.
    num, den = assume_fps.split('/')
    clip = vs.core.std.AssumeFPS(clip, fpsnum=int(num), fpsden=int(den))
if filter_mode == 'qtgmc':
    import havsfunc
    top = order in ('tt', 'bt')
    clip = vs.core.std.SetFrameProps(clip, _FieldBased=2 if top else 1)
    clip = havsfunc.QTGMC(clip, Preset='Slower', TFF=top, FPSDivisor=1, NoiseProcess=0)
    clip = vs.core.resize.Point(clip, format=vs.YUV420P10)
clip.set_output()
