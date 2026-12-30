# Loading and menu timings

Seconds from each log's first timestamp, rounded to hundredths. The native sources are `game.log` and its console copy in `out.txt`.
Classic uses `game.log.err`. These are baseline runs on the i9-12900K and RTX 4080 at 4K with a warm cache.
Native ran with `LARP_PC_RENDER_PREPARE=0`. The traces omit time before logging, including any launcher work.

| Native milestone | w3-n | w5-n | w6-n | w6d-n |
|---|---:|---:|---:|---:|
| Recording threads configured | 0.34 | 0.33 | 0.35 | 0.37 |
| GPU reported | 1.23 | 0.71 | 0.84 | 0.85 |
| DLSS ready | 3.25 | 2.79 | 3.50 | 3.70 |
| Compiled cache reported | 3.30 | 2.84 | 3.56 | 3.76 |
| Renderer installed | 4.11 | 3.66 | 4.53 | 4.76 |
| Engine entry | 4.23 | 3.79 | 4.68 | 4.92 |
| Earlier and frequent pipelines queued | 4.47 | 4.04 | 4.93 | 5.18 |
| Window queue | 5.14 | 4.78 | 5.64 | 5.89 |
| First 450-picture film plays | 14.59 | 14.60 | 14.60 | 14.65 |
| Join wake identifies title main thread | 31.67 | 31.71 | 32.12 | 32.16 |
| Weather starts | 38.49 | 38.50 | 39.68 | 38.54 |
| First RCAS world image indicator | 40.99 | 40.78 | 42.32 | 41.48 |
| Scene reports the world is up | 52.53 | 52.51 | 53.97 | 53.64 |
| Background pipeline backlog clears, independently | 31.38 | 31.69 | 46.58 | 43.06 |

| Classic milestone | p1-c | d1-c |
|---|---:|---:|
| Adapter reported | 0.69 | 0.62 |
| Loading hand-over enabled | 1.29 | 1.19 |
| Streamline ready | 4.70 | 4.84 |
| Startup queue drained, steady workers take over | 12.40 | 12.83 |
| Idle pipeline hydration budget spent | 17.40 | 17.78 |
| Render phases built, hold 0 ms | 17.97 | 18.38 |
| Join wake identifies title main thread | 18.92 | 19.41 |
| Weather starts | 24.91 | 24.87 |
| First matching world G-buffer | 26.31 | 27.65 |

The common main-thread marker already differs by about 13 seconds. It records identification, not thread creation.
Native played a 3840×2160 film in every run. The logs omit its end and the equivalent classic decision.
The launcher can request `-skipToIIS` or `LARP_SKIP_INTRO=on` (`launcher/src-tauri/src/process.rs:655`, `native.rs:159`).
The standalone native default is off. Match the actual intro choice and scripted inputs before attributing this gap to engine work.
Playback can overlap loading. Subtracting an assumed film duration would be misleading.

RCAS and the G-buffer are different indicators. Neither establishes control of the player.
The native scene waits for 60 consecutive player ticks and counts the 60th toward 500 settling ticks
(`scene/mod.rs:55`, `Scene::tick`, `Scene::step`). Classic lacks that endpoint. The reported 32–47 s to play therefore needs a common external observation.

## Where time goes

* The startup thread configured recording, created the device, initialized scaling and DLSS, opened the cache and pack, and installed the renderer in sequence.
  The two seconds or more between GPU and DLSS messages include intervening work. The new `loading: scale and upscaler on startup thread` isolates that pair.
* Frames 90, 96, 92 and 92 took 871, 921, 1133 and 1181 ms. Their callers made 106, 107, 102 and 103 heaps on demand, taking 97, 104, 135 and 152 ms.
  This time is included in mapping. Concurrent driver stalls of 480–782 ms on disk pipeline workers cannot be added to it.
* Native `pc-ahead` checks missing compute programs, then queues 2,738–2,739 earlier and 1,864 frequent pipelines.
  `render/programs.rs:148` waits up to 600 s per missing compute result on that worker. The logged draw waits during menus total just 2, 4, 7 and 6 ms.
  Classic's startup manifest skipped 81,602 entries and loaded 19,057 from blobs before switching workers (`crates/larp-gpu/src/pipeline/make`).
  The two queues count different work. More workers could compete with the first world frames.
* In w6d-n, at frames 300/600/900/1200 the graphics queue worked 0.10/0.19/0.20/0.12 ms in frames averaging 26.58/25.37/24.89/20.65 ms.
  The pacing target was 8.33 ms, VSync off. Engine threads had slept on queue words for 5.626/10.496/15.426/21.182 s cumulatively.
  At 1200, 606 calls completed immediately and 604 woke, with zero ending on a timeout. The 25 ms in `render/submit.rs:98` is a recheck interval.
  The caller waits in `objects::wait` for `pc-landed` to publish fence completion through `Word::reached`. The old totals do not identify the caller.
  Queue delivery, other GPU queues and scheduling are outside those graphics timings. At 49.69 s graphics occupied 23.81 of 25.78 ms.
* Streaming workers in w6d-n reported 25,405 reads (795.8 MiB) by 13.81 s, 9,506 more at 21.43 s and zero in the next interval despite 24.89 ms frames.
  Reports at 35.10 and 41.96 s show 52,502 and 54,933 reads. The last 1,560.9 MiB cost 1,525 ms reading and 6,074 ms unpacking across workers.
  These totals overlap. The `pc-files` worker wakes on jobs or fence completion with a 100 ms backstop (`render/files_card.rs:1092`).
  All four runs reported zero waits for upload room, so the 300 µs retry at line 712 cannot explain the slow menus.
  The five-second sleep on `pc-memory` follows an error.
* The 447 and 434 ms world-transition frames still have 378 and 363 ms unexplained by the longest recorded operations.
  Only a trace covering engine execution, CPU scheduling and GPU fence completion could attribute the remainder.

## What to compare on the next run

Compare the same phase and settings over several launches. Estimates below overlap and are unverified in play.
Paths below are relative to `native/crates/tequila-pc/src`.

| Change | Estimated saving | Log evidence |
|---|---|---|
| `start.rs` overlaps recording setup and device creation, joining before later hooks | 0.20–0.27 s if the two jobs remain independent | `loading: device and recording setup` gives `card_ms + recording_ms - total_ms` and the remaining `join_ms` |
| `render/space.rs` stages up to 832 MiB on pc-memory with 6 GiB headroom, stopping by frame 150 or the world | 0.10–0.15 s of synchronous allocation in the early hitch, less if overlapped | `pc-memory: first heaps`, `when needed at once`, `making memory for that`, `heap_ms` |
| `render/cardawake.rs` uses two counts of 125,000 rounds on each very light startup frame, not four million | 0–18 ms per affected frame if compute delays the graphics fence | Compare `awake_sent` (counts), `awake_busy` (frames that found those of the last one not begun), `queue_ms` per presented frame and `fps` |
| `system/naps.rs` adapts classic's main/render events and 800 µs streaming polls until the world | A fraction of classic's 0.8–1.6 s old main-thread polling cost, possibly zero | `loading polls: title Sleep` and `loading polls before first world frame` give calls, event wakes, elapsed ms and thread ID by role |
| `render/created.rs`, `met.rs`, `start.rs`, `prepare.rs` share parsed lists and skip the redundant adapter query when preparation is disabled | Likely tens of ms of background work, possibly zero elapsed | `pc-ahead: compute check and wait`, `pc-ahead: looked up frequent pipelines`, `loading: renderer setup on startup thread` fields `check_ms` and `cache_ms` |
| `render/ahead.rs` compacts large histories with a single growing buffer | Zero on ordinary starts, size-dependent when compaction runs | `compacting the list of drawn pipelines` with record and byte counts, then `cache_ms` |

The short GPU test `graphics_beside_a_count` measured a full count around 42 ms on this PC. One graphics copy also waited about 42 ms.
Paired copy and count times varied from 25–29 ms short to 42–66 ms full under other activity. The game may schedule them differently.
The shorter count could also affect startup clocks. Check the first heavy frames and steady world frame percentiles alongside menu throughput.

Classic's poll sites come from `crates/larp-hle/src/modules/waits.rs:96–168`. Classic logged 2.99–6.43 ms per frame at main poll `+0x23cf729` in p1-c.
The native hook checks the original Windows Sleep address. `LARP_SHORT_SLEEP_HIRES=0` leaves Windows Sleep alone.
The game retains the original frame limits, quality, intro choice and scene delays.

`loading: startup thread` includes age since process creation. `first present`, `intro opened` (first film use), `intro closed` and `first world frame`
(at least 1,000 draws) sample cumulative counters. Difference them between phases. `intro lifetime` measures through close, including any concurrent work.
Match the Windows IDs in `engine queue waits before first world frame` with startup and poll reports.
`already_sent_ms` covers waits whose signal was observed as submitted on entry. A concurrent signal may be missed.
Only waits completed before the snapshot count. This cannot separate GPU time from delayed CPU notification.
For scene runs, compare `scene: player present, checking`, `scene: player present for 60 ticks` and `scene: the world is up` separately.

The original executable is hashed when making the PC program (`native/apps/game/src/main.rs:36`). Startup checks the embedded build ID.
The pack is mapped, preparation checks metadata when enabled, `compiled.rs:167` checks headers and index bounds and `finished.rs:27` tracks names by driver cache.
Validation and repair of the writer's growing list remain in place.
