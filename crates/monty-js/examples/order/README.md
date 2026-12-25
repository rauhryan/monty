# Restart an order during cleanup

[order.py](order.py) reserves inventory and authorizes payment in an `asyncio.TaskGroup`.
Each child records what it acquired before returning.
An async context manager closes the order on every exit.
Python decides whether to reverse payment, release inventory or ask for review.

The [TypeScript host](host.ts) imports `@pydantic/monty/wasm` from this checkout.
It checks the guest against [host.pyi](host.pyi) and answers its calls with local data.
No payment service or credentials are required.

## Run

Use Node 22.18 or later and the repository's Rust toolchain.
From the repository root, build the bindings once with `rustup target add wasm32-wasip1` and `make build-wasm`.
Then run the same check as CI.

```sh
npm --prefix crates/monty-js run test:order
```

[check.ts](check.ts) prints the service operations in settlement order and the guest result or error.
It fails if an unexpected call occurs, a reply reaches the wrong code, or a restarted trace differs from uninterrupted execution.
The invalid argument case must fail type checking before the first host call.

## Expected behavior

Both acquisition calls must be pending together.
Either may settle first.
Every row ends with `close_order`.

| Scenario                                | After acquisition                                     |
| --------------------------------------- | ----------------------------------------------------- |
| Success in either order                 | Commit, observe the receipt, notify                   |
| Inventory fails after authorization     | Reverse payment                                       |
| Authorization fails after reservation   | Release inventory                                     |
| Host cancels as commit succeeds         | Look up the committed order and skip notification     |
| Host cancels and commit aborted         | Look up the abort, reverse payment, release inventory |
| Host cancels and the outcome is unknown | Look up the order and request review                  |
| Commit declines and reversal fails      | Try inventory release even if reversal raised         |

In `reserve-fails` and `authorize-fails`, one child raises after the other has succeeded.
Monty's [TaskGroup subset](../../../../docs/limitations/asyncio.md#public-taskgroup-subset) reports a `RuntimeError` with the child failure in its message.
Python's `ExceptionGroup` and `except*` are unavailable.
The guest can still compensate the successful child using the resources it recorded.

A commit receipt sent with cancellation never reaches the ordinary assignment in Python.
The host may already have recorded a successful commit.
Python asks for that record using the order ID.
The host keeps answering cleanup calls even after requesting cancellation.

## Restart points

When reversal fails, the host requests cancellation while Python awaits inventory release.
It uses [Zstandard](../../../../docs/snapshots.md#compressing-dumps-for-storage) to compress the VM dump before saving it
alongside pending call IDs, their corresponding operations and the request trace.
The host caps the uncompressed dump at 1 MiB on both save and restore.
The first process exits either before the service applies the release or after it records the release but before Python receives the reply.
A new process loads the checkpoint into a fresh Wasm worker and sends the release reply with a second cancellation request.

The release finishes and the first cancellation reason wins.
When Python propagates the reversal failure, the host receives that error with the declined commit as its context.
When Python saves the reversal error and continues, only the original decline remains in the interrupted exception summary.

The simulator stores service outcomes separately and reuses the recorded response for each order and operation.
This works because each operation occurs once per order.
A real host needs stable IDs for repeated operations and a way to recover their outcomes.
VM snapshots cannot determine which external effects occurred.
The example uses trusted temporary files and controlled process exits.
It does not exercise a crash during a file write or cancellation midway through acquisition.
