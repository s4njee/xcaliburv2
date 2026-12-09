# E3f-ciphers

On the Pi, AES-GCM is cheaper than ChaCha20 and makes byte-bound copies faster for both tools.

- Kind: screening. Primary metric: `wall_s`. Control arm: `xs`.
- Smallest effect of interest: 3%. Interval level: 95.0%.
- Runs: 20261014T220708Z-E3f-ciphers.
- Valid blocks: 40. Voided block attempts: 0.

## Ratio to the control

Time of the arm divided by time of the control in the same block; below 1 is faster. The interval is the paired t interval; the robust column is the Hodges-Lehmann estimate with its distribution-free interval.

| Cell | Arm | Blocks | Ratio | Robust | p | Verdict |
|---|---|---|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | xs-aes128 | 10 | 0.990 [0.983, 0.998] | 0.993 [0.979, 0.996] | 0.0039 | equivalent |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | xs-aes256 | 10 | 0.996 [0.990, 1.001] | 0.995 [0.990, 1.001] | 0.1113 | equivalent |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync | 10 | 1.009 [1.002, 1.017] | 1.010 [1.001, 1.017] | 0.0254 | equivalent |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync-aes128 | 10 | 1.013 [1.010, 1.017] | 1.013 [1.009, 1.017] | 0.0020 | equivalent |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | xs-aes128 | 10 | 0.984 [0.973, 0.995] | 0.984 [0.973, 0.996] | 0.0117 | equivalent |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | xs-aes256 | 10 | 0.988 [0.974, 1.002] | 0.988 [0.976, 1.001] | 0.0918 | equivalent |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync | 10 | 0.945 [0.932, 0.958] | 0.945 [0.932, 0.958] | 0.0020 | faster |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync-aes128 | 10 | 0.940 [0.927, 0.952] | 0.940 [0.928, 0.951] | 0.0020 | faster |
| `mixed-threshold.fresh.freya-neo.sender.warm` | xs-aes128 | 10 | 0.991 [0.985, 0.997] | 0.993 [0.984, 0.996] | 0.0020 | equivalent |
| `mixed-threshold.fresh.freya-neo.sender.warm` | xs-aes256 | 10 | 0.992 [0.985, 0.999] | 0.993 [0.985, 0.998] | 0.0098 | equivalent |
| `mixed-threshold.fresh.freya-neo.sender.warm` | rsync | 10 | 1.014 [1.002, 1.026] | 1.017 [1.001, 1.027] | 0.0332 | equivalent |
| `mixed-threshold.fresh.freya-neo.sender.warm` | rsync-aes128 | 10 | 1.011 [1.000, 1.023] | 1.012 [0.999, 1.021] | 0.0488 | equivalent |
| `mixed-threshold.fresh.neo-freya.sender.warm` | xs-aes128 | 10 | 0.998 [0.988, 1.007] | 0.998 [0.988, 1.008] | 0.5918 | equivalent |
| `mixed-threshold.fresh.neo-freya.sender.warm` | xs-aes256 | 10 | 0.993 [0.976, 1.010] | 0.997 [0.975, 1.008] | 0.3867 | equivalent |
| `mixed-threshold.fresh.neo-freya.sender.warm` | rsync | 10 | 0.939 [0.927, 0.950] | 0.937 [0.924, 0.949] | 0.0020 | faster |
| `mixed-threshold.fresh.neo-freya.sender.warm` | rsync-aes128 | 10 | 0.935 [0.924, 0.946] | 0.934 [0.922, 0.945] | 0.0020 | faster |

This is a screening experiment: the p-values are unadjusted and nothing here is a claim. A candidate is re-measured in a confirmatory run.

## Other metrics

Descriptive only; the same ratio and interval for each.

| Cell | Arm | `cpu_s` | `durable_s` | `rss_bytes` |
|---|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | xs-aes128 | 0.901 [0.881, 0.922] | 0.993 [0.985, 1.002] | 1.004 [0.998, 1.011] |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | xs-aes256 | 0.906 [0.888, 0.925] | 0.993 [0.988, 0.998] | 1.002 [0.994, 1.011] |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync | 0.504 [0.490, 0.518] | 1.009 [0.998, 1.020] | 0.100 [0.098, 0.102] |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync-aes128 | 0.444 [0.421, 0.469] | 1.010 [1.001, 1.019] | 0.099 [0.098, 0.100] |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | xs-aes128 | 0.876 [0.838, 0.916] | 0.983 [0.972, 0.994] | 0.998 [0.991, 1.005] |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | xs-aes256 | 0.870 [0.841, 0.899] | 0.987 [0.974, 1.001] | 0.998 [0.992, 1.005] |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync | 0.453 [0.432, 0.475] | 0.944 [0.930, 0.959] | 0.123 [0.119, 0.128] |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync-aes128 | 0.309 [0.291, 0.328] | 0.938 [0.925, 0.952] | 0.118 [0.116, 0.121] |
| `mixed-threshold.fresh.freya-neo.sender.warm` | xs-aes128 | 0.893 [0.866, 0.921] | 0.988 [0.978, 0.997] | 0.999 [0.997, 1.002] |
| `mixed-threshold.fresh.freya-neo.sender.warm` | xs-aes256 | 0.887 [0.860, 0.914] | 0.989 [0.984, 0.993] | 1.001 [0.996, 1.006] |
| `mixed-threshold.fresh.freya-neo.sender.warm` | rsync | 0.408 [0.395, 0.422] | 1.003 [0.989, 1.017] | 0.122 [0.120, 0.124] |
| `mixed-threshold.fresh.freya-neo.sender.warm` | rsync-aes128 | 0.332 [0.320, 0.344] | 1.007 [0.993, 1.020] | 0.121 [0.118, 0.125] |
| `mixed-threshold.fresh.neo-freya.sender.warm` | xs-aes128 | 0.848 [0.816, 0.881] | 0.998 [0.988, 1.007] | 1.002 [0.998, 1.006] |
| `mixed-threshold.fresh.neo-freya.sender.warm` | xs-aes256 | 0.871 [0.834, 0.910] | 0.993 [0.976, 1.011] | 1.002 [0.999, 1.005] |
| `mixed-threshold.fresh.neo-freya.sender.warm` | rsync | 0.449 [0.430, 0.470] | 0.940 [0.928, 0.951] | 0.127 [0.125, 0.130] |
| `mixed-threshold.fresh.neo-freya.sender.warm` | rsync-aes128 | 0.289 [0.270, 0.309] | 0.935 [0.924, 0.947] | 0.123 [0.121, 0.125] |

## Absolute `wall_s`

Geometric mean over valid blocks, in seconds.

| Cell | rsync | rsync-aes128 | xs | xs-aes128 | xs-aes256 |
|---|---|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | 12.384 | 12.432 | 12.270 | 12.152 | 12.217 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | 12.257 | 12.188 | 12.972 | 12.763 | 12.819 |
| `mixed-threshold.fresh.freya-neo.sender.warm` | 13.342 | 13.307 | 13.157 | 13.040 | 13.051 |
| `mixed-threshold.fresh.neo-freya.sender.warm` | 13.152 | 13.101 | 14.013 | 13.980 | 13.910 |

## Noise

Standard deviation of the block log-ratios, and the blocks that would give 80% power for the 95% interval to exclude 1 at a true effect of 3%, and for the verdict equivalent at no effect.

| Cell | Arm | sigma_d | Blocks to detect 3% | Blocks for equivalent at 3% |
|---|---|---|---|---|
| `mixed-bimodal.fresh.freya-neo.sender.warm` | xs-aes128 | 0.0107 | 8 | 8 |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | xs-aes256 | 0.0076 | 8 | 8 |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync | 0.0104 | 8 | 8 |
| `mixed-bimodal.fresh.freya-neo.sender.warm` | rsync-aes128 | 0.0050 | 8 | 8 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | xs-aes128 | 0.0154 | 8 | 8 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | xs-aes256 | 0.0198 | 8 | 8 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync | 0.0195 | 8 | 8 |
| `mixed-bimodal.fresh.neo-freya.sender.warm` | rsync-aes128 | 0.0183 | 8 | 8 |
| `mixed-threshold.fresh.freya-neo.sender.warm` | xs-aes128 | 0.0085 | 8 | 8 |
| `mixed-threshold.fresh.freya-neo.sender.warm` | xs-aes256 | 0.0096 | 8 | 8 |
| `mixed-threshold.fresh.freya-neo.sender.warm` | rsync | 0.0168 | 8 | 8 |
| `mixed-threshold.fresh.freya-neo.sender.warm` | rsync-aes128 | 0.0153 | 8 | 8 |
| `mixed-threshold.fresh.neo-freya.sender.warm` | xs-aes128 | 0.0136 | 8 | 8 |
| `mixed-threshold.fresh.neo-freya.sender.warm` | xs-aes256 | 0.0241 | 8 | 9 |
| `mixed-threshold.fresh.neo-freya.sender.warm` | rsync | 0.0175 | 8 | 8 |
| `mixed-threshold.fresh.neo-freya.sender.warm` | rsync-aes128 | 0.0171 | 8 | 8 |
