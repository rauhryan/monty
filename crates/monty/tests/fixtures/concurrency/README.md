# Concurrency source fixtures

Rust tests and the [native and Wasm replay runner](../../../../../tools/concurrency/README.md) supply host bindings
and guest library fragments when they run these programs.
Format new inputs once with Ruff.
Routine linting and formatting exclude this directory to preserve the inputs and their source hashes.

- `generators`, `generator_scopes` and `generator_composition` cover delegation, iteration and cleanup.
- `iterator_loop`, `enumerate`, `filter`, `map`, `reversed` and `zip` exercise suspended iterators and callbacks.
- `async_contexts`, `asynccontextmanager`, `contextmanager_cause` and `contextlib_closing` cover context exits.
- `tasks`, `task_groups` and `public_queues` check task outcomes and queue delivery.
- `structured_cleanup`, `cleanup_boundaries`, `native_cleanup` and `cancellation_export` check cancellation and disposal.
- [`authored_cleanup`](authored_cleanup) supplies a typed Python library for conditional cleanup and child startup.
    The [JavaScript tests](../../../../monty-js/__test__/authored_cleanup.spec.ts) import the library from memory and check callback signatures.
    [Cross-worker replay](../../../../../tools/concurrency/README.md#child-startup-and-cleanup) restores the parent and child during startup, work and cleanup.
    The [Rust tests](../../generator_runtime/structured_cleanup.rs) check live ownership after abandonment and recovery.
- `cancel_scopes` and `scope_checkpoints` exercise AnyIO scope ancestry and shielding.
- [`anyio`](anyio) compares the public subset with CPython and exercises guest and host cancellation at the same wait.
- `concurrent_io` and `coordinator_stress` check scheduler lifetime and retained objects.
- `public_async`, `cancelled_error`, `authored_cancellation` and `api_extensions` cover public APIs.
    [The public async contract](public_async/contract.json) and its hash manifest pin the expected results and inputs.
- `upstream_merge` covers exception chaining, generator errors, annotations and suspended text reads.
- `baseline` supplies the source for [snapshot candidates](../README.md#frozen-v40-baseline).

The original fixtures came from commit `34519dd69d7f50f825cbe20a83b388169ea29f1f`.
