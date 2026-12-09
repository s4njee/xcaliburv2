# T14-neo-local-psample

How fast can a Pi 5 back up the 21 GB psample tree from its NVMe drive to a Samsung T5 over USB, and what limits it?

Started 2026-10-18T18:09:24Z.

| Node | State | Runs | Decision |
|---|---|---|---|
| A | decided | 20261018T180924Z, 20261018T184002Z | A: xs is not ahead of rsync on a local copy: look for what holds it back (workers, flushing) and still check re-syncs (real-psample neo→neo-ssd xs 0.89× [0.81, 0.99]) |
| B | queued | 20261018T215450Z |  |
| Bc | waiting | — |  |
| C | queued | 20261018T215452Z |  |
| Cc | waiting | — |  |
| D | queued | 20261018T215454Z |  |
