# Benchmark conclusions and action items

This file records reviewed conclusions and follow-up work. The automatically
updated latest-block summaries live in `../experiment-results.md`.

## T7: compression on neo/freya gigabit Ethernet

**Conclusion:** Compression does not hurt incompressible workloads in the tested
neo/freya gigabit case. Adaptive `xs -z` and fixed level 1 matched uncompressed
`xs -a` within the experiment's 3% equivalence margin. Compression also lets
compressible text exceed the link's physical rate in logical bytes delivered.

The valid incompressible evidence is eight paired blocks on `large-mixed`,
neo → freya: adaptive compression had a time ratio of 0.999 (95% interval
0.997–1.001), with geometric mean times of 77.251 s compressed and 77.297 s
uncompressed. This settles the observed time cost here; it does not establish
equivalence on every host, cache state, direction, CPU cost, or workload.

**Action Item:** Turn on adaptive compression by default. Keep an explicit way to
disable compression. This is an open implementation task; the product default
has not been changed by this note.

Evidence: [T7 decisions](results/trees/T7-neo-freya-compress/tree.md),
[incompressible analysis](results/lab/N1g-compress-cost/report.md), and
[text compression analysis](results/lab/Z3-1g-compress/report.md).

## T9: incremental backups on neo/freya

**Research in progress:** determine whether scanning unchanged files, reusing an
existing backup, or transferring changed data limits repeat backups. The first
map compares compressed xs, whole-file compressed xs, and compressed rsync at
0.1%, 1%, and 10% changed files, using real-congress and mixed-bimodal in both
directions. Uncompressed xs is reserved for a targeted follow-up if scan tuning
does not help. Atomic writes stay enabled throughout.

The six-sample smoke test passed full-tree and edited-file verification for all
three tools in both directions. This validates the harness, not performance.
No performance conclusion has been drawn yet.

[Design and decision rules](experiments/INCREMENTAL.md) ·
[Original gigabit tree](experiments/trees/retired/T9-neo-freya-incremental.toml)

## T10: incremental backups over USB 2.5 GbE

After the adapter change, T9's partial gigabit data was retained and the same
design restarted with independent blocks, new `-2g5` experiment IDs, and the
`neo-freya-usb-2g5` link. T5/T7 fillers and old gigabit sentinels are retired.
The new direct cable negotiated 2500 Mb/s at both ends and passed preflight.
No performance conclusion is available yet.

[USB tree definition](experiments/trees/T10-neo-freya-incremental-2g5.toml)

## T11: Mac/neo psample

Started after full corpus verification and preflight passed. The pinned
21.05 GB psample tree will
compare xs and GNU rsync, plain and compressed, with hard links preserved and
eight paired blocks in both directions (64 initial samples). Each candidate
with a clear gain has its own independent confirmation; unresolved evidence
is repeated once and then held for review.

Both endpoints are now configured and preflight passed. The Mac negotiates
10GbE; neo uses a 5 Gb/s USB bus. Four-stream TCP measured 1.48 Gb/s toward neo
and 2.29 Gb/s back, with retransmissions toward neo. Pinned-corpus staging and full verification passed before launch. Mars/freya historical data remains
separate.

[Design and readiness requirements](experiments/PSAMPLE-MAC-NEO.md) ·
[Tree definition](experiments/trees/T11-mac-neo-psample.toml)
