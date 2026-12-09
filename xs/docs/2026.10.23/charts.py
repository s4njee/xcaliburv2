"""Figures for docs/2026.10.23.writeup.md, as holochart (Plotly-shaped) JSON.

    python3 docs/2026.10.23/charts.py > docs/2026.10.23/charts.json
    node scripts/writeup/render.mjs docs/2026.10.23/charts.json docs/2026.10.23

Every number is copied from a result file; the comment above each figure names it. Paths under
`eng:` are in the lab/auto-engineer worktree (~/projects/xsyncv4-engineer/benchmarks/results/),
`main:` in this checkout's benchmarks/results/, `rust-ds:` on origin/rust-ds, `lab3:` in
~/.cache/xsdash-lab3/ on the Mac (neo's ~/xsc/results/).
"""
import json

RSYNC, CPP, RS = '#51bd60', '#ff8000', '#b3364f'  # the dashboard's tool colours
GREY, GRID = '#8a8f98', '#9aa0a6'


def fig(id, title, data, height=460, width=960, **layout):
    layout.setdefault('margin', {'l': 70, 'r': 30, 't': 70, 'b': 60})
    layout['title'] = {'text': title}
    return {'id': id, 'width': width, 'height': height, 'data': data, 'layout': layout}


def vline(x, text=None, dash='dash'):
    shape = {'type': 'line', 'x0': x, 'x1': x, 'yref': 'paper', 'y0': 0, 'y1': 1, 'line': {'color': GRID, 'dash': dash, 'width': 1}}
    return shape


def hline(y, dash='dash', color=GRID):
    return {'type': 'line', 'y0': y, 'y1': y, 'xref': 'paper', 'x0': 0, 'x1': 1, 'line': {'color': color, 'dash': dash, 'width': 1}}


def forest(labels, series, xtitle):
    """Horizontal ratio plot: series = [(name, colour, [(ratio, lo, hi) | None, ...])]."""
    data = []
    for name, colour, vals in series:
        xs, ys, plus, minus = [], [], [], []
        for label, v in zip(labels, vals):
            if v is None:
                continue
            r, lo, hi = v
            xs.append(r), ys.append(label), plus.append(hi - r), minus.append(r - lo)
        data.append({'type': 'scatter', 'mode': 'markers', 'name': name, 'x': xs, 'y': ys,
                     'marker': {'size': 10, 'color': colour},
                     'error_x': {'type': 'data', 'symmetric': False, 'array': plus, 'arrayminus': minus, 'color': colour}})
    return data, {'xaxis': {'type': 'log', 'title': {'text': xtitle}},
                  'yaxis': {'categoryorder': 'array', 'categoryarray': labels[::-1]},
                  'shapes': [vline(1)]}


figs = []

# 1. lab2 contest over the week. rust-ds: history of lab2-results/contest.json.
when = ['10-21 01:03', '10-21 17:13', '10-21 19:13', '10-22 00:53', '10-22 05:14', '10-22 13:14', '10-23 03:12', '10-23 05:12', '10-23 07:12']
figs.append(fig('01-lab2-score', 'lab2 contest (VPS → AWS): cells won by each implementation', [
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'xs-rs wins', 'x': when, 'y': [0, 2, 3, 4, 5, 6, 7, 7, 7], 'line': {'color': RS, 'width': 3}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'xs-c++ wins', 'x': when, 'y': [4, 3, 3, 3, 2, 2, 2, 2, 2], 'line': {'color': CPP, 'width': 3}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'ties', 'x': when, 'y': [1, 1, 1, 0, 0, 0, 0, 1, 2], 'line': {'color': GREY, 'dash': 'dot'}},
], yaxis={'title': {'text': 'cells'}, 'rangemode': 'tozero'}, xaxis={'title': {'text': 'UTC'}}))

# 2. Receiver lock split. eng: mac-mac/CL-A1-c5b765eb54fc/analysis/absolutes.csv (8 blocks, geomeans).
figs.append(fig('02-lock-split', 'Receiver lock split (4c5c425c): real-congress, Mac → mars, 8 blocks', [
    {'type': 'bar', 'name': 'before (b02ae239)', 'x': ['fresh copy: time (s)', 'fresh copy: CPU (s)', 'no-op: time (s)'], 'y': [30.20, 62.51, 1.75],
     'text': ['30.2', '62.5', '1.75'], 'textposition': 'outside', 'marker': {'color': GREY}},
    {'type': 'bar', 'name': 'after (c5b765eb)', 'x': ['fresh copy: time (s)', 'fresh copy: CPU (s)', 'no-op: time (s)'], 'y': [12.40, 63.72, 1.77],
     'text': ['12.4', '63.7', '1.77'], 'textposition': 'outside', 'marker': {'color': CPP}},
], barmode='group', yaxis={'title': {'text': 'seconds'}}))

# 3. Receiver syscalls per file, pre-fix xs-c++ vs rsync, neo → VPS B, real-congress (216,518 files).
# eng: neo-vpsb/profile/20261021T164107Z/b.{xs,rsync}.real-congress.1.strace, calls / files.
calls = ['close', 'openat', 'newfstatat', 'utimensat', 'dup', 'fcntl', 'rename(at)', 'write / pwrite', 'futex']
figs.append(fig('03-receiver-syscalls', 'Receiver syscalls per file, real-congress (strace -c, pre-fix build)', [
    {'type': 'bar', 'name': 'rsync', 'x': calls, 'y': [1.00, 2.00, 2.73, 1.49, 0, 0, 1.00, 1.45, 0], 'marker': {'color': RSYNC}},
    {'type': 'bar', 'name': 'xs-c++', 'x': calls, 'y': [4.43, 2.70, 0.49, 1.24, 1.24, 0.98, 1.00, 1.00, 4.77], 'marker': {'color': CPP}},
], barmode='group', yaxis={'title': {'text': 'calls per file'}}))

# 4. dest-anchors on a macOS receiver. eng: neomars/OS1b-neo-mars-psample-noop/analysis/absolutes.csv.
figs.append(fig('04-anchors', 'Parent-descriptor budget (e51c1df1): psample no-op (548k dirs), neo ↔ mars on macOS', [
    {'type': 'bar', 'name': 'rsync', 'x': ['neo → mars (macOS receives)', 'mars → neo (Linux receives)'], 'y': [34.32, 106.43], 'text': ['34.3', '106.4'], 'textposition': 'outside', 'marker': {'color': RSYNC}},
    {'type': 'bar', 'name': 'xs-c++ before', 'x': ['neo → mars (macOS receives)', 'mars → neo (Linux receives)'], 'y': [25.16, 19.68], 'text': ['25.2', '19.7'], 'textposition': 'outside', 'marker': {'color': GREY}},
    {'type': 'bar', 'name': 'xs-c++ with anchors', 'x': ['neo → mars (macOS receives)', 'mars → neo (Linux receives)'], 'y': [14.13, 18.54], 'text': ['14.1', '18.5'], 'textposition': 'outside', 'marker': {'color': CPP}},
], barmode='group', yaxis={'title': {'text': 'seconds to durable'}}))

# 5. Four receiving workers vs sixteen. eng: lab/T1e-recv-cap and macmars/E6b-mac-mars-receiver-defaults effects.csv.
labels = ['T1e small-real no-op, neo → freya', 'T1e small-opaque fresh, neo → freya', 'T1e small-flat fresh, neo → freya',
          'T1e mixed-threshold fresh, neo → freya', 'E6b small-flat no-op, Mac → mars', 'E6b tiny-one fresh, mars → Mac',
          'E6b tiny-one no-op, Mac → mars', 'E6b small-deep fresh, Mac → mars', 'E6b real-congress fresh, mars → Mac']
d, lay = forest(labels, [('4 receiving workers ÷ 16', CPP, [
    (0.649, 0.562, 0.749), (0.955, 0.942, 0.969), (0.952, 0.934, 0.971), (0.986, 0.977, 0.995),
    (0.862, 0.812, 0.915), (0.846, 0.797, 0.899), (0.864, 0.794, 0.940), (0.938, 0.855, 1.029), (0.910, 0.773, 1.071)])],
    'time ratio (left of 1 = four workers faster), 95% interval, 12 blocks each')
figs.append(fig('05-receiver-workers', 'Receiver worker cap (98b25056): four workers against sixteen', d, height=440, margin={'l': 290, 'r': 30, 't': 70, 'b': 60}, showlegend=False, **lay))

# 6. Local psample copy to a USB SSD. eng: local/LC1-psample-local-baseline (4 blocks) and
# local/LC3-durable-confirm (12 blocks), absolutes.csv durable_s geomeans.
tools = ['tar (LC1)', 'cp -a (LC1)', 'xs-c++ (LC1)', 'xs-c++ (LC3)', 'rsync (LC1)', 'xs-c++ + eager writeback (LC3)']
figs.append(fig('06-local-writeback', 'Local copy of psample (Pi 5 NVMe → USB SSD), seconds to durable', [
    {'type': 'bar', 'orientation': 'h', 'y': tools, 'x': [265.43, 245.14, 237.91, 233.55, 212.18, 139.53],
     'text': ['265', '245', '238', '234', '212', '140'], 'textposition': 'outside',
     'marker': {'color': [GREY, GREY, CPP, CPP, RSYNC, '#ffb366']}}],
    height=400, margin={'l': 230, 'r': 50, 't': 70, 'b': 60}, showlegend=False,
    yaxis={'categoryorder': 'array', 'categoryarray': tools[::-1]}, xaxis={'title': {'text': 'seconds'}}))

# 7. xs-rs workers: time against CPU, psample no-op Mac → mars. eng: mac-mac/CM-B1-10211710/analysis/absolutes.csv.
pts = [('rsync', 88.13, 87.66, RSYNC), ('xs-c++ -j4', 26.98, 141.09, CPP), ('xs-rs -j1', 37.09, 52.70, RS),
       ('xs-rs -j4', 20.39, 84.13, RS), ('xs-rs -j8', 16.28, 113.52, RS)]
figs.append(fig('07-xsrs-workers', 'psample no-op, Mac → mars (both macOS): time against CPU, 8 blocks', [
    {'type': 'scatter', 'mode': 'markers+text', 'x': [p[1] for p in pts], 'y': [p[2] for p in pts], 'text': [p[0] for p in pts],
     'textposition': 'top center', 'marker': {'size': 14, 'color': [p[3] for p in pts]}}],
    showlegend=False, xaxis={'title': {'text': 'seconds to durable'}, 'rangemode': 'tozero'},
    yaxis={'title': {'text': 'CPU seconds, both ends'}, 'rangemode': 'tozero'}))

# 8. Mac ↔ apollo scorecard, apollo → Mac cells only (mac → apollo carry apollo's flush; see text).
# eng: mac-apollo/{FS1,MM2a,MM2b,MM2c,RW1,RW2,RW3,RW4,RW5,RW6}*/analysis/effects.csv, durable_s.
labels = ['real-congress fresh (FS1, 8)', 'real-congress no-op (FS1, 8)', 'csearchv3 fresh, 1.35M files (MM2c, 4)',
          'csearchv3 no-op (MM2c, 4)', 'csearchv3 10% update (MM2c, 4)', 'laikav2 fresh (MM2b, 19)', 'laikav2 no-op (MM2b, 18)',
          'laikav2 10% update (MM2b, 17)', 'psample no-op (RW3, 3)', '1M-file no-op (RW3, 3)', 'mixed-threshold fresh (RW4, 3)',
          'checksum -c no-op, csearchv3 (RW2, 3)', '--delete 10% (RW5, 3)', '-H hard links fresh (RW6, 3)',
          '4 GiB file fresh (MM2a, 20)', '4 GiB file, 1% update (MM2a, 20)', '1 GiB text, 1% update (RW1, 3)']
d, lay = forest(labels, [
    ('xs-c++ (cc8288d4)', CPP, [(0.304, 0.294, 0.315), (0.550, 0.502, 0.602), (0.286, 0.268, 0.306), (0.597, 0.454, 0.785),
                                 (0.522, 0.490, 0.556), (0.372, 0.361, 0.383), (0.727, 0.691, 0.766), (0.821, 0.771, 0.873),
                                 (0.756, 0.425, 1.345), (0.218, 0.176, 0.271), (0.453, 0.424, 0.485), (0.431, 0.390, 0.476),
                                 (0.405, 0.340, 0.482), (0.412, 0.391, 0.435), (0.323, 0.317, 0.329), (2.316, 2.273, 2.359),
                                 (2.546, 2.303, 2.816)]),
    ('xs-rs (e671c84a / PR #34)', RS, [(0.301, 0.296, 0.306), (0.317, 0.294, 0.343), (0.287, 0.273, 0.301), (0.441, 0.410, 0.475),
                                        (0.503, 0.477, 0.531), (0.362, 0.353, 0.371), (0.646, 0.613, 0.680), (1.164, 1.093, 1.239),
                                        (0.542, 0.335, 0.878), (0.230, 0.146, 0.364), (0.439, 0.406, 0.475), None, None, None,
                                        (0.382, 0.373, 0.392), (1.247, 1.211, 1.285), (1.177, 1.035, 1.340)])],
    'time ÷ rsync time (left of 1 = faster than rsync), 95% interval; (run, blocks)')
figs.append(fig('08-apollo-scorecard', 'Mac ↔ apollo, 10 GbE, apollo → Mac: every cell against rsync', d, height=720,
                margin={'l': 300, 'r': 30, 't': 70, 'b': 60}, legend={'orientation': 'h', 'y': 1.04}, **lay))

# 9. csearchv3 (11.3 GB, 1.35M files), apollo → Mac. eng: mac-apollo/MM2c-real-csearchv3-apollo, durable medians, 4 blocks.
sc = ['fresh copy', 'no-op', '10% update']
figs.append(fig('09-csearchv3', 'csearchv3 (11.3 GB, 1.35M files), apollo → Mac, median seconds', [
    {'type': 'bar', 'name': 'rsync', 'x': sc, 'y': [527.4, 41.2, 102.6], 'text': ['527', '41.2', '103'], 'textposition': 'outside', 'marker': {'color': RSYNC}},
    {'type': 'bar', 'name': 'xs-c++', 'x': sc, 'y': [150.9, 22.8, 52.5], 'text': ['151', '22.8', '52.5'], 'textposition': 'outside', 'marker': {'color': CPP}},
    {'type': 'bar', 'name': 'xs-rs', 'x': sc, 'y': [151.6, 17.8, 52.5], 'text': ['152', '17.8', '52.5'], 'textposition': 'outside', 'marker': {'color': RS}},
], barmode='group', yaxis={'type': 'log', 'title': {'text': 'seconds (log scale)'}}))

# 10. HS1: 4 GiB in 1, 4, 16, 64 files, apollo → Mac. eng: mac-apollo/HS1-high-speed-files, durable medians, 10 blocks.
shapes = ['1 × 4 GiB', '4 × 1 GiB', '16 × 256 MiB', '64 × 64 MiB']
gbps = lambda s: [round(4 * 8 * 1.073741824 / x, 2) for x in s]  # 4 GiB = 34.36 Gb
figs.append(fig('10-hs1', 'Fresh 4 GiB, apollo → Mac over 10 GbE: throughput by file count (10 blocks)', [
    {'type': 'bar', 'name': 'rsync', 'x': shapes, 'y': gbps([10.167, 10.149, 10.029, 10.163]), 'marker': {'color': RSYNC}},
    {'type': 'bar', 'name': 'xs-c++', 'x': shapes, 'y': gbps([3.976, 4.085, 4.097, 4.095]), 'marker': {'color': CPP}},
    {'type': 'bar', 'name': 'xs-rs', 'x': shapes, 'y': gbps([4.482, 3.922, 3.936, 3.936]), 'marker': {'color': RS}},
], barmode='group', yaxis={'title': {'text': 'Gb/s (corpus bytes ÷ time to durable)'}, 'range': [0, 10]},
    shapes=[hline(9.41)], annotations=[{'x': 3.4, 'y': 9.41, 'text': 'raw TCP 9.41', 'showarrow': False, 'yshift': 10}]))

# 11. Delta vs whole file on the 4 GiB file, 1% update, apollo → Mac.
# eng: mac-apollo/RW7-delta-breakdown-apollo (2 blocks), large-solo update-1pct durable medians.
t = ['rsync', 'xs-c++', 'xs-rs']
figs.append(fig('11-delta-vs-whole', '4 GiB file with 1% changed, apollo → Mac: delta against whole-file (-W)', [
    {'type': 'bar', 'name': 'delta (default)', 'x': t, 'y': [4.798, 11.276, 5.902], 'text': ['4.8', '11.3', '5.9'], 'textposition': 'outside', 'marker': {'color': [RSYNC, CPP, RS]}},
    {'type': 'bar', 'name': 'whole file (-W)', 'x': t, 'y': [14.917, 4.404, 4.363], 'text': ['14.9', '4.4', '4.4'], 'textposition': 'outside', 'marker': {'color': [RSYNC, CPP, RS], 'opacity': 0.45}},
], barmode='group', yaxis={'title': {'text': 'median seconds'}},
    annotations=[{'xref': 'paper', 'yref': 'paper', 'x': 1, 'y': 1.06, 'xanchor': 'right', 'showarrow': False,
                  'text': 'solid = delta, faded = -W'}]))

# 12. The same comparison with 20 ms of latency. eng: RW7 (bare cable) and RW8a-delta-wan-apollo (netem 20 ms),
# large-text (1 GiB) update-1pct apollo → Mac, durable medians, 2 blocks each.
arms = ['rsync', 'xs-c++ delta', 'xs-rs delta', 'xs-rs -W']
figs.append(fig('12-delta-latency', '1 GiB text, 1% changed, apollo → Mac: bare 10 GbE against +20 ms RTT', [
    {'type': 'bar', 'name': '10 GbE, < 1 ms', 'x': arms, 'y': [1.414, 3.721, 1.754, 1.361], 'text': ['1.41', '3.72', '1.75', '1.36'], 'textposition': 'outside', 'marker': {'color': '#5f7fd6'}},
    {'type': 'bar', 'name': '+20 ms RTT', 'x': arms, 'y': [1.857, 3.934, 2.045, 12.375], 'text': ['1.86', '3.93', '2.05', '12.4'], 'textposition': 'outside', 'marker': {'color': '#c9a227'}},
], barmode='group', yaxis={'title': {'text': 'median seconds'}}))

# 13. Compression on the 10 GbE cable, xs-rs PR #34, large-text fresh apollo → Mac.
# eng: mac-apollo/CZ1-compress-pr34-apollo, durable medians, 3 blocks.
arms = ['rsync', 'xs-rs, no -z', 'xs-rs -z (e671c84a)', 'xs-rs -z auto (PR #34)', 'xs-rs -z1', 'xs-rs -z3']
figs.append(fig('13-compress-10g', 'Compression at 10 GbE: 8.6 GB of text, apollo → Mac (3 blocks)', [
    {'type': 'bar', 'orientation': 'h', 'y': arms, 'x': [27.618, 8.844, 4.104, 3.771, 3.663, 3.236],
     'text': ['27.6 s', '8.84 s', '4.10 s', '3.77 s', '3.66 s', '3.24 s'], 'textposition': 'outside',
     'marker': {'color': [RSYNC, RS, RS, RS, RS, RS]}}],
    height=380, margin={'l': 200, 'r': 60, 't': 70, 'b': 60}, showlegend=False,
    yaxis={'categoryorder': 'array', 'categoryarray': arms[::-1]}, xaxis={'title': {'text': 'median seconds'}}))

# 14. zstd level against delivered rate, large-text, Mac ↔ mars 10 GbE.
# main (untracked): direct/Z5-10g-zstd-levels and direct/Z4-10g-codecs samples.jsonl, median Gb/s, 6 blocks.
lv = ['none', 'fast -20', 'fast -5', 'fast -1', 'level 1', 'level 2', 'level 3']
figs.append(fig('14-zstd-levels', 'xs-c++ -z level against delivered rate, 8.6 GB text, Mac ↔ mars 10 GbE', [
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'mars sends (Z5)', 'x': ['none', 'level 1', 'level 2', 'level 3'], 'y': [4.921, 9.628, 11.253, 12.390], 'line': {'color': '#5f7fd6', 'width': 3}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'mars sends (Z4)', 'x': ['fast -20', 'fast -5', 'fast -1', 'level 1'], 'y': [5.713, 7.169, 8.339, 12.131], 'line': {'color': '#5f7fd6', 'dash': 'dot'}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'Mac sends (Z5)', 'x': ['none', 'level 1', 'level 2', 'level 3'], 'y': [3.742, 4.339, 3.232, 2.957], 'line': {'color': '#c9a227', 'width': 3}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'Mac sends (Z4)', 'x': ['fast -20', 'fast -5', 'fast -1', 'level 1'], 'y': [4.607, 4.695, 4.240, 5.568], 'line': {'color': '#c9a227', 'dash': 'dot'}},
], xaxis={'categoryorder': 'array', 'categoryarray': lv}, yaxis={'title': {'text': 'logical Gb/s (corpus bytes ÷ time)'}, 'rangemode': 'tozero'},
    shapes=[hline(9.41)], annotations=[{'x': 'none', 'y': 9.41, 'text': 'raw TCP 9.41 Gb/s', 'showarrow': False, 'yshift': 10, 'xanchor': 'left'}]))

# 15. Large files at 10 GbE, no -z. main (untracked): direct/X5-10g-baseline samples.jsonl, median durable, 6 blocks.
cells = ['1 × 8 GB, Mac → mars', '1 × 8 GB, mars → Mac', '4 files, Mac → mars', '4 files, mars → Mac', '32 files, Mac → mars', '32 files, mars → Mac']
figs.append(fig('15-10g-large', 'Large files on the 10 GbE cable (X5, 6 blocks): delivered rate', [
    {'type': 'bar', 'name': 'rsync', 'x': cells, 'y': [3.118, 2.863, 3.319, 2.898, 3.304, 3.018], 'marker': {'color': RSYNC}},
    {'type': 'bar', 'name': 'xs-c++', 'x': cells, 'y': [9.022, 8.642, 8.904, 8.521, 7.348, 8.175], 'marker': {'color': CPP}},
], barmode='group', yaxis={'title': {'text': 'Gb/s'}, 'range': [0, 10.5]}, shapes=[hline(9.41)],
    annotations=[{'x': 5, 'y': 9.41, 'text': 'raw TCP', 'showarrow': False, 'yshift': 10}]))

# 16. lab3: congress small-real (1.1 GB, 118,594 files) at four sender cores, Pi ↔ Pi gigabit.
# lab3: l-{neo,orion}-k4-small-real.jsonl, median seconds, 3 blocks.
arms = ['tar', 'tar | zstd -1 | ssh', '8 streams, zstd -3', 'xs-c++', 'xs-c++ -z auto', 'rsync', 'rsync -z']
cols = [GREY, GREY, GREY, CPP, CPP, RSYNC, RSYNC]
figs.append(fig('16-lab3-congress', 'lab3: congress (118,594 files), Pi 5 ↔ Pi 4 over gigabit, four sender cores', [
    {'type': 'bar', 'name': 'neo (Pi 5) → orion (Pi 4)', 'x': arms, 'y': [26.83, 21.46, 28.15, 32.73, 31.14, 47.65, 32.50], 'marker': {'color': '#5f7fd6'}},
    {'type': 'bar', 'name': 'orion (Pi 4) → neo (Pi 5)', 'x': arms, 'y': [67.99, 63.11, 38.85, 42.91, 46.08, 74.12, 80.83], 'marker': {'color': '#c9a227'}},
], barmode='group', yaxis={'title': {'text': 'median seconds (fresh copy, to durable)'}}))

# 17. lab3: the automatic level on a weak sender. lab3: l-orion-k{1,2,4}-large-text.jsonl, orion → neo, median seconds.
k = ['4 cores', '2 cores', '1 core']
figs.append(fig('17-lab3-auto-level', 'lab3: 1 GB of text from the Pi 4, by sender cores: automatic -z against fixed levels', [
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'tar (no compression)', 'x': k, 'y': [23.99, 20.10, 28.38], 'line': {'color': GREY, 'dash': 'dot'}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'xs-c++ -z auto', 'x': k, 'y': [16.29, 21.23, 41.10], 'line': {'color': CPP, 'width': 3}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'xs-c++ -z1', 'x': k, 'y': [16.94, 17.07, 26.75], 'line': {'color': '#ffb366', 'width': 3}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'xs-c++ -z3', 'x': k, 'y': [42.50, 55.56, 70.34], 'line': {'color': '#a65300'}},
], yaxis={'title': {'text': 'median seconds'}, 'rangemode': 'tozero'}))

# 18. lab2 per cell against rsync. rust-ds: lab2-results/contest.json (2026-10-23 08:12Z), durable geomeans.
cells = ['congress fresh', 'congress no-op', 'congress 10% update', 'congress 1% update', 'laikav2 fresh', 'laikav2 no-op',
         'laikav2 0.1% update', 'laikav2 1% update', 'laikav2 10% update', 'real-projects fresh', 'real-projects no-op']
rs_ = [3.285, 1.671, 1.480, 1.774, 1.401, 0.477, 0.467, 0.488, 0.542, 20.055, 3.770]
cpp = [3.400, 0.826, 1.330, 1.050, 1.325, 0.421, 0.380, 0.411, 0.485, 29.298, 1.793]
rst = [2.857, 0.772, 1.159, 0.884, 1.151, 0.368, 0.375, 0.386, 0.469, 42.805, 2.983]
figs.append(fig('18-lab2-cells', 'lab2 (VPS → AWS, 11 ms): each implementation ÷ rsync, latest contest', [
    {'type': 'bar', 'orientation': 'h', 'name': 'xs-c++', 'y': cells, 'x': [round(c / r, 3) for c, r in zip(cpp, rs_)], 'marker': {'color': CPP}},
    {'type': 'bar', 'orientation': 'h', 'name': 'xs-rs', 'y': cells, 'x': [round(c / r, 3) for c, r in zip(rst, rs_)], 'marker': {'color': RS}},
], barmode='group', height=560, margin={'l': 170, 'r': 30, 't': 70, 'b': 60},
    yaxis={'categoryorder': 'array', 'categoryarray': cells[::-1]}, xaxis={'title': {'text': 'time ÷ rsync time (below 1 = faster)'}},
    shapes=[vline(1)]))

# 19. xs-rs size. rust-ds history, lines of .rs (agentB loc.py).
when = ['10-20 01:27', '10-20 01:47', '10-20 23:38', '10-21 13:34', '10-21 15:55', '10-21 19:44', '10-22 04:06', '10-22 19:46', '10-23 09:11']
figs.append(fig('19-xsrs-size', 'xs-rs grows: lines of Rust on rust-ds', [
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'xs-rs/src', 'x': when, 'y': [0, 2080, 7844, 9321, 10766, 10827, 10894, 10935, 11068], 'line': {'color': RS, 'width': 3}},
    {'type': 'scatter', 'mode': 'lines+markers', 'name': 'all of rs/ (with tests, xs-wire)', 'x': when, 'y': [1212, 3687, 13078, 14959, 16453, 16514, 16610, 16651, 16784], 'line': {'color': '#e07a8e', 'dash': 'dot'}},
], yaxis={'title': {'text': 'lines'}, 'rangemode': 'tozero'}, xaxis={'title': {'text': 'UTC'}},
    annotations=[{'x': '10-20 01:47', 'y': 2080, 'text': 'PR #3 MVP', 'showarrow': True, 'ax': -50, 'ay': -50},
                 {'x': '10-21 13:34', 'y': 9321, 'text': 'port complete (#15)', 'showarrow': True, 'ax': -60, 'ay': -40},
                 {'x': '10-21 15:55', 'y': 10766, 'text': 'pipeline PRs #18–#30', 'showarrow': True, 'ax': 40, 'ay': 40}]))

# 20. lab3 four-tool comparison, laikav2 (6.9 GB), orion → neo. lab3: tools-orion.jsonl.
arms = ['xs-rs before PR #34', 'rsync -z', 'xs-c++', 'rsync', 'xs-rs with PR #34']
figs.append(fig('20-lab3-pr34', 'laikav2 (6.9 GB) from the Pi 4 over gigabit: what PR #34 changed', [
    {'type': 'bar', 'orientation': 'h', 'y': arms, 'x': [257.2, 232.2, 106.1, 84.75, 56.7],
     'text': ['257 s', '232 s', '106 s', '84.8 s', '56.7 s'], 'textposition': 'outside', 'marker': {'color': [RS, RSYNC, CPP, RSYNC, RS]}}],
    height=360, margin={'l': 170, 'r': 60, 't': 70, 'b': 60}, showlegend=False,
    yaxis={'categoryorder': 'array', 'categoryarray': arms[::-1]}, xaxis={'title': {'text': 'seconds'}}))



# HoloChart's font covers Latin-1 and common punctuation; anything else (arrows) makes it fetch a
# fallback font from a CDN, which dashboard.mk7s.dev's CSP refuses. Same stand-ins as src/charts.ts.
def font_safe(v):
    if isinstance(v, str):
        return v.replace(' ↔ ', '–').replace('↔', '–').replace('→', '>').replace('÷', '/')
    if isinstance(v, list):
        return [font_safe(x) for x in v]
    if isinstance(v, dict):
        return {k: font_safe(x) for k, x in v.items()}
    return v


print(json.dumps(font_safe(figs), indent=1, ensure_ascii=False))
