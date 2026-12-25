# Parking and recovering Monty workflows

Use this Linux benchmark to measure how much space suspended workflows occupy and how quickly a fixed pool can resume them.
The default workload starts each workflow with a distinct integer ID and waits for two concurrent host calls in `asyncio.gather`.
The host acknowledges both calls, saves the session, records the call IDs and releases the worker.
All snapshots coexist on disk before the first reader starts.

## Reproduce

Use Python 3.11+, Node 24+, and the JS bindings and workers built from one revision.
Build release artifacts once using the [shared build safeguards](README.md#build-safeguards) where applicable.

```sh
rustup target add wasm32-wasip1
npm ci --prefix crates/monty-js
cargo build --locked --release -p monty-runtime --bin monty
npm --prefix crates/monty-js run build:wasm
npm --prefix crates/monty-js run build
```

Use `--scratch` to choose a filesystem with room for the temporary file. Start with a small run.

```sh
export MONTY_BIN="$PWD/target/release/monty"
python3 tools/concurrency/scale.py --count 1000 --restore native:4 --restore wasm:4
python3 tools/concurrency/scale.py --count 100000 --warmup 200 --workers 4 \
  --restore native:4 --restore wasm:4 > explicit.json
python3 tools/concurrency/scale.py --count 100000 --warmup 200 --workers 4 \
  --prelude --restore native:4 > default.json
```

Each `--restore BACKEND:WORKERS` starts a fresh Node process reading the same file.
Use `--producer wasm` to reverse the direction.
The default producer is native. Worker counts select the number of lanes. Each lane has one outstanding session.
Pass `--wasm-spares N` to give each Wasm pool `N` extra worker slots and keep that many idle workers ready with `preWarm`.
A four-lane pool with `--wasm-spares 1` uses up to five workers while running at most four workflows at once.
The default of zero retains the original worker cap.
The default benchmark uses explicit imports, Zstandard and a worker lifetime of 1,000 checkouts.
The public pool normally enables the import prelude. Pass `--prelude` to measure that behavior.
Use `--recycle 0` to isolate reuse without periodic replacement.
The default guest imports `asyncio` explicitly in both modes and runs with type checking off.
When comparing worker counts, check whether every pool crosses its recycling threshold.
For instance, 5,000 checkouts can replace workers in a four-worker pool while leaving all eight original workers in a larger pool.

```sh
python3 tools/concurrency/scale.py --count 5000 --warmup 200 \
  --restore native:1 --restore native:2 --restore native:4 --restore native:8
python3 tools/concurrency/scale.py --count 5000 --width 16 --producer wasm --restore native:4
for codec in raw gzip zstd; do
  python3 tools/concurrency/scale.py --codec "$codec" --count 5000 --warmup 200 > "$codec.json"
done
```

### Typed orders

`--order` runs the [order example](../../crates/monty-js/examples/order/order.py) and its host stubs unchanged.
It parks with inventory and payment outstanding. On recovery the host replies to both, then services
commit, notification and close in order. These calls use local replies and have no external effects.
The benchmark checks the order identifier at every call and the final receipt.
Use the same configuration with `--skip-type-check` to isolate the cost of checking this fixed input on every new feed.
This control keeps the stubs and typed session configuration. It changes only the per-feed checker option.
Use `--cache-type-checks` to measure [reuse of successful checks](../../docs/type-checking.md#reusing-a-successful-check).
Each new worker checks the order once before it can serve a hit. All orders keep their type-check history.
The two flags are mutually exclusive.

```sh
python3 tools/concurrency/scale.py --order --count 500 --warmup 12 --restore native:4 --restore wasm:4
python3 tools/concurrency/scale.py --order --count 500 --warmup 12 --restore native:4 --restore wasm:4 --cache-type-checks
python3 tools/concurrency/scale.py --order --count 500 --warmup 12 --restore native:4 --restore wasm:4 --skip-type-check
python3 tools/concurrency/scale.py --order --cache-type-checks --count 100000 --warmup 200 \
  --workers 4 --restore native:4 --restore wasm:4 --wasm-spares 4
```

## What the numbers mean

- `rawBytes` counts Monty dumps. `storedBytes` counts the independently encoded payloads.
    `fileBytes` also includes two 32-bit fields for workflow index and length, plus a 32-bit ID for each call.
    The codec runs synchronously in the host using Node's defaults, without a shared dictionary.
    The Zstandard path uses the [storage helpers](../../docs/snapshots.md#compressing-dumps-for-storage).
    `minRawBytes` and `maxRawBytes` give the uncompressed range, with matching fields for stored sizes.
- `workflowsPerSecond` covers the timed batch, including session checkout, local file I/O, verification and session close.
    Parking includes one final `fsync`. A per-record durable write would have a different cost.
    Each reader starts after the producer exits and the parent hashes the file, so reads benefit from the OS page cache.
    Network storage, scheduling delays and external service time are outside this measurement.
- `latencyMs.load` measures the public `loadSnapshot` call on an already checked-out session.
    `latencyMs.total` starts when a lane takes a workflow and ends after the session closes.
    The final file sync, initial pool creation and warmup are outside per-workflow latency.
    Percentiles use nearest rank. The maximum includes worker replacement during the timed batch.
- `workersUsed` counts distinct worker IDs serving the measured batch. It includes replacements.
    `checkoutsOver10ms` and `workflowsOver10ms` count individual delays above 10 ms during checkout and end to end.
    `latencyMs.close` includes worker retirement when the checkout reaches its lifetime limit.
- `memoryKiB` samples the Node process and its direct worker subprocesses from Linux procfs about every 200 ms.
    Proportional set size (PSS) apportions shared pages. Summed RSS counts shared pages in each process.
    Samples include startup, warmup and the benchmark's timing arrays. Short spikes can fall between samples.
    `cpuSeconds` covers the whole child process lifetime, including startup and teardown.
- Host replies are deterministic and submitted as a single batch in reverse slot order.
    The producer checks uninterrupted controls during warmup. Each reader checks pending IDs, final workflow ID,
    result order and values, and exactly one completion per saved workflow in the measured batch.
    The parent compares byte counts and rechecks the file hash after each reader.
    The temporary file contains trusted output from this invocation only and is deleted on exit.

## Reference measurements

On December 25, 2026, we used [fork main at 6cef3be1](https://github.com/rauhryan/monty/commit/6cef3be172779299916dfd2ae149b9506b6e38a1)
on one Linux x86-64 VM with eight vCPUs (Intel Xeon E5-2620 v3), Node 24.22.0 and Python 3.13.5.
The [fork build](https://github.com/rauhryan/monty/actions/runs/51625924870) supplied the release native worker and Wasm component.
The release JS addon and TypeScript bindings came from the identical source tree at `7a870b8d`.
All effects were simulated locally. These are observations on that machine, with no performance threshold in CI.

### 100,000 parked workflows

The native producer parked 100,000 workflows with 200,000 pending calls in 57.0 seconds using four workers.
The raw dumps occupied 589,500,000 bytes. Zstandard reduced them to 292,298,003 bytes.
The file took 280.3 MiB including the host headers. Enabling the import prelude increased that to 377.2 MiB.
Each file had 100,000 distinct IDs and 100,000 distinct compressed payloads.

Both readers recovered every workflow from the same explicit-import file. Each run used four workers and the default recycling policy.

| Reader | Seconds | Workflows/s | Load p95 (ms) | Total p95 (ms) | Total p99 (ms) | Peak PSS (MiB) |
| ------ | ------: | ----------: | ------------: | -------------: | -------------: | -------------: |
| Native |   31.77 |       3,148 |          0.57 |           1.62 |           1.88 |            214 |
| Wasm   |   42.65 |       2,345 |          0.64 |           2.19 |           3.43 |            577 |

A repeat with the final benchmark driver took 56.7 seconds to park the same workload.
Native completed the repeat in 31.9 seconds and Wasm in 43.3 seconds.
Both recovered all 100,000 results. The file again occupied 280.3 MiB.

A separate Wasm producer parked another 100,000 workflows in 67.2 seconds.
A fresh native pool completed all of them in 32.0 seconds.
Once a producer exits, the parked state resides in the file. Peak PSS describes active processing.
These measurements do not imply 100,000 simultaneous live interpreters.

### Choosing a worker count

Each cell reports the median of three runs with 5,000 recoveries per pool size.
All readers used Zstandard, explicit imports and 200 warmups. We varied the order of pool sizes.
This sweep used `--recycle 0` so that every pool kept its initial workers.

| Workers | Native workflows/s | Native p95 (ms) | Wasm workflows/s | Wasm p95 (ms) |
| ------: | -----------------: | --------------: | ---------------: | ------------: |
|       1 |              1,179 |            0.99 |              919 |          1.52 |
|       2 |              2,049 |            1.19 |            1,607 |          1.89 |
|       4 |              2,731 |            1.89 |            2,264 |          2.80 |
|       8 |              2,993 |            3.56 |            2,466 |          5.36 |

Four workers were a useful starting point for this host.
Going from four to eight increased throughput by 9–10% while nearly doubling p95 latency.
In a separate pair of four-worker runs over 12,000 recoveries, the longest Wasm checkout took
252 ms with recycling every 1,000 checkouts and 3.5 ms with recycling disabled.
The single worst case is sensitive to process startup. Measure long-running memory use before changing recycling policy.

### Sensitivity to workload

- In three 5,000-workflow runs per codec, the median native parking rates were 1,945/s raw, 1,600/s with Zstandard and 1,337/s with gzip.
    Mean payload sizes were 5,895, 2,923 and 2,899 bytes respectively. Zstandard saved about half the space.
- With 16 outstanding calls, native parked 630 workflows/s and recovered 2,248/s across 5,000 workflows.
    With 64 outstanding calls, the corresponding rates were 207/s and 1,456/s across 1,000 workflows.
    The repeated call structure compressed well. Independent external payloads can have a different size distribution.
- The typed order used 8,733 compressed bytes on average, about three times the small workflow.
    Across three runs of 500 orders per setting with 12 warmups and four workers, the median native time to start and park
    an order was 41.4 ms with type checking and 3.8 ms when skipping the per-feed check on the fixed source.
    With checks enabled, the median native start rate was 91/s. Native restored and finished 970/s and Wasm finished 564/s.
    A system handling many new orders should budget for checking the source and host declarations.
