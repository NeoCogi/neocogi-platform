# Recording and release with direct resource ownership

30 December 2026 · Linux x86-64 · Core Ultra 7 155H

Recording 1,000 draws took **86.1 µs** with direct handles and **157.4 µs**
with per-table release channels. Both runs started with no pending releases.
Dropping 512 samplers and reading the live byte count took **17.3 µs** and
**41.0 µs** respectively. These are CPU timings on the test device.
They exclude GPU execution, driver destruction and presentation.

The [ownership change](../architecture/RENDERER_RESOURCE_LIFETIME.md)
removed the per-draw channel checks and table lookups. The comparison
includes all changes to recording and ownership together. The earlier
[channel experiment](renderer-handle-mpsc-2026-12-30.md) isolates the
effect of checking empty channels.

## Timings

Each time is the median of eight process medians. The change column is
the median percentage change within pairs. Individual process medians and
95th percentiles are in the [CSV](renderer-direct-retirement-2026-12-30-cpu.csv).
The spread between runs was substantial. For example, the direct draw
medians ranged from 83.3 to 152.9 µs.

| Operation | Channels | Direct | Paired change |
| --- | ---: | ---: | ---: |
| Record 1,000 draws and finish the view | 157.40 µs | 86.06 µs | −45.2% |
| Record 1,000 clears and finish the view | 62.04 µs | 45.45 µs | −26.4% |
| Release oldest sampler | 251.5 ns | 70.3 ns | −71.9% |
| Release newest sampler | 245.3 ns | 53.3 ns | −79.2% |
| Release 32 scattered samplers | 2.68 µs | 1.13 µs | −58.0% |
| Release all 512 samplers | 40.97 µs | 17.34 µs | −57.7% |
| Create 512 samplers | 133.12 µs | 44.53 µs | −66.8% |

## Measurement procedure

The baseline used the pre-drained fixture from `df40167`, whose Rust
sources match `9fe4834`. The direct run used the implementation accompanying
this report. Both used Rust 1.102.0-nightly (`0d885462f`), release mode,
optimization level 3, 16 codegen units, LTO disabled, default features and
`test-support`. Alternate the order of the two processes in successive pairs,
pin both to logical CPU 2 and run one test thread. For each workload collect
110 elapsed times using `Instant`, omit the first ten and use the 95th
ordered remaining value for p95.

- Use [the recording fixture](https://github.com/NeoCogi/neocogi-platform/blob/8787aa5/crates/platform/tests/gpu_shader_budget.rs)
  with its uniform and pipeline bound before the clock. Read `live_bytes`
  to drain the temporary buffer release first. Time only the loop and
  `end_view`. Take the block, end the frame, drop the block and its owners
  and maintain outside the interval. Verify zero recording usage.
- On a separate test device create 512 default samplers in a preallocated
  vector. Record creation time on the bulk trials. Check the initial byte
  charge. Time the selected drops through the next `live_bytes` read so
  both implementations must account for every release. For scattered drops
  use `(349 * i + 37 * trial) % 512` for `i` from 0 through 31.
  Check the remaining charge, release the rest and verify zero.

## Source changes

Relative to `9fe4834`, the implementation removes **368 Rust lines net**.
The split uses file paths from `git diff --numstat`. Files under examples
are counted first, then other paths containing `test` or `fixture`.
Inline tests stay with their containing files.

| Rust files | Added | Removed | Net |
| --- | ---: | ---: | ---: |
| Implementation | 1,295 | 1,446 | −151 |
| Test and fixture files | 465 | 682 | −217 |
| Viewer test in examples | 6 | 6 | 0 |

This run did not measure provider size. The 768 KiB limit remains unchanged.
