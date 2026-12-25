// One invocation owns one Wasm worker. Only load files from this example's private run directory.
import assert from 'node:assert/strict'
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { deserialize, serialize } from 'node:v8'
import {
  FunctionSnapshot,
  FutureSnapshot,
  Monty,
  MontyComplete,
  MontyRuntimeError,
  MontyTypingError,
  type FutureResolution,
  type Snapshot,
  type MontySession,
} from '@pydantic/monty/wasm'
import { compressSnapshot, decompressSnapshot } from '@pydantic/monty/zstd'

const [scenario, phase, directory] = process.argv.slice(2)
assert(directory, 'Run npm run test:order to create a private directory for each order')
const effectFile = join(directory, 'effects')
const checkpointFile = join(directory, 'checkpoint')
const maxSnapshotBytes = 1024 * 1024 // This example allows at most 1 MiB per uncompressed dump.
const order = 'order-42'
const source = readFileSync(new URL('order.py', import.meta.url), 'utf8')
const stubs = readFileSync(new URL('host.pyi', import.meta.url), 'utf8')
const race = ['committed', 'aborted', 'unknown'].includes(scenario)
const failingCleanup = ['propagate', 'save'].includes(scenario)
const paymentFirst = ['payment-first', 'reserve-fails'].includes(scenario)

type RecordEntry = { id: string; value: string | null; error?: string }
type Checkpoint = { snapshotZstd: Uint8Array; pending: Map<number, string>; requests: string[] }

// Each operation occurs at most once per order in this example. The simulated
// service owns its record independently of the host's last VM checkpoint.
const effects: RecordEntry[] = phase === 'restore' ? deserialize(readFileSync(effectFile)) : []
function perform(action: string): RecordEntry {
  const id = order + '/' + action
  const previous = effects.find((entry) => entry.id === id)
  if (previous) return previous

  const entry: RecordEntry = { id, value: null }
  switch (action) {
    case 'reserve_inventory':
      if (scenario === 'reserve-fails') entry.error = 'out of stock'
      break
    case 'authorize_payment':
      if (scenario === 'authorize-fails') entry.error = 'card refused'
      break
    case 'commit':
      entry.value = race ? scenario : failingCleanup ? 'aborted' : 'committed'
      break
    case 'lookup_commit':
      entry.value = effects.find((effect) => effect.id === order + '/commit')?.value ?? 'unknown'
      break
    case 'void_payment':
      if (failingCleanup) entry.error = 'reversal failed'
      break
    case 'release_inventory':
    case 'request_review':
    case 'notify':
    case 'close_order':
      break
    default:
      throw new Error(`unexpected operation ${action}`)
  }
  effects.push(entry)
  writeFileSync(effectFile, serialize(effects))
  return entry
}

const saved: Checkpoint | undefined = phase === 'restore' ? deserialize(readFileSync(checkpointFile)) : undefined
const pending = saved?.pending ?? new Map<number, string>()
const requests = saved?.requests ?? []

async function drive(session: MontySession) {
  let turn: Snapshot = saved
    ? await session.loadSnapshot(decompressSnapshot(saved.snapshotZstd, maxSnapshotBytes))
    : await session.feedStart(scenario === 'invalid' ? 'await commit(42)' : source, {
        inputs: { order_id: order, save_failure: scenario === 'save' },
      })

  while (!(turn instanceof MontyComplete)) {
    if (turn instanceof FunctionSnapshot) {
      assert(!turn.isOsFunction)
      assert.deepEqual(turn.args, [order])
      if (turn.functionName === 'commit') {
        assert.equal(effects.length, 2)
        assert(effects.every((entry) => !entry.error))
      }
      requests.push(turn.functionName)
      pending.set(turn.callId, turn.functionName)
      turn = await turn.resumeFuture()
      continue
    }
    assert(turn instanceof FutureSnapshot)
    assert.deepEqual(new Set(turn.pendingCallIds), new Set(pending.keys()))
    // Let both children start before settling either. The service can reply in either order.
    if (effects.length === 0) assert.equal(pending.size, 2)
    const first = paymentFirst ? 'authorize_payment' : 'reserve_inventory'
    const callId = turn.pendingCallIds.find((id) => pending.get(id) === first) ?? turn.pendingCallIds[0]
    const action = pending.get(callId)
    assert(action)

    const releasing = action === 'release_inventory' && failingCleanup
    if (releasing && !saved) {
      turn = await turn.cancel('stop')
      assert(turn instanceof FutureSnapshot)
      assert.deepEqual(turn.pendingCallIds, [callId])
      if (phase === 'before' || phase === 'after') {
        const dump = await turn.dump()
        assert(dump.byteLength <= maxSnapshotBytes)
        const checkpoint: Checkpoint = { snapshotZstd: compressSnapshot(dump), pending, requests }
        writeFileSync(checkpointFile, serialize(checkpoint))
        if (phase === 'after') perform(action)
        return 'paused'
      }
    }

    const effect = perform(action)
    pending.delete(callId)
    const value = action === 'commit' ? (effect.value === 'committed' ? 'R42' : 'declined') : effect.value
    const reply: FutureResolution = effect.error ? { callId, error: new Error(effect.error) } : { callId, value }
    if (action === 'commit' && race) {
      turn = await turn.cancel('stop', effect.value === 'committed' ? [reply] : [])
    } else if (releasing) {
      turn = await turn.cancel('again', [reply])
    } else {
      turn = await turn.resume([reply])
    }
  }
  return turn.output
}

const pool = await Monty.create({ maxProcesses: 1 })
try {
  const session = await pool.checkout({ typeCheck: true, typeCheckStubs: stubs })
  try {
    const result = await drive(session).catch((error: unknown) => {
      if (error instanceof MontyRuntimeError) return error.exception
      if (error instanceof MontyTypingError) return { diagnostics: error.message }
      throw error
    })
    console.log(JSON.stringify({ requests, effects, result }, (_, v) => (v instanceof Map ? Object.fromEntries(v) : v)))
  } finally {
    await session.close()
  }
} finally {
  await pool.close()
}
