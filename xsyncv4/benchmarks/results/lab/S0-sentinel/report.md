# S0-sentinel

Hour by hour, the A/A ratio stays within 3% of 1 and the xs to rsync ratio stays where the baseline put it.

- Kind: screening. Primary metric: `wall_s`. Control arm: `xs`.
- Smallest effect of interest: 3%. Interval level: 95.0%.
- Runs: 20261014T020701Z-S0-sentinel-s0001, 20261014T020707Z-S0-sentinel-s0002, 20261014T020709Z-S0-sentinel-s0003, 20261014T020712Z-S0-sentinel-s0004, 20261014T020714Z-S0-sentinel-s0005, 20261014T020716Z-S0-sentinel-s0006, 20261014T020718Z-S0-sentinel-s0007, 20261014T020721Z-S0-sentinel-s0008, 20261014T020723Z-S0-sentinel-s0009, 20261014T020725Z-S0-sentinel-s0010, 20261014T020728Z-S0-sentinel-s0011, 20261014T020730Z-S0-sentinel-s0012.
- Valid blocks: 265. Voided block attempts: 69.

## Ratio to the control

Time of the arm divided by time of the control in the same block; below 1 is faster. The interval is the paired t interval; the robust column is the Hodges-Lehmann estimate with its distribution-free interval.

| Cell | Arm | Blocks | Ratio | Robust | p | Verdict |
|---|---|---|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | again | 30 | 0.999 [0.998, 1.001] | 1.000 [0.998, 1.001] | 0.5506 | equivalent |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync | 30 | 1.006 [1.003, 1.008] | 1.006 [1.003, 1.008] | 0.0000 | equivalent |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | again | 36 | 1.000 [0.995, 1.006] | 1.001 [0.997, 1.006] | 0.8610 | equivalent |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync | 36 | 0.966 [0.959, 0.973] | 0.968 [0.960, 0.975] | 0.0000 | inconclusive |
| `mixed-bimodal.noop.freya-neo.sender.warm` | again | 31 | 0.999 [0.976, 1.023] | 1.000 [0.976, 1.023] | 0.9372 | equivalent |
| `mixed-bimodal.noop.freya-neo.sender.warm` | rsync | 31 | 1.568 [1.532, 1.605] | 1.568 [1.534, 1.601] | 0.0000 | slower |
| `mixed-bimodal.noop.neo-freya.sender.warm` | again | 36 | 1.011 [0.997, 1.025] | 1.011 [0.996, 1.026] | 0.1201 | equivalent |
| `mixed-bimodal.noop.neo-freya.sender.warm` | rsync | 36 | 1.487 [1.471, 1.504] | 1.488 [1.470, 1.506] | 0.0000 | slower |
| `small-flat.fresh.freya-neo.sender.warm` | again | 30 | 1.000 [0.992, 1.007] | 1.000 [0.993, 1.007] | 0.9507 | equivalent |
| `small-flat.fresh.freya-neo.sender.warm` | rsync | 30 | 1.030 [1.007, 1.055] | 1.025 [1.003, 1.054] | 0.0134 | inconclusive |
| `small-flat.fresh.neo-freya.sender.warm` | again | 36 | 1.002 [0.992, 1.012] | 1.003 [0.992, 1.013] | 0.6892 | equivalent |
| `small-flat.fresh.neo-freya.sender.warm` | rsync | 36 | 1.328 [1.210, 1.458] | 1.283 [1.131, 1.477] | 0.0000 | slower |
| `small-flat.noop.freya-neo.sender.warm` | again | 30 | 0.999 [0.972, 1.027] | 1.006 [0.974, 1.028] | 0.9289 | equivalent |
| `small-flat.noop.freya-neo.sender.warm` | rsync | 30 | 2.400 [2.336, 2.466] | 2.401 [2.337, 2.473] | 0.0000 | slower |
| `small-flat.noop.neo-freya.sender.warm` | again | 36 | 1.010 [0.978, 1.043] | 1.012 [0.986, 1.040] | 0.5463 | inconclusive |
| `small-flat.noop.neo-freya.sender.warm` | rsync | 36 | 2.472 [2.374, 2.574] | 2.479 [2.382, 2.575] | 0.0000 | slower |

This is a screening experiment: the p-values are unadjusted and nothing here is a claim. A candidate is re-measured in a confirmatory run.

## Other metrics

Descriptive only; the same ratio and interval for each.

| Cell | Arm | `cpu_s` | `durable_s` | `rss_bytes` |
|---|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | again | 1.002 [0.994, 1.011] | 0.997 [0.992, 1.001] | 1.001 [0.997, 1.005] |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync | 0.510 [0.505, 0.515] | 1.004 [0.999, 1.009] | 0.100 [0.099, 0.100] |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | again | 0.995 [0.976, 1.014] | 1.000 [0.995, 1.005] | 1.001 [0.998, 1.004] |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync | 0.475 [0.464, 0.486] | 0.966 [0.959, 0.973] | 0.130 [0.128, 0.133] |
| `mixed-bimodal.noop.freya-neo.sender.warm` | again | 0.994 [0.974, 1.014] | 1.000 [0.979, 1.023] | 1.009 [0.998, 1.020] |
| `mixed-bimodal.noop.freya-neo.sender.warm` | rsync | 0.521 [0.506, 0.537] | 1.551 [1.517, 1.585] | 0.693 [0.680, 0.705] |
| `mixed-bimodal.noop.neo-freya.sender.warm` | again | 1.012 [0.987, 1.037] | 1.011 [0.996, 1.025] | 1.001 [0.996, 1.007] |
| `mixed-bimodal.noop.neo-freya.sender.warm` | rsync | 0.552 [0.540, 0.564] | 1.484 [1.462, 1.507] | 0.713 [0.703, 0.724] |
| `small-flat.fresh.freya-neo.sender.warm` | again | 1.003 [0.994, 1.012] | 1.001 [0.995, 1.007] | 1.004 [0.993, 1.016] |
| `small-flat.fresh.freya-neo.sender.warm` | rsync | 0.669 [0.654, 0.684] | 1.027 [1.005, 1.050] | 0.101 [0.100, 0.102] |
| `small-flat.fresh.neo-freya.sender.warm` | again | 1.000 [0.980, 1.021] | 1.004 [0.994, 1.015] | 1.014 [0.949, 1.083] |
| `small-flat.fresh.neo-freya.sender.warm` | rsync | 0.693 [0.677, 0.708] | 1.316 [1.201, 1.443] | 0.134 [0.124, 0.145] |
| `small-flat.noop.freya-neo.sender.warm` | again | 1.007 [0.976, 1.039] | 0.998 [0.971, 1.025] | 1.002 [0.993, 1.011] |
| `small-flat.noop.freya-neo.sender.warm` | rsync | 0.825 [0.799, 0.851] | 2.355 [2.296, 2.417] | 0.462 [0.457, 0.468] |
| `small-flat.noop.neo-freya.sender.warm` | again | 1.033 [0.985, 1.083] | 1.012 [0.984, 1.041] | 0.994 [0.987, 1.001] |
| `small-flat.noop.neo-freya.sender.warm` | rsync | 0.802 [0.758, 0.850] | 2.450 [2.355, 2.548] | 0.572 [0.565, 0.580] |

## Absolute `wall_s`

Geometric mean over valid blocks, in seconds.

| Cell | again | rsync | xs |
|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | 12.231 | 12.308 | 12.238 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | 12.661 | 12.228 | 12.655 |
| `mixed-bimodal.noop.freya-neo.sender.warm` | 0.222 | 0.349 | 0.223 |
| `mixed-bimodal.noop.neo-freya.sender.warm` | 0.182 | 0.267 | 0.180 |
| `small-flat.fresh.freya-neo.sender.warm` | 5.984 | 6.167 | 5.986 |
| `small-flat.fresh.neo-freya.sender.warm` | 3.403 | 4.511 | 3.396 |
| `small-flat.noop.freya-neo.sender.warm` | 0.289 | 0.694 | 0.289 |
| `small-flat.noop.neo-freya.sender.warm` | 0.254 | 0.622 | 0.252 |

## Noise

Standard deviation of the block log-ratios, and the blocks that would give 80% power for the 95% interval to exclude 1 at a true effect of 3%, and for the verdict equivalent at no effect.

| Cell | Arm | sigma_d | Blocks to detect 3% | Blocks for equivalent at 3% |
|---|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | again | 0.0051 | 8 | 8 |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync | 0.0063 | 8 | 8 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | again | 0.0155 | 8 | 8 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync | 0.0217 | 8 | 8 |
| `mixed-bimodal.noop.freya-neo.sender.warm` | again | 0.0643 | 40 | 52 |
| `mixed-bimodal.noop.freya-neo.sender.warm` | rsync | 0.0639 | 39 | 52 |
| `mixed-bimodal.noop.neo-freya.sender.warm` | again | 0.0408 | 17 | 22 |
| `mixed-bimodal.noop.neo-freya.sender.warm` | rsync | 0.0332 | 12 | 16 |
| `small-flat.fresh.freya-neo.sender.warm` | again | 0.0198 | 8 | 8 |
| `small-flat.fresh.freya-neo.sender.warm` | rsync | 0.0624 | 37 | 49 |
| `small-flat.fresh.neo-freya.sender.warm` | again | 0.0299 | 11 | 13 |
| `small-flat.fresh.neo-freya.sender.warm` | rsync | 0.2754 | 683 | 915 |
| `small-flat.noop.freya-neo.sender.warm` | again | 0.0737 | 51 | 68 |
| `small-flat.noop.freya-neo.sender.warm` | rsync | 0.0729 | 50 | 66 |
| `small-flat.noop.neo-freya.sender.warm` | again | 0.0943 | 82 | 109 |
| `small-flat.noop.neo-freya.sender.warm` | rsync | 0.1194 | 130 | 174 |

## Voided attempts

- neo does not answer ping
