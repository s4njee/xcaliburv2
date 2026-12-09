root /mnt/nvme · node 48 B · cap 45s
warm-up (raw ×16, first pass; cache state unknown): 11673857 items in 24.86s = 469627 items/s
| method | threads | items | dirs | errors | mounts skipped | time | items/s | allocated | apparent | B/node (arena+names) | RSS Δ | aggregate |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Std | 1 | 2881828 | 624427 | 1 | 0 | 45.00s (cap) | 64039 | 23.2 GiB | 17.3 GiB | 62.1 | 112 MiB | 119.0 ms |
| Std | 4 | 8193172 | 1528889 | 1 | 0 | 45.00s (cap) | 182067 | 197.2 GiB | 179.8 GiB | 62.4 | 453 MiB | 273.2 ms |
| Std | 8 | 11673857 | 2044072 | 1 | 0 | 36.52s | 319685 | 239.8 GiB | 214.5 GiB | 62.3 | 654 MiB | 332.3 ms |
| Std | 16 | 11673857 | 2044072 | 1 | 0 | 22.55s | 517683 | 239.8 GiB | 214.5 GiB | 62.3 | 739 MiB | 27.0 ms |
| Std | 32 | 11673857 | 2044072 | 1 | 0 | 17.47s | 668032 | 239.8 GiB | 214.5 GiB | 62.3 | 641 MiB | 428.1 ms |
| Raw | 1 | 3797194 | 819837 | 1 | 0 | 45.00s (cap) | 84381 | 37.5 GiB | 29.6 GiB | 62.3 | 129 MiB | 141.2 ms |
| Raw | 4 | 8388354 | 1584078 | 1 | 0 | 45.00s (cap) | 186404 | 210.5 GiB | 192.7 GiB | 62.4 | 432 MiB | 395.2 ms |
| Raw | 8 | 11673857 | 2044072 | 1 | 0 | 36.73s | 317848 | 239.8 GiB | 214.5 GiB | 62.3 | 639 MiB | 360.4 ms |
| Raw | 16 | 11673857 | 2044072 | 1 | 0 | 22.19s | 526194 | 239.8 GiB | 214.5 GiB | 62.3 | 740 MiB | 41.4 ms |
| Raw | 32 | 11673857 | 2044072 | 1 | 0 | 19.77s | 590488 | 239.8 GiB | 214.5 GiB | 62.3 | 719 MiB | 120.3 ms |
