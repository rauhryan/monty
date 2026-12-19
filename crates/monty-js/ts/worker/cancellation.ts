/** Check each worker instance before configuring it or dispatching guest code. */
export function admitCancellationContract(worker: { cancellationContract?: unknown }): void {
  try {
    if (typeof worker.cancellationContract !== 'function') throw new Error('missing capability export')
    const revision: unknown = worker.cancellationContract()
    if (typeof revision !== 'number' || !Number.isInteger(revision) || revision !== 9) {
      throw new Error('unsupported capability revision')
    }
  } catch (cause) {
    throw Object.assign(new Error('Monty cancellation contract unsupported', { cause }), {
      code: 'MONTY_CANCELLATION_CONTRACT_UNSUPPORTED',
    })
  }
}
