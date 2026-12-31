# One resource enum compared with typed tables

> Historical measurement. The renderer now uses [direct resource ownership](../architecture/RENDERER_RESOURCE_LIFETIME.md).

30 December 2026 · Linux x86-64 · typed baseline `d0dc9ae`

**Keep the typed tables.** The prototype saved 4,336 bytes per Vulkan provider.
It removed repeated table declarations, but made reservation, cancellation and
several consumers more complicated. The decision criterion was simpler source
across the renderer. The implementer and independent reviewer reached the same
conclusion.

## What changed in the experiment

The [typed table](https://github.com/NeoCogi/neocogi-platform/blob/d0dc9ae7af84e8b658452571788d300fdcd2e277/crates/platform/src/gpu/resource/table.rs) stores each
family's payload and weak identity together. The prototype put the 14 families
in one `Vec<Resource<B>>`, with one free list and one canonical COM address
index. Geometry kept its direct owner. Both versions authenticate locally,
retain typed weak keys and observe the same
[handle release contract](https://github.com/NeoCogi/neocogi-platform/blob/d0dc9ae7af84e8b658452571788d300fdcd2e277/docs/architecture/COMPONENTS.md#table-handle-release).

* One family list generated the enum, tag, drain order and typed projections.
  Each occupied variant still needed an `Entry<I, T>` pairing identity with
  payload. A shared vector alone cannot remove that responsibility.
* The arena kept 14 release queues. For example, collecting batches and blocks
  must work independently of collecting frame and view handles. Each family
  kept its count, recent slot and preparation state. An unpublished handle had
  to clear that state explicitly on cancellation.
* Attachment creation prepares a public handle and private image storage
  together. Only the public handle needs an address entry. A separate stress
  test prepared two public candidates and a synthetic private pin and checked
  two commit orders. The first version over-reserved capacity. The final
  version counts reusable rows once across all pending families.
* Separate mutable borrows became harder. Page registration needed a second
  buffer lookup after preparing the page. Attachment completion needed to
  clone a storage pin and reacquire access. Blitting needed a destination
  enum to express exclusive access to a surface or an image.

### Source change from the typed baseline

| Scope | All lines added / removed | Net | Code lines added / removed | Net |
| --- | ---: | ---: | ---: | ---: |
| Production Rust | 392 / 447 | −55 | 352 / 351 | +1 |
| Test Rust | 293 / 220 | +73 | 289 / 204 | +85 |
| Total | 685 / 667 | +18 | 641 / 555 | +86 |

Counts cover 25 files under `crates/platform/src` with `git diff --no-index -U0`.
The code count skips blank lines and lines starting with `//` after trimming,
including doc comments. It counts macros as written. Splitting out inline test
items by indentation is approximate. The table module gained 61 production
code lines, `resource.rs` lost 51 and other callers together lost nine. Neither
examples nor IDL changed. Temporary measurement code is excluded.

## Provider size

Measured `libnc_platform.so` in bytes using `cargo build --offline --locked
--profile min-size -p neocogi-platform-dylib --no-default-features` and the
features below. All four providers loaded and exposed their compiler through
the same test host for each feature set.

| Features | Typed | Enum | Change | Existing check (< 786,432 B) |
| --- | ---: | ---: | ---: | --- |
| `vulkan` | 752,080 | 747,744 | −4,336 | Both pass |
| `vulkan,shader-python` | 795,416 | 791,080 | −4,336 | Both fail |

The Python builds are 8,984 and 4,648 bytes above the threshold respectively.
The 768 KiB limit is unchanged.

## Heap storage

The allocation counter in
[the integration fixture](https://github.com/NeoCogi/neocogi-platform/blob/8787aa5/crates/platform/tests/gpu_shader_budget.rs)
measured requested heap bytes. The first table includes the CPU test device,
with the compiler and caller vectors allocated separately. Each pair consists
of one aborted frame handle and one sampler. All handles were dropped and
`live_bytes()` collected the releases before measuring retained bytes.

| Pairs created | Typed retained (B) | Enum retained (B) | Enum − typed (B) |
| ---: | ---: | ---: | ---: |
| 0 | 11,808 | 10,880 | −928 |
| 1 | 12,200 | 11,476 | −724 |
| 4 | 12,336 | 12,160 | −176 |
| 8 | 12,832 | 13,424 | +592 |
| 16 | 13,824 | 15,952 | +2,128 |
| 32 | 15,808 | 21,008 | +5,200 |
| 64 | 19,776 | 31,120 | +11,344 |
| 256 | 43,584 | 91,792 | +48,208 |

The enum reduced empty-device overhead. Every slot had to fit the largest
variant, which cost more as these small resources accumulated. Dropping the
device returned the measured balance to zero in every row.

A second test excluded the empty device and measured capacity retained across
two cycles of 512 handles. The mix matters for typed storage.

| Handles | Typed first-cycle delta (B) | Enum first-cycle delta (B) |
| --- | ---: | ---: |
| 512 samplers | 35,856 | 80,912 |
| 512 aborted frames | 27,664 | 80,912 |
| 256 of each, interleaved | 31,776 | 80,912 |

Both designs made zero allocation requests during release and collection and
retained zero additional bytes on the second cycle. These measurements cover
CPU allocations in the fixture. They exclude process RSS and GPU memory.

## CPU timings

[Process medians and p95 samples](renderer-unified-enum-2026-12-30-cpu.csv)
cover eight pairs of fresh processes per allocator setting. Pair order
alternated on logical CPU 2. Each process discarded ten warmups and kept 100
samples per workload. p95 is the 95th sorted sample. Times below are medians
of process medians in nanoseconds. Each percentage is the median of the eight
paired changes `100 × (enum / typed − 1)`. Negative means faster.

| Work per sample | Default typed | Default enum | Change | Trim typed | Trim enum | Change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 draws | 94,226.25 | 77,827.75 | −17.3% | 66,673.75 | 68,014.25 | +1.5% |
| 1,000 clears | 55,568 | 37,820 | −32.1% | 27,943.25 | 28,368.75 | +1.2% |
| Release oldest | 127 | 119.75 | −3.6% | 127 | 118.25 | −5.5% |
| Release newest | 110 | 106.5 | −4.3% | 117.75 | 107.75 | −8.7% |
| Release 32 scattered | 2,239 | 2,328 | +3.5% | 2,248 | 2,350.25 | +4.5% |
| Release all 512 | 34,181.75 | 33,634.25 | −1.3% | 34,654.75 | 33,828.25 | −2.4% |
| Create 512 | 66,529.5 | 69,981.5 | +5.1% | 66,491 | 70,265.25 | +5.9% |

The trim control set `MALLOC_TRIM_THRESHOLD_=1000000`. The draw and clear
advantage reversed under that setting. These data do not establish a general
recording speedup or explain the cause of the difference.

The CPU fixture used generated COM calls with `testing::device`, Glow and
`test-support`. Recording includes `end_view` after binding the pipeline and
uniform, with three vertices per procedural draw. Releases start from 512 live
samplers and include collection via `live_bytes()`. Scattered indices follow
`(i * 349 + trial * 37) % 512`. Creation reuses reserved capacity. These are
CPU microbenchmarks without native GPU execution.

## Verification and scope

Ubuntu 26.04, Intel Core Ultra 7 155H, `rustc 1.102.0-nightly (0d885462f 2026-12-07)`.
Both copies used the same lockfile. Timing builds used release optimization
level 3, 16 codegen units and `CARGO_PROFILE_RELEASE_LTO=false`. Provider builds used the repository
`min-size` profile unchanged.

| Enabled checks | Typed | Enum |
| --- | ---: | ---: |
| Glow library | 337 | 339 |
| Vulkan library | 349 | 351 |
| wgpu library | 325 | 327 |
| Extended allocation and timing fixture | 6 | 6 |
| Device footprint fixture | 1 | 1 |

The prototype also passed 13 optimized table and release tests and 83
offscreen EGL callback and surface tests. The extra library coverage includes
cross-family reuse and simultaneous reservations. The experiment did not run
the complete native backend matrix or browser suite.

The local review bundle `docs/reviews/renderer-enum-d0dc9ae/` holds the
unmerged `arena.patch` and the measurement scripts. Its replay entry point
is `bash docs/reviews/renderer-enum-d0dc9ae/replay.sh` from the repository root
with dependencies cached. The patch's Git blob ID is
`bee1261d173c002dc838c886832204c31940819f`. The bundle is local to the review
workspace and excluded from Git. The paired results above are committed with
this report.
