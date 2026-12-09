Cold scans on the HDD pool: one similar subtree per thread count (Complete Marvel Comics Chronology parts), each seen for the first time.
| part | threads | items | time | items/s |
|---|---|---|---|---|
| 03 (1960-1969) | 1 | 1759 | 0.38s | 4640 |
| 04 (1970-1979) | 4 | 5216 | 0.38s | 13872 |
| 05 (1980-1989) | 16 | 5876 | 0.35s | 16837 |
| 06 (1990-1999) | 32 | 10039 | 0.44s | 22655 |
| 07 (2000-2009) | 64 | 8867 | 0.34s | 26112 |

Sustained cold run:
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Raw | 32 | 106 | 4 | 0 | 0 | 0.07s | 1524 | 23.1 GiB | 24.5 GiB | 91.8 | 1 MiB | 0.0 ms |
/mnt/raid6/edu/EggHead.io_-_Complete_Siterip_Collection, 32 threads, cold:
| Raw | 32 | 6046 | 501 | 0 | 0 | 0.42s | 14551 | 83.1 GiB | 89.6 GiB | 117.4 | 2 MiB | 0.0 ms |
/mnt/raid6/edu/The SuperMassive Bundle Of 13,000+ Overlays And Backgrounds, 32 threads, cold:
| Raw | 32 | 186 | 0 | 0 | 0 | 0.02s | 7891 | 112.3 GiB | 119.1 GiB | 63.8 | 1 MiB | 0.0 ms |
Whole comics dataset, 32 threads (parts 03-07 already warm):
| Raw | 32 | 233533 | 72119 | 0 | 0 | 33.49s | 6972 | 6995.7 GiB | 7424.0 GiB | 83.5 | 46 MiB | 0.9 ms |
