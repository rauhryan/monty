// Use the public JS sessions for both workers. No guest path reaches the host filesystem.
import { readFileSync } from 'node:fs'

const { Monty, MontyRuntimeError, MontyTypingError, MontyComplete, FunctionSnapshot, FutureSnapshot, NOT_HANDLED } =
  process.argv[2] === 'wasm'
    ? await import('../../crates/monty-js/dist/worker/index.node.js')
    : await import('../../crates/monty-js/dist/index.js')
const { files, adapter, cases } = JSON.parse(readFileSync(0, 'utf8'))
const sources = new Map()
for (const [name, source] of Object.entries(files)) {
  sources.set('/' + name, source)
  sources.set('/' + name.replace(/^anyio\//, 'upstream/'), source)
}

for (const [name, source] of Object.entries(adapter)) sources.set('/' + name, source)

const results = {}
const pool = await Monty.create()
try {
  for (const [name, code] of Object.entries(cases)) {
    let session = await pool.checkout({
      typeCheck: name.startsWith('typed_') || name.startsWith('resource_'),
      typeCheckStubs: name.startsWith('resource_') ? 'async def host_wait() -> str: ...' : undefined,
      typeCheckFormat: 'concise',
    })
    const attempts = []
    const reads = []
    try {
      const options = {
        os(operation, args) {
          if (operation !== 'Path.read_text') return NOT_HANDLED
          attempts.push(args[0])
          if (sources.has(args[0])) reads.push(args[0])
          return sources.get(args[0]) ?? NOT_HANDLED
        },
      }
      if (name === 'typed_forced_close') {
        const labels = []
        let snap = await session.feedStart(code, options)
        while (snap instanceof FunctionSnapshot && snap.functionName === 'exchange') {
          labels.push(snap.args[0])
          const id = snap.callId
          snap = await snap.resumeFuture()
          if (!(snap instanceof FutureSnapshot)) throw new Error('expected a host wait')
          snap = await snap.resume([{ callId: id, value: 'ok' }])
        }
        if (!(snap instanceof MontyComplete)) throw new Error('forced close did not finish')
        results[name] = { attempts, reads, output: { labels, events: JSON.parse(snap.output) } }
      } else if (name === 'resource_wait') {
        let snap = await session.feedStart(code, {
          ...options,
          externalLookup: { host_wait: () => 'host reply' },
        })
        while (
          !(snap instanceof MontyComplete) &&
          !(snap instanceof FunctionSnapshot && snap.functionName === 'host_wait')
        ) {
          snap = await snap.resumeAuto()
        }
        if (!(snap instanceof FunctionSnapshot)) throw new Error('resource did not wait for the host')
        const pending = await snap.resumeFuture()
        if (!(pending instanceof FutureSnapshot) || pending.pendingCallIds.length !== 1) {
          throw new Error('expected a single pending host call')
        }
        const id = pending.pendingCallIds[0]
        const bytes = await pending.dump()
        await session.close()
        session = await pool.checkout()
        const restored = await session.loadSnapshot(bytes, options)
        if (
          !(restored instanceof FutureSnapshot) ||
          restored.pendingCallIds.length !== 1 ||
          restored.pendingCallIds[0] !== id
        ) {
          throw new Error('restored host wait changed')
        }
        const done = await restored.resume([{ callId: id, value: 'host reply' }])
        if (!(done instanceof MontyComplete)) throw new Error('resource did not finish after host reply')
        // The dump must also retain the imported type information without fetching files again.
        try {
          await session.feedRun('async def invalid() -> None:\n    await aclose_forcefully(1)')
          throw new Error('restored session accepted an invalid resource')
        } catch (error) {
          if (!(error instanceof MontyTypingError) || !error.display().includes('invalid-argument-type')) throw error
        }
        results[name] = {
          attempts,
          reads,
          output: done.output,
          restored: true,
        }
      } else {
        const output = await session.feedRun(code, options)
        results[name] = { attempts, reads, output }
      }
    } catch (error) {
      if (error instanceof MontyTypingError) {
        results[name] = { attempts, reads, diagnostics: error.display() }
      } else if (error instanceof MontyRuntimeError) {
        results[name] = {
          attempts,
          reads,
          error: error.message,
          traceback: error.display(),
        }
      } else {
        throw error
      }
    } finally {
      await session.close()
    }
  }
} finally {
  await pool.close()
}
console.log(JSON.stringify(results))
