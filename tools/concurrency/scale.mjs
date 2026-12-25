// One phase of scale.py. Only the parent creates the private checkpoint file.
import assert from 'node:assert/strict'
import { fstatSync, fsyncSync, readFileSync, readSync, writeSync } from 'node:fs'
import { performance } from 'node:perf_hooks'
import { gzipSync, gunzipSync } from 'node:zlib'

import { compressSnapshot, decompressSnapshot } from '../../crates/monty-js/dist/zstd.js'

const {
  phase,
  backend,
  workers,
  count,
  width,
  prelude,
  order,
  skipTypeCheck,
  cacheTypeChecks,
  wasmSpares,
  warmup,
  codec,
  recycle,
  fd,
} = JSON.parse(process.argv[2])
const producing = phase === 'park'
const preWarm = backend === 'wasm' ? wasmSpares : 0
// The benchmark reads only its own records. Bound decompression to the worker frame limit.
const maxOutputLength = 256 * 1024 * 1024
const [encode, decode] = {
  raw: [(b) => b, (b) => b],
  gzip: [gzipSync, (b) => gunzipSync(b, { maxOutputLength })],
  zstd: [compressSnapshot, (b) => decompressSnapshot(b, maxOutputLength)],
}[codec]

const example = new URL('../../crates/monty-js/examples/order/', import.meta.url)
const config = { importPrelude: prelude }
if (order) {
  config.typeCheck = true
  config.typeCheckStubs = readFileSync(new URL('host.pyi', example), 'utf8')
}
const source = order
  ? readFileSync(new URL('order.py', example), 'utf8')
  : `import asyncio

async def operation(slot):
    return await exchange(workflow_id, slot)

async def main():
    values = await asyncio.gather(*(operation(i) for i in range(width)))
    return [workflow_id, values]

asyncio.run(main())`

const start = performance.now()
const { Monty, FunctionSnapshot, FutureSnapshot, MontyComplete } =
  backend === 'native'
    ? await import('../../crates/monty-js/dist/index.js')
    : await import('../../crates/monty-js/dist/worker/index.node.js')
const pool = await Monty.create({
  minProcesses: workers,
  maxProcesses: workers + preWarm,
  preWarm,
  cacheTypeChecks,
  maxCheckoutsPerWorker: recycle,
  ...(backend === 'native' ? { binaryPath: process.env.MONTY_BIN } : {}),
})
const startupMs = performance.now() - start
const seen = new Uint8Array(count)
const slots = Array.from({ length: width }, (_, i) => i)
const timers = {}
const workerIds = new Set()
let offset = 0
let rawBytes = 0
let storedBytes = 0
let minRawBytes = Infinity
let maxRawBytes = 0
let minStoredBytes = Infinity
let maxStoredBytes = 0

try {
  await batch(warmup, true)
  offset = 0
  const begin = performance.now()
  await batch(count, false)
  const beforeSync = performance.now()
  if (producing) fsyncSync(fd)
  const end = performance.now()
  assert(seen.every((n) => n === 1))
  const fileBytes = fstatSync(fd).size
  assert.equal(fileBytes, storedBytes + count * (8 + 4 * width))
  if (!producing) assert.equal(offset, fileBytes)
  const durationMs = end - begin
  const latencyMs = Object.fromEntries(Object.entries(timers).map(([key, values]) => [key, percentiles(values)]))
  console.log(
    JSON.stringify({
      phase,
      backend,
      workers,
      count,
      width,
      prelude,
      workload: order ? 'order' : 'gather',
      typeChecked: order && !skipTypeCheck,
      cacheTypeChecks,
      preWarm,
      workersUsed: workerIds.size,
      checkoutsOver10ms: timers.checkout.filter((ms) => ms > 10).length,
      workflowsOver10ms: timers.total.filter((ms) => ms > 10).length,
      codec,
      recycle,
      warmup,
      node: process.version,
      startupMs,
      durationMs,
      syncMs: producing ? end - beforeSync : 0,
      workflowsPerSecond: (count * 1000) / durationMs,
      rawBytes,
      storedBytes,
      minRawBytes,
      maxRawBytes,
      minStoredBytes,
      maxStoredBytes,
      fileBytes,
      latencyMs,
    }),
  )
} finally {
  await pool.close()
}

// A bounded number of sessions can be live even when the file contains 100k waits.
async function batch(size, warming) {
  let next = 0
  async function lane() {
    while (next < size) {
      const index = next++
      const begin = performance.now()
      const session = await pool.checkout(config)
      const ready = performance.now()
      if (!warming) {
        assert.notEqual(session.workerId, undefined)
        workerIds.add(session.workerId)
      }
      try {
        if (producing) await park(session, index, warming)
        else await restore(session, index, warming)
      } finally {
        const closing = performance.now()
        await session.close()
        if (!warming) record('close', index, performance.now() - closing)
      }
      if (!warming) {
        record('checkout', index, ready - begin)
        record('total', index, performance.now() - begin)
      }
    }
  }
  await Promise.all(Array.from({ length: workers }, lane))
}

async function park(session, index, warming) {
  const id = 1_000_000 + index
  const begin = performance.now()
  const inputs = order ? { order_id: String(id), save_failure: false } : { workflow_id: id, width }
  let turn = await session.feedStart(source, { inputs, skipTypeCheck })
  const ids = []
  for (const slot of slots) {
    assert(turn instanceof FunctionSnapshot)
    assert.equal(turn.functionName, order ? ['reserve_inventory', 'authorize_payment'][slot] : 'exchange')
    assert.deepEqual(turn.args, order ? [String(id)] : [id, slot])
    ids.push(turn.callId)
    turn = await turn.resumeFuture()
  }
  checkPending(turn, ids)
  const paused = performance.now()
  const bytes = await turn.dump()
  const dumped = performance.now()
  const payload = encode(bytes)
  const packed = performance.now()
  if (warming) {
    // An uninterrupted control also checks compression round trips.
    assert.deepEqual(Buffer.from(decode(payload)), Buffer.from(bytes))
    await finish(turn, id, ids)
    return
  }
  mark(index, bytes, payload)
  // Persist the host's slot-to-call mapping alongside the opaque worker dump.
  const header = Buffer.alloc(8 + width * 4)
  header.writeUInt32LE(index)
  header.writeUInt32LE(payload.length, 4)
  for (const slot of slots) header.writeUInt32LE(ids[slot], 8 + 4 * slot)
  writeAll(header)
  writeAll(payload)
  record('toWait', index, paused - begin)
  record('dump', index, dumped - paused)
  record('compress', index, packed - dumped)
}

async function restore(session, index, warming) {
  // Read the entire record before yielding, so concurrent lanes never share a record.
  const header = readExactly(8 + width * 4)
  const original = header.readUInt32LE()
  const ids = slots.map((slot) => header.readUInt32LE(8 + 4 * slot))
  const payload = readExactly(header.readUInt32LE(4))
  const read = performance.now()
  const bytes = decode(payload)
  const decoded = performance.now()
  const turn = await session.loadSnapshot(bytes)
  const loaded = performance.now()
  checkPending(turn, ids)
  await finish(turn, 1_000_000 + original, ids)
  if (!warming) {
    mark(original, bytes, payload)
    record('decompress', index, decoded - read)
    record('load', index, loaded - decoded)
    record('resumeAndCheck', index, performance.now() - loaded)
  }
}

function checkPending(turn, ids) {
  assert(turn instanceof FutureSnapshot)
  assert.equal(turn.pendingCallIds.length, ids.length)
  assert.equal(new Set(ids).size, ids.length)
  assert.deepEqual(new Set(turn.pendingCallIds), new Set(ids))
}

async function finish(turn, id, ids) {
  const values = slots.map((slot) => (order ? null : id + slot + 1))
  const replies = ids.map((callId, i) => ({ callId, value: values[i] })).reverse()
  let done = await turn.resume(replies)
  if (order) {
    // Run the unchanged success path to completion with deterministic local replies.
    for (const action of ['commit', 'notify', 'close_order']) {
      assert(done instanceof FunctionSnapshot)
      assert.equal(done.functionName, action)
      assert.deepEqual(done.args, [String(id)])
      const callId = done.callId
      const pending = await done.resumeFuture()
      checkPending(pending, [callId])
      done = await pending.resume([{ callId, value: action === 'commit' ? String(id) : null }])
    }
  }
  assert(done instanceof MontyComplete)
  assert.deepEqual(done.output, order ? ['receipt:' + id] : [id, values])
}

function mark(index, bytes, payload) {
  assert.equal(seen[index], 0, 'duplicate or out-of-range workflow')
  seen[index] = 1
  rawBytes += bytes.length
  storedBytes += payload.length
  minRawBytes = Math.min(minRawBytes, bytes.length)
  maxRawBytes = Math.max(maxRawBytes, bytes.length)
  minStoredBytes = Math.min(minStoredBytes, payload.length)
  maxStoredBytes = Math.max(maxStoredBytes, payload.length)
}

function readExactly(length) {
  const data = Buffer.allocUnsafe(length)
  for (let done = 0; done < length;) {
    const n = readSync(fd, data, done, length - done, offset)
    assert(n > 0, 'truncated checkpoint file')
    offset += n
    done += n
  }
  return data
}

function writeAll(data) {
  for (let done = 0; done < data.length;) {
    const n = writeSync(fd, data, done, data.length - done)
    assert(n > 0)
    done += n
  }
}

function record(key, index, ms) {
  timers[key] ??= new Float64Array(count)
  timers[key][index] = ms
}

function percentiles(values) {
  values.sort()
  const quantile = (p) => values[Math.ceil(p * values.length) - 1]
  return { p50: quantile(0.5), p95: quantile(0.95), p99: quantile(0.99), max: values.at(-1) }
}
