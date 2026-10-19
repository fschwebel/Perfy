# Calibration evidence: a capped game on 2026-10-14

One hour of real play recorded by the installed collector, used as calibration evidence for the frame-limiter rule
(DEC-150). The user confirmed afterwards that the game was capped at 60 fps on a 60 Hz display.

Status: evidence; the fix is next step 58.

## What Perfy recorded (2026-10-14 21:35Z to 22:19Z)

- GAME seconds: 2 597 (about 43 min); frame timing captured for 2 628 s, one process.
- Frame rate: median 59.97 fps, p10 55.7, p90 60.1; frame time p50 16.7 ms (p10 16.6, p90 17.6 ms).
- Sync interval 0 (vsync off in the game), present mode 3 (flip); no dropped frames.
- CPU busy per frame: median 16.5 ms (the whole frame); CPU wait: median 0.1 ms.
- GPU busy per frame: median 14.4 ms (about 86 % of the frame).
- Labels in GAME seconds: LIMITED 2 347 s (CPU 1 thread dominant 1 372 s, GPU 795 s, CPU all 173 s), UNCONSTRAINED
  249 s, CAPPED 1 s; headroom median 0.01.

## Reading

A frame time pinned to the display's refresh with little spread, a CPU busy for the whole frame and no CPU wait is an
in-game frame limiter that spin-waits. The app-limiter rule (crates/perfy-analyze/src/label.rs, "CPU wait / F >= 0.25
and G / F < 0.8") only recognises a limiter that waits, so 53 % of the time was labelled "limited by one CPU thread",
which the Advice page would have turned into CPU_1T advice. The right label is capped by the game's limiter at
60 fps, with the GPU at about 86 %.

## Missing advice

The user noted that no display upgrade was advised. GAME.display reads CAPPED seconds, and nearly all of this hour was
labelled LIMITED; its headroom comes from idle frame time, which a spin-waiting limiter hides (median 0.01). With the
GPU busy 14.4 of 16.7 ms, the card could deliver about 70 fps: a higher-refresh display would give up to about 15 % more
frames before the card limits.
