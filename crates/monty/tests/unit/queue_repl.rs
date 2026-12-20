//! Live queue/task records and restored abandonment, measured before REPL teardown.
use super::{
    concurrent_tests::{probe_pending, scoped_repl, start_exchange, start_scoped},
    *,
};
use crate::{Dump, Session, SessionRef, dump};

/// Repeated cancelled and ordinary scopes release cycles, futures and scheduler records.
#[test]
fn ownership_queue_scope_records_and_abandonment() {
    let fixture = include_str!("../fixtures/concurrency/public_queues/scoped-ownership.py");
    for host_cancel in [false, true] {
        check_queue_scope_ownership(fixture, host_cancel);
    }
}

fn check_queue_scope_ownership(fixture: &str, host_cancel: bool) {
    let mut repl = scoped_repl("queues.py");
    let definitions = fixture.strip_suffix("asyncio.run(parent())\n").unwrap();
    repl.feed_run(
        definitions,
        vec![("exchange".into(), MontyObject::function("exchange", None))],
        PrintWriter::Disabled,
    )
    .unwrap();
    repl.heap.with(&mut (), |heap, ()| heap.collect_cycles());
    let baseline = repl.heap.entry_count();
    for repetition in 0..24 {
        let mut progress = repl
            .feed_start("asyncio.run(parent())", vec![], PrintWriter::Disabled)
            .unwrap();
        let mut first = true;
        let mut labels = Vec::new();
        loop {
            if matches!(progress, ReplProgress::Complete { .. }) {
                break;
            }
            let bytes = dump("queues.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("suspended")
            };
            let mut copy = *copy;
            if repetition % 2 == 0 {
                std::mem::swap(&mut progress, &mut copy);
            }
            let mut abandoned = copy.into_repl();
            abandoned.heap.with(&mut (), |heap, ()| heap.collect_cycles());
            assert_eq!(abandoned.heap.entry_count(), baseline, "abandonment before teardown");
            if let ReplProgress::FunctionCall(call) = progress {
                assert_eq!(call.function_name, "exchange");
                labels.push(call.args.arg(0).unwrap().as_str().unwrap().to_owned());
                progress = call.resume_pending(PrintWriter::Disabled).unwrap();
                continue;
            }
            let pending = progress.into_resolve_futures().unwrap();
            if labels.last().unwrap() == "parent-cleanup" {
                assert_eq!(pending.snapshot.vm_state.ownership_child_counts(), (1, 0, 0));
                assert_eq!(pending.snapshot.vm_state.ownership_gather_counts(), (0, 0, 0, 0));
            }
            let results = if host_cancel && first {
                vec![]
            } else {
                pending
                    .pending_call_ids()
                    .iter()
                    .map(|id| (*id, ExtFunctionResult::Return(MontyObject::none())))
                    .collect()
            };
            progress = pending
                .resume_native(
                    results,
                    host_cancel.then(|| if first { "FIRST" } else { "SECOND" }.into()),
                    PrintWriter::Disabled,
                )
                .unwrap();
            first = false;
        }
        assert_eq!(labels, ["body", "cleanup", "cleanup", "parent-cleanup"]);
        let (mut completed, value) = progress.into_complete().unwrap();
        if host_cancel {
            completed
                .feed_run(
                    "assert outcome['status'] == 'cancelled'\nassert outcome['reason'] == 'FIRST'\noutcome = None",
                    vec![("outcome".into(), value)],
                    PrintWriter::Disabled,
                )
                .unwrap();
        } else {
            assert_eq!(value, MontyObject::none());
        }
        completed.heap.with(&mut (), |heap, ()| heap.collect_cycles());
        assert_eq!(
            completed.heap.entry_count(),
            baseline,
            "completed cycle before teardown"
        );
        repl = completed;
    }
}

/// The next existing FIFO waiter progresses when a woken predecessor is cancelled.
#[test]
fn ownership_queue_fifo_reservation_cancel() {
    for (fixture, put) in [
        (
            include_str!("../fixtures/concurrency/public_queues/scoped-fifo.py"),
            true,
        ),
        (
            include_str!("../fixtures/concurrency/public_queues/scoped-waiters.py"),
            false,
        ),
    ] {
        probe_pending(start_scoped("queues.py", fixture), |vm| {
            vm.ownership_probe_queue_waiter(put);
        });
    }
}

/// The public coroutine wrapper retains the original activation-time arbitration:
/// cancelling a reserved first waiter gives the next FIFO waiter the same item/slot.
#[test]
fn ownership_queue_public_fifo_reservation_cancel() {
    for (fixture, put) in [
        (
            include_str!("../fixtures/concurrency/public_queues/bounded-fifo.py"),
            true,
        ),
        (
            include_str!("../fixtures/concurrency/public_queues/getters-fifo.py"),
            false,
        ),
    ] {
        let repl = MontyRepl::new("queues.py", ResourceTracker::default(), CompileOptions::default());
        probe_pending(start_exchange(repl, fixture), |vm| vm.ownership_probe_queue_waiter(put));
    }
}
