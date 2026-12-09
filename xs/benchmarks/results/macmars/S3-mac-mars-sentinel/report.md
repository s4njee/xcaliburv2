# S3-mac-mars-sentinel

Hour by hour, the A/A ratio stays within 5% of 1 and the xs to rsync ratio stays where E6b's rsync arm put it.

- Kind: screening. Primary metric: `wall_s`. Control arm: `xs`.
- Smallest effect of interest: 5%. Interval level: 95.0%.
- Runs: 20261018T144634Z-S3-mac-mars-sentinel-s0001, 20261018T144634Z-S3-mac-mars-sentinel-s0002.
- Valid blocks: 32. Voided block attempts: 0.
- **Fewer than 8 blocks in some cells: estimates only, no verdict.**

## Ratio to the control

Time of the arm divided by time of the control in the same block; below 1 is faster. The interval is the paired t interval; the robust column is the Hodges-Lehmann estimate with its distribution-free interval.

| Cell | Arm | Blocks | Ratio | Robust | p | Verdict |
|---|---|---|---|---|---|---|
| `mixed-bimodal.fresh.mac-mars.sender.warm` | again | 4 | 1.041 [0.987, 1.098] | 1.041 | 0.2500 | too few blocks |
| `mixed-bimodal.fresh.mac-mars.sender.warm` | rsync | 4 | 3.127 [2.160, 4.526] | 3.122 | 0.1250 | too few blocks |
| `mixed-bimodal.fresh.mars-mac.receiver.warm` | again | 4 | 1.060 [0.868, 1.295] | 1.036 | 0.6250 | too few blocks |
| `mixed-bimodal.fresh.mars-mac.receiver.warm` | rsync | 4 | 2.338 [2.020, 2.707] | 2.314 | 0.1250 | too few blocks |
| `mixed-bimodal.noop.mac-mars.sender.warm` | again | 4 | 1.006 [0.976, 1.036] | 1.008 | 0.6250 | too few blocks |
| `mixed-bimodal.noop.mac-mars.sender.warm` | rsync | 4 | 1.381 [1.201, 1.589] | 1.386 | 0.1250 | too few blocks |
| `mixed-bimodal.noop.mars-mac.receiver.warm` | again | 4 | 0.978 [0.786, 1.217] | 0.978 | 1.0000 | too few blocks |
| `mixed-bimodal.noop.mars-mac.receiver.warm` | rsync | 4 | 1.164 [0.901, 1.502] | 1.164 | 0.2500 | too few blocks |
| `small-flat.fresh.mac-mars.sender.warm` | again | 4 | 0.978 [0.854, 1.119] | 0.991 | 0.6250 | too few blocks |
| `small-flat.fresh.mac-mars.sender.warm` | rsync | 4 | 1.746 [0.653, 4.672] | 1.302 | 0.1250 | too few blocks |
| `small-flat.fresh.mars-mac.receiver.warm` | again | 4 | 0.979 [0.847, 1.130] | 0.979 | 0.7500 | too few blocks |
| `small-flat.fresh.mars-mac.receiver.warm` | rsync | 4 | 1.529 [1.320, 1.771] | 1.529 | 0.1250 | too few blocks |
| `small-flat.noop.mac-mars.sender.warm` | again | 4 | 1.142 [1.021, 1.277] | 1.142 | 0.1250 | too few blocks |
| `small-flat.noop.mac-mars.sender.warm` | rsync | 4 | 2.150 [1.692, 2.731] | 2.027 | 0.1250 | too few blocks |
| `small-flat.noop.mars-mac.receiver.warm` | again | 4 | 0.922 [0.824, 1.030] | 0.923 | 0.1250 | too few blocks |
| `small-flat.noop.mars-mac.receiver.warm` | rsync | 4 | 1.677 [1.425, 1.973] | 1.677 | 0.1250 | too few blocks |

This is a screening experiment: the p-values are unadjusted and nothing here is a claim. A candidate is re-measured in a confirmatory run.

## Other metrics

Descriptive only; the same ratio and interval for each.

| Cell | Arm | `cpu_s` | `durable_s` | `rss_bytes` |
|---|---|---|---|---|
| `mixed-bimodal.fresh.mac-mars.sender.warm` | again | 0.997 [0.842, 1.179] | 1.027 [0.955, 1.104] | 1.032 [0.926, 1.152] |
| `mixed-bimodal.fresh.mac-mars.sender.warm` | rsync | 1.309 [1.076, 1.592] | 2.730 [1.916, 3.890] | 0.077 [0.069, 0.086] |
| `mixed-bimodal.fresh.mars-mac.receiver.warm` | again | 1.025 [0.940, 1.117] | 1.056 [0.866, 1.288] | 1.053 [0.866, 1.281] |
| `mixed-bimodal.fresh.mars-mac.receiver.warm` | rsync | 1.291 [1.190, 1.401] | 2.301 [1.996, 2.652] | 1.553 [1.350, 1.786] |
| `mixed-bimodal.noop.mac-mars.sender.warm` | again | 1.016 [0.896, 1.152] | 1.006 [0.977, 1.037] | 1.000 [0.976, 1.024] |
| `mixed-bimodal.noop.mac-mars.sender.warm` | rsync | 0.258 [0.245, 0.271] | 1.376 [1.203, 1.573] | 0.892 [0.837, 0.951] |
| `mixed-bimodal.noop.mars-mac.receiver.warm` | again | 0.996 [0.925, 1.072] | 0.985 [0.834, 1.162] | 0.995 [0.916, 1.081] |
| `mixed-bimodal.noop.mars-mac.receiver.warm` | rsync | 0.383 [0.346, 0.423] | 1.119 [0.877, 1.427] | 0.827 [0.810, 0.845] |
| `small-flat.fresh.mac-mars.sender.warm` | again | 1.042 [0.769, 1.413] | 0.978 [0.871, 1.100] | 0.982 [0.775, 1.243] |
| `small-flat.fresh.mac-mars.sender.warm` | rsync | 0.644 [0.407, 1.020] | 1.659 [0.663, 4.150] | 0.098 [0.083, 0.114] |
| `small-flat.fresh.mars-mac.receiver.warm` | again | 0.978 [0.903, 1.060] | 0.978 [0.842, 1.135] | 0.980 [0.828, 1.160] |
| `small-flat.fresh.mars-mac.receiver.warm` | rsync | 1.340 [1.252, 1.434] | 1.520 [1.309, 1.763] | 1.560 [1.318, 1.846] |
| `small-flat.noop.mac-mars.sender.warm` | again | 0.864 [0.698, 1.071] | 1.137 [1.013, 1.274] | 0.957 [0.898, 1.021] |
| `small-flat.noop.mac-mars.sender.warm` | rsync | 0.211 [0.140, 0.320] | 2.126 [1.677, 2.695] | 0.662 [0.631, 0.694] |
| `small-flat.noop.mars-mac.receiver.warm` | again | 0.945 [0.848, 1.053] | 0.931 [0.833, 1.040] | 0.728 [0.131, 4.046] |
| `small-flat.noop.mars-mac.receiver.warm` | rsync | 0.481 [0.360, 0.643] | 1.580 [1.418, 1.760] | 0.288 [0.105, 0.789] |

## Absolute `wall_s`

Geometric mean over valid blocks, in seconds.

| Cell | again | rsync | xs |
|---|---|---|---|
| `mixed-bimodal.fresh.mac-mars.sender.warm` | 1.707 | 5.129 | 1.641 |
| `mixed-bimodal.fresh.mars-mac.receiver.warm` | 4.162 | 9.179 | 3.925 |
| `mixed-bimodal.noop.mac-mars.sender.warm` | 0.249 | 0.342 | 0.247 |
| `mixed-bimodal.noop.mars-mac.receiver.warm` | 0.298 | 0.355 | 0.305 |
| `small-flat.fresh.mac-mars.sender.warm` | 3.698 | 6.604 | 3.781 |
| `small-flat.fresh.mars-mac.receiver.warm` | 18.670 | 29.166 | 19.076 |
| `small-flat.noop.mac-mars.sender.warm` | 0.378 | 0.711 | 0.331 |
| `small-flat.noop.mars-mac.receiver.warm` | 0.523 | 0.951 | 0.567 |

## Noise

Standard deviation of the block log-ratios, and the blocks that would give 80% power for the 95% interval to exclude 1 at a true effect of 3%, and for the verdict equivalent at no effect.

| Cell | Arm | sigma_d | Blocks to detect 3% | Blocks for equivalent at 3% |
|---|---|---|---|---|
| `mixed-bimodal.fresh.mac-mars.sender.warm` | again | 0.0334 | 13 | 16 |
| `mixed-bimodal.fresh.mac-mars.sender.warm` | rsync | 0.2324 | 487 | 652 |
| `mixed-bimodal.fresh.mars-mac.receiver.warm` | again | 0.1257 | 144 | 192 |
| `mixed-bimodal.fresh.mars-mac.receiver.warm` | rsync | 0.0919 | 78 | 104 |
| `mixed-bimodal.noop.mac-mars.sender.warm` | again | 0.0188 | 8 | 8 |
| `mixed-bimodal.noop.mac-mars.sender.warm` | rsync | 0.0879 | 72 | 95 |
| `mixed-bimodal.noop.mars-mac.receiver.warm` | again | 0.1375 | 172 | 230 |
| `mixed-bimodal.noop.mars-mac.receiver.warm` | rsync | 0.1604 | 233 | 312 |
| `small-flat.fresh.mac-mars.sender.warm` | again | 0.0849 | 67 | 89 |
| `small-flat.fresh.mac-mars.sender.warm` | rsync | 0.6184 | 3433 | 4601 |
| `small-flat.fresh.mars-mac.receiver.warm` | again | 0.0905 | 76 | 101 |
| `small-flat.fresh.mars-mac.receiver.warm` | rsync | 0.0923 | 79 | 105 |
| `small-flat.noop.mac-mars.sender.warm` | again | 0.0703 | 47 | 62 |
| `small-flat.noop.mac-mars.sender.warm` | rsync | 0.1505 | 206 | 275 |
| `small-flat.noop.mars-mac.receiver.warm` | again | 0.0702 | 47 | 62 |
| `small-flat.noop.mars-mac.receiver.warm` | rsync | 0.1023 | 96 | 128 |
