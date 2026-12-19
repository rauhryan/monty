// Run the consumer in separate processes so a restart cannot reuse live JS state.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const host = fileURLToPath(new URL('host.ts', import.meta.url))
const reserve = 'reserve_inventory'
const authorize = 'authorize_payment'
const rollback = 'void_payment'
const release = 'release_inventory'

type Trace = {
  requests: string[]
  effects: { id: string; value: string | null; error?: string }[]
  result: unknown
}

function run(scenario: string, cut?: 'before' | 'after'): Trace {
  const dir = mkdtempSync(join(tmpdir(), 'monty-order-'))
  function start(phase: string): Trace {
    const output = execFileSync(process.execPath, [host, scenario, phase, dir], { encoding: 'utf8', timeout: 60_000 })
    return JSON.parse(output)
  }
  try {
    if (cut) {
      const paused = start(cut)
      assert.equal(paused.result, 'paused')
      assert.equal(paused.requests.at(-1), release)
      assert.equal(paused.effects.at(-1)?.id, 'order-42/' + (cut === 'after' ? release : rollback))
    }
    const trace = start(cut ? 'restore' : 'run')
    console.log(
      scenario,
      cut ?? '',
      trace.effects.map((e) => e.id.split('/')[1]).join(' → '),
      JSON.stringify(trace.result),
    )
    // Canonicalize only the two independent requests before comparing restarted runs.
    trace.requests = [...trace.requests.slice(0, 2).sort(), ...trace.requests.slice(2)]
    return trace
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

// The scheduler may start either child first. Settlement order is controlled by the host.
function checkCalls(trace: Trace, actions: string[], paymentFirst = false) {
  const acquisitions = paymentFirst ? [authorize, reserve] : [reserve, authorize]
  const rest = [...actions, 'close_order']
  assert.deepEqual(trace.requests.slice(0, 2), [authorize, reserve])
  assert.deepEqual(trace.requests.slice(2), rest)
  assert.deepEqual(
    trace.effects.map((e) => e.id),
    [...acquisitions, ...rest].map((name) => 'order-42/' + name),
  )
}

function cancelled(events: string[], interrupted: unknown = null) {
  return {
    status: 'cancelled',
    reason: 'stop',
    value: [...events, 'cancel:stop'],
    error: null,
    interrupted_error: interrupted,
    value_export_error: null,
  }
}

const invalid = run('invalid')
assert.deepEqual(invalid.requests, [])
assert.deepEqual(invalid.effects, [])
assert.match((invalid.result as { diagnostics: string }).diagnostics, /invalid-argument-type.*commit/)

for (const scenario of ['success', 'payment-first']) {
  const trace = run(scenario)
  checkCalls(trace, ['commit', 'notify'], scenario === 'payment-first')
  assert.deepEqual(trace.result, ['receipt:R42'])
}

for (const scenario of ['reserve-fails', 'authorize-fails']) {
  const trace = run(scenario)
  const stockFailed = scenario === 'reserve-fails'
  checkCalls(trace, [stockFailed ? rollback : release], stockFailed)
  const failure = trace.result as { typeName: string; message: string }
  assert.equal(failure.typeName, 'RuntimeError')
  assert.match(failure.message, stockFailed ? /out of stock/ : /card refused/)
}

for (const outcome of ['committed', 'aborted', 'unknown']) {
  const trace = run(outcome)
  const cleanup = outcome === 'aborted' ? [rollback, release] : outcome === 'unknown' ? ['request_review'] : []
  checkCalls(trace, ['commit', 'lookup_commit', ...cleanup])
  assert.equal(trace.effects[2].value, outcome)
  assert.equal(trace.effects[3].value, outcome)
  const events = ['lookup:' + outcome]
  if (outcome === 'aborted') events.push('released')
  assert.deepEqual(trace.result, cancelled(events))
}

const declined = { type: 'ValueError', message: 'commit declined', message_truncated: false }
for (const scenario of ['propagate', 'save']) {
  const trace = run(scenario)
  checkCalls(trace, ['commit', rollback, release])
  const failure =
    scenario === 'save'
      ? declined
      : {
          type: 'RuntimeError',
          message: 'reversal failed',
          message_truncated: false,
          chain: [{ relation: 'context', ...declined }],
          chain_truncated: false,
        }
  const events = scenario === 'save' ? ['saved:reversal failed', 'released'] : ['released']
  assert.deepEqual(trace.result, cancelled(events, { ...failure, representation: 'metadata-only' }))
  for (const cut of ['before', 'after'] as const) {
    assert.deepEqual(run(scenario, cut), trace)
  }
}
