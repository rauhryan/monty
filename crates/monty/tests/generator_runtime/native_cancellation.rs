//! Native cancellation, protected cleanup and terminal diagnostic ownership.

#[cfg(feature = "cancellation-test-hooks")]
use monty::cancellation_test_hooks;
use monty::{Dump, ReplProgress, Session, SessionRef, dump};
use monty_types::{ExcType, ExtFunctionResult, MontyException, MontyObject, PrintWriter};

use super::support::{checked_run, new_repl, restore_after_disposal};

/// Both original and loaded graphs reclaim aliases/cycles before heap teardown.
#[test]
fn async_cleanup_releases_aliases_and_cycles() {
    let definitions = concat!(
        "import asyncio\n",
        include_str!("../fixtures/concurrency/native_cleanup/semantics.py")
    );
    let mut repl = new_repl();
    repl.feed_run(
        definitions,
        vec![("exchange".into(), MontyObject::function("exchange", None))],
        PrintWriter::Stdout,
    )
    .unwrap();
    let baseline = repl.heap_entry_count();
    let mut progress = repl
        .feed_start("asyncio.run(semantic_body())", vec![], PrintWriter::Stdout)
        .unwrap();
    for phase in ["read", "audit", "close"] {
        let call = progress.into_function_call().unwrap();
        let observation: serde_json::Value = serde_json::from_str(call.args.arg(0).unwrap().as_str().unwrap()).unwrap();
        assert_eq!(observation["phase"], phase);
        progress = call.resume_pending(PrintWriter::Stdout).unwrap();
        assert!(matches!(progress, ReplProgress::ResolveFutures(_)));
        let bytes = dump("host-coroutine.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("native pending future")
        };
        // No guest cleanup is run on either independent physical abandonment.
        for (kind, pending) in [("original", progress), ("restored", *restored)] {
            let mut repl = pending.into_repl();
            let expected = match phase {
                "read" => "[]",
                "audit" => "[['caught', 'task-cancel:FIRST']]",
                _ => "[['caught', 'task-cancel:FIRST'], ['audit-error', 'AUDIT']]",
            };
            repl.feed_run(
                &format!("assert TRACE == {expected}\nTRACE = []\npulse = []\npulse = None"),
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
            assert_eq!(
                repl.heap_entry_count(),
                baseline,
                "{phase}/{kind}: abandoned host coroutine"
            );
        }
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("native pending future")
        };
        let pending = restored.into_resolve_futures().unwrap();
        let id = pending.pending_call_ids()[0];
        let answer = match phase {
            "read" => ExtFunctionResult::Error(MontyException::new(
                ExcType::ValueError,
                Some("task-cancel:FIRST".into()),
            )),
            "audit" => ExtFunctionResult::Error(MontyException::new(ExcType::ValueError, Some("AUDIT".into()))),
            _ => ExtFunctionResult::Return(MontyObject::string("\"closed\"")),
        };
        progress = pending.resume(vec![(id, answer)], PrintWriter::Stdout).unwrap();
    }
    let (mut repl, value) = progress.into_complete().unwrap();
    assert_eq!(value.as_ref().as_str(), Some("caught"));
    repl.feed_run("assert TRACE == [['caught', 'task-cancel:FIRST'], ['audit-error', 'AUDIT'], ['close', 'closed']]\nTRACE = []\npulse = []\npulse = None", vec![], PrintWriter::Stdout).unwrap();
    assert_eq!(repl.heap_entry_count(), baseline);
}

/// Opt-in yields must not change ordinary send, delegation or asyncio await.
#[test]
fn generator_entry_preserves_ordinary_iteration() {
    checked_run(
        r#"
import asyncio
def ordinary():
    yield 7
    return 9
g = ordinary()
assert next(g) == 7
try:
    g.send(None)
except StopIteration as done:
    assert done.value == 9
async def invalid():
    await ordinary()
try:
    asyncio.run(invalid())
except TypeError as error:
    assert str(error) == "'generator' object can't be awaited"
else:
    assert False, 'ordinary generator await accepted'
def bad():
    try:
        yield 7
    except TypeError:
        return 'bad-yield'
assert bad()._native1() == 'bad-yield'
g = ordinary = invalid = bad = None
None
"#,
    );
}

/// Distinct upstream tasks own native generator chains; reversed host results
/// wake the right chain without a Python ready queue or trampoline.
#[test]
fn gather_routes_reversed_replies_to_delegating_generators() {
    let mut repl = new_repl();
    repl.feed_run(
        r"
import asyncio

def request(label):
    return (yield exchange(label))

def body(label):
    return (yield from request(label))
",
        vec![("exchange".into(), MontyObject::function("exchange", None))],
        PrintWriter::Stdout,
    )
    .unwrap();
    let baseline = repl.heap_entry_count();
    let mut progress = repl
        .feed_start(
            "await asyncio.gather(body('A'), body('B'))",
            vec![],
            PrintWriter::Stdout,
        )
        .unwrap();
    let mut ids = Vec::new();
    while let ReplProgress::FunctionCall(call) = progress {
        ids.push(call.call_id);
        progress = call.resume_pending(PrintWriter::Stdout).unwrap();
    }
    assert_eq!(ids.len(), 2);
    let bytes = dump("host-coroutine.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
    let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
        panic!("tasks")
    };
    for pending in [progress, *restored] {
        let mut repl = pending.into_repl();
        repl.feed_run("pulse = []\npulse = None", vec![], PrintWriter::Stdout)
            .unwrap();
        assert_eq!(repl.heap_entry_count(), baseline);
    }
    let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
        panic!("tasks")
    };
    let (mut repl, value) = restored
        .into_resolve_futures()
        .unwrap()
        .resume(
            vec![
                (ids[1], ExtFunctionResult::Return(MontyObject::string("b"))),
                (ids[0], ExtFunctionResult::Return(MontyObject::string("a"))),
            ],
            PrintWriter::Stdout,
        )
        .unwrap()
        .into_complete()
        .unwrap();
    assert_eq!(
        value,
        MontyObject::list([MontyObject::string("a"), MontyObject::string("b")])
    );
    repl.feed_run("pulse = []\npulse = None", vec![], PrintWriter::Stdout)
        .unwrap();
    assert_eq!(repl.heap_entry_count(), baseline);
}

/// A host-cancel request cannot opt an ordinary asyncio task into native policy.
#[test]
fn host_cancellation_preserves_guest_errors_during_await() {
    let repl = new_repl();
    let progress = repl
        .feed_start(
            "try:\n    await exchange()\nexcept ValueError as e:\n    result = str(e)\nresult",
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Stdout,
        )
        .unwrap()
        .into_function_call()
        .unwrap()
        .resume_pending(PrintWriter::Stdout)
        .unwrap();
    let bytes = dump("default.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
    let pending = progress.into_resolve_futures().unwrap();
    let error = pending
        .resume_native(vec![], Some("host".into()), PrintWriter::Stdout)
        .unwrap_err();
    assert_eq!(error.error.exc_type(), ExcType::RuntimeError);
    let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
        panic!("pending")
    };
    let pending = copy.into_resolve_futures().unwrap();
    let id = pending.pending_call_ids()[0];
    let result = pending
        .resume(
            vec![(
                id,
                ExtFunctionResult::Error(MontyException::new(
                    ExcType::ValueError,
                    Some("task-cancel:guest".into()),
                )),
            )],
            PrintWriter::Stdout,
        )
        .unwrap();
    let (_, value) = result.into_complete().unwrap();
    assert_eq!(value, MontyObject::string("task-cancel:guest"));
}

/// Cancellation diagnostics must not retain cyclic args, pending returns, or caught errors.
#[test]
fn caught_cancellation_releases_diagnostic_owners() {
    for mode in ["return", "unsupported", "partial"] {
        for restoring in [false, true] {
            let mut repl = new_repl();
            repl.feed_run(
                r"import asyncio
TRACE = []
async def catch_cancellation(mode):
    token = []
    token.append(token)
    original = TypeError(token)
    alias = original
    try:
        try:
            raise original
        finally:
            assert original is alias
            await exchange('cleanup')
            assert original is alias
    except asyncio.CancelledError as signal:
        assert str(signal) == ''
        await exchange('recovery')
        if mode == 'unsupported':
            return TypeError(token)
        if mode == 'partial':
            return ['prefix', token, TypeError(token)]
        return 'recovered'
",
                vec![("exchange".into(), MontyObject::function("exchange", None))],
                PrintWriter::Stdout,
            )
            .unwrap();
            let baseline = repl.heap_entry_count();
            let mut progress = repl
                .feed_start(
                    &format!("asyncio.run(catch_cancellation('{mode}'))"),
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
            for phase in ["cleanup", "recovery"] {
                let call = progress.into_function_call().unwrap();
                assert_eq!(call.args.arg(0).unwrap().as_str(), Some(phase));
                progress = call.resume_pending(PrintWriter::Stdout).unwrap();
                let bytes = dump(
                    "cancellation-diagnostics.py",
                    None,
                    &[],
                    SessionRef::Suspended(&progress),
                )
                .unwrap();
                let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                    panic!("suspended")
                };
                let (disposed, continuation) = if restoring {
                    (progress, *copy)
                } else {
                    (*copy, progress)
                };
                let mut disposed = disposed.into_repl();
                disposed
                    .feed_run("pulse = []\npulse = None", vec![], PrintWriter::Stdout)
                    .unwrap();
                assert_eq!(
                    disposed.heap_entry_count(),
                    baseline,
                    "{mode}/{phase}: disposal before teardown"
                );
                let pending = continuation.into_resolve_futures().unwrap();
                let id = pending.pending_call_ids()[0];
                progress = pending
                    .resume_native(
                        vec![(id, ExtFunctionResult::Return(MontyObject::none()))],
                        Some(if phase == "cleanup" { "" } else { "REPEAT" }.into()),
                        PrintWriter::Stdout,
                    )
                    .unwrap();
            }
            let (mut repl, value) = progress.into_complete().unwrap();
            let fields = value.as_ref().pairs().unwrap();
            let field = |name| fields.iter().find(|(key, _)| key.as_str() == Some(name)).unwrap().1;
            assert_eq!(field("status").as_str(), Some("cancelled"));
            assert_eq!(field("reason").as_str(), Some(""));
            assert_eq!(
                field("value_export_error").as_str(),
                if mode == "return" {
                    None
                } else {
                    Some("unsupported-value")
                }
            );
            let diagnostic = field("interrupted_error").pairs().unwrap();
            assert!(
                diagnostic
                    .iter()
                    .any(|(key, value)| key.as_str() == Some("type") && value.as_str() == Some("TypeError"))
            );
            drop(value);
            repl.feed_run("pulse = []\npulse = None", vec![], PrintWriter::Stdout)
                .unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{mode}: terminal before teardown");
        }
    }
}

#[test]
fn cancelled_cleanup_live_ownership() {
    let mut repl = new_repl();
    repl.feed_run(
        include_str!("../fixtures/concurrency/native_cleanup/cancellation_ownership.py"),
        vec![("exchange".into(), MontyObject::function("exchange", None))],
        PrintWriter::Stdout,
    )
    .unwrap();
    let baseline = repl.heap_entry_count();
    let mut progress = repl
        .feed_start("asyncio.run(cancellation_body())", vec![], PrintWriter::Stdout)
        .unwrap();
    for (phase, trace) in [
        ("body", "[]"),
        ("inner", "[['caught', ''], 'inner']"),
        ("outer", "[['caught', ''], 'inner', 'outer']"),
    ] {
        let call = progress.into_function_call().unwrap();
        let observation: serde_json::Value = serde_json::from_str(call.args.arg(0).unwrap().as_str().unwrap()).unwrap();
        assert_eq!(observation["phase"], phase);
        progress = call.resume_pending(PrintWriter::Stdout).unwrap();
        let bytes = dump("cancelled-cleanup.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
            panic!("pending")
        };
        for (kind, pending) in [("original", progress), ("restored", *copy)] {
            let mut repl = pending.into_repl();
            repl.feed_run(
                &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{phase}/{kind}: abandoned cleanup");
        }
        let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
            panic!("pending")
        };
        let pending = copy.into_resolve_futures().unwrap();
        let id = pending.pending_call_ids()[0];
        let results = if phase == "body" {
            vec![]
        } else {
            vec![(id, ExtFunctionResult::Return(MontyObject::string("\"ok\"")))]
        };
        progress = pending
            .resume_native(
                results,
                Some(if phase == "body" { "" } else { "REPEAT" }.into()),
                PrintWriter::Stdout,
            )
            .unwrap();
    }
    let (mut repl, value) = progress.into_complete().unwrap();
    assert_eq!(
        value,
        MontyObject::dict([
            (MontyObject::string("status"), MontyObject::string("cancelled")),
            (MontyObject::string("reason"), MontyObject::string("")),
            (MontyObject::string("value"), MontyObject::string("caught")),
            (MontyObject::string("error"), MontyObject::none()),
            (MontyObject::string("interrupted_error"), MontyObject::none()),
            (MontyObject::string("value_export_error"), MontyObject::none()),
        ])
    );
    repl.feed_run(
        "assert TRACE == [['caught', ''], 'inner', 'outer']\nTRACE = []\npulse = []\npulse = None",
        vec![],
        PrintWriter::Stdout,
    )
    .unwrap();
    assert_eq!(
        repl.heap_entry_count(),
        baseline,
        "cancelled completion before teardown"
    );
}

#[test]
fn cleanup_exit_pending_owner_census() {
    for mode in ["return", "error", "cleanup_error"] {
        let mut repl = new_repl();
        repl.feed_run(
            include_str!("../fixtures/concurrency/native_cleanup/cleanup_exit_ownership.py"),
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let mut progress = repl
            .feed_start(
                &format!("asyncio.run(cleanup_exit_entry('{mode}'))"),
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
        for (phase, trace) in [("inner", "['inner']"), ("outer", "['inner', 'outer']")] {
            let call = progress.into_function_call().unwrap();
            let observation: serde_json::Value =
                serde_json::from_str(call.args.arg(0).unwrap().as_str().unwrap()).unwrap();
            assert_eq!(observation["phase"], phase);
            progress = call.resume_pending(PrintWriter::Stdout).unwrap();
            let bytes = dump("cleanup-exit.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("pending")
            };
            for pending in [progress, *copy] {
                let mut repl = pending.into_repl();
                repl.feed_run(
                    &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
                assert_eq!(
                    repl.heap_entry_count(),
                    baseline,
                    "{mode}/{phase}: disposal before teardown"
                );
            }
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("pending")
            };
            let pending = copy.into_resolve_futures().unwrap();
            let id = pending.pending_call_ids()[0];
            let reply = if mode == "cleanup_error" && phase == "inner" {
                ExtFunctionResult::Error(MontyException::new(ExcType::TypeError, Some("CLEANUP".into())))
            } else {
                ExtFunctionResult::Return(MontyObject::string("null"))
            };
            progress = pending
                .resume_native(
                    vec![(id, reply)],
                    Some(if phase == "inner" { "" } else { "REPEAT" }.into()),
                    PrintWriter::Stdout,
                )
                .unwrap();
        }
        let (mut repl, value) = progress.into_complete().unwrap();
        let fields = value.as_ref().pairs().unwrap();
        let field = |name| fields.iter().find(|(key, _)| key.as_str() == Some(name)).unwrap().1;
        assert_eq!(field("status").as_str(), Some("cancelled"));
        assert_eq!(field("reason").as_str(), Some(""));
        assert_eq!(field("error").type_name(), "NoneType");
        if mode != "return" {
            let diagnostic = field("interrupted_error").pairs().unwrap();
            let message = diagnostic
                .iter()
                .find(|(key, _)| key.as_str() == Some("message"))
                .unwrap()
                .1;
            assert_eq!(
                message.as_str(),
                Some(if mode == "error" { "ORIGINAL" } else { "CLEANUP" })
            );
        }
        drop(value);
        let trace = "['inner', 'outer', ['caught', '']]";
        repl.feed_run(
            &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
            vec![],
            PrintWriter::Stdout,
        )
        .unwrap();
        assert_eq!(repl.heap_entry_count(), baseline, "{mode}: terminal before teardown");
    }
}

#[test]
fn cancellation_dispatch_owner_census() {
    for mode in ["error", "cleanup_error"] {
        let mut repl = new_repl();
        repl.feed_run(
            r"import asyncio
import json
TRACE = []
async def operation(name):
    return json.loads(await exchange(json.dumps({'phase': name})))
def choose():
    TRACE.append('FORBIDDEN-match')
    return TypeError
async def cleanup_exit_entry(mode):
    token = []
    token.append(token)
    failure = TypeError('ORIGINAL')
    aliases = [token, token, failure, failure]
    try:
        try:
            raise ValueError('bound')
        except ValueError as bound:
            try:
                raise failure
            finally:
                TRACE.append('inner')
                await operation('inner')
    except choose() as error:
        TRACE.append('FORBIDDEN-handler')
        raise
    finally:
        assert aliases[0] is token and aliases[1] is token
        assert aliases[2] is failure and aliases[3] is failure
        TRACE.append('outer')
        await operation('outer')
",
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let mut progress = repl
            .feed_start(
                &format!("asyncio.run(cleanup_exit_entry('{mode}'))"),
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
        for (phase, trace) in [
            ("inner", "['inner']"),
            ("outer", "['inner', 'FORBIDDEN-match', 'outer']"),
        ] {
            let call = progress.into_function_call().unwrap();
            let observation: serde_json::Value =
                serde_json::from_str(call.args.arg(0).unwrap().as_str().unwrap()).unwrap();
            assert_eq!(observation["phase"], phase);
            progress = call.resume_pending(PrintWriter::Stdout).unwrap();
            let bytes = dump("cancellation-dispatch.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("pending")
            };
            for pending in [progress, *copy] {
                let mut repl = pending.into_repl();
                repl.feed_run(
                    &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
                assert_eq!(
                    repl.heap_entry_count(),
                    baseline,
                    "{mode}/{phase}: disposal before teardown"
                );
            }
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("pending")
            };
            let pending = copy.into_resolve_futures().unwrap();
            let id = pending.pending_call_ids()[0];
            let reply = if mode == "cleanup_error" && phase == "inner" {
                ExtFunctionResult::Error(MontyException::new(ExcType::TypeError, Some("CLEANUP".into())))
            } else {
                ExtFunctionResult::Return(MontyObject::string("null"))
            };
            progress = pending
                .resume_native(
                    vec![(id, reply)],
                    Some(if phase == "inner" { "" } else { "REPEAT" }.into()),
                    PrintWriter::Stdout,
                )
                .unwrap();
        }
        let (mut repl, value) = progress.into_complete().unwrap();
        drop(value);
        let trace = "['inner', 'FORBIDDEN-match', 'outer']";
        repl.feed_run(
            &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
            vec![],
            PrintWriter::Stdout,
        )
        .unwrap();
        assert_eq!(repl.heap_entry_count(), baseline, "{mode}: terminal before teardown");
    }
}

#[test]
fn cancellation_active_selector_owner_census() {
    for (mode, restoring) in [
        ("explicit", false),
        ("explicit", true),
        ("implicit", false),
        ("implicit", true),
        ("cleanup_error", false),
        ("cleanup_error", true),
    ] {
        let mut repl = new_repl();
        repl.feed_run(
            r"import asyncio
import json
TRACE = []
async def operation(name):
    return json.loads(await exchange(json.dumps({'phase': name})))
async def choose(mode):
    try:
        if mode != 'implicit':
            return ValueError
    finally:
        TRACE.append('inner')
        await operation('inner')
async def cleanup_exit_entry(mode):
    token = []
    token.append(token)
    failure = TypeError('ORIGINAL')
    aliases = [token, token, failure, failure]
    try:
        try:
            raise ValueError('bound')
        except ValueError as bound:
            try:
                raise failure
            except (await choose(mode)) or ValueError as selected:
                TRACE.append('FORBIDDEN-handler')
    finally:
        try:
            raise
        except asyncio.CancelledError as active:
            assert str(active) == ''
        assert aliases[0] is token and aliases[1] is token
        assert aliases[2] is failure and aliases[3] is failure
        TRACE.append('outer')
        await operation('outer')
",
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let mut progress = repl
            .feed_start(
                &format!("asyncio.run(cleanup_exit_entry('{mode}'))"),
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
        for (phase, trace) in [("inner", "['inner']"), ("outer", "['inner', 'outer']")] {
            let call = progress.into_function_call().unwrap();
            let observation: serde_json::Value =
                serde_json::from_str(call.args.arg(0).unwrap().as_str().unwrap()).unwrap();
            assert_eq!(observation["phase"], phase);
            progress = call.resume_pending(PrintWriter::Stdout).unwrap();
            let bytes = dump("exception-selector.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("pending")
            };
            let (disposed, continuation) = if restoring {
                let Session::Suspended(continuation) = Dump::load(&bytes).unwrap().state else {
                    panic!("pending")
                };
                (vec![progress, *copy], *continuation)
            } else {
                (vec![*copy], progress)
            };
            for pending in disposed {
                let mut repl = pending.into_repl();
                repl.feed_run(
                    &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
                assert_eq!(
                    repl.heap_entry_count(),
                    baseline,
                    "{mode}/{phase}: disposal before teardown"
                );
            }
            let pending = continuation.into_resolve_futures().unwrap();
            let id = pending.pending_call_ids()[0];
            let reply = if mode == "cleanup_error" && phase == "inner" {
                ExtFunctionResult::Error(MontyException::new(ExcType::TypeError, Some("CLEANUP".into())))
            } else {
                ExtFunctionResult::Return(MontyObject::string("null"))
            };
            progress = pending
                .resume_native(
                    vec![(id, reply)],
                    Some(if phase == "inner" { "" } else { "REPEAT" }.into()),
                    PrintWriter::Stdout,
                )
                .unwrap();
        }
        let (mut repl, value) = progress.into_complete().unwrap();
        drop(value);
        let trace = "['inner', 'outer']";
        repl.feed_run(
            &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
            vec![],
            PrintWriter::Stdout,
        )
        .unwrap();
        assert_eq!(repl.heap_entry_count(), baseline, "{mode}: terminal before teardown");
    }
}

/// A later exception must not replace the original cancellation reason.
#[test]
fn cancellation_export_releases_uncaught_and_later_errors() {
    for mode in ["uncaught", "later"] {
        check_cancellation_export(mode);
    }
}

#[cfg(feature = "cancellation-test-hooks")]
#[test]
fn cancellation_export_releases_pins_on_faults_and_depth_limits() {
    for mode in [
        "depth",
        "terminal",
        "delivery-internal",
        "delivery-uncatchable",
        "projection-internal",
        "projection-uncatchable",
    ] {
        check_cancellation_export(mode);
    }
}

fn check_cancellation_export(mode: &str) {
    for restoring in [false, true] {
        let mut repl = new_repl();
        repl.feed_run(
            include_str!("../fixtures/concurrency/cancellation_export/ownership.py"),
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let mut progress = Some(
            repl.feed_start(
                &format!("asyncio.run(cancel_during_cleanup('{mode}'))"),
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap(),
        );
        let phases: &[&str] = if mode == "uncaught" || mode.starts_with("delivery-") {
            &["cleanup"]
        } else {
            &["cleanup", "recovery"]
        };
        let mut failure = None;
        for phase in phases {
            let call = progress.take().unwrap().into_function_call().unwrap();
            assert_eq!(call.args.arg(0).unwrap().as_str(), Some(*phase));
            let suspended = call.resume_pending(PrintWriter::Stdout).unwrap();
            let bytes = dump("cancellation-export.py", None, &[], SessionRef::Suspended(&suspended)).unwrap();
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("suspended")
            };
            let (disposed, continuation) = if restoring {
                (suspended, *copy)
            } else {
                (*copy, suspended)
            };
            let mut disposed = disposed.into_repl();
            let trace = if *phase == "cleanup" { "[]" } else { "['caught']" };
            disposed
                .feed_run(
                    &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
            assert_eq!(
                disposed.heap_entry_count(),
                baseline,
                "{mode}/{phase}: disposal before teardown"
            );
            let pending = continuation.into_resolve_futures().unwrap();
            let id = pending.pending_call_ids()[0];
            #[cfg(feature = "cancellation-test-hooks")]
            if mode.starts_with("delivery-") || *phase == "recovery" {
                cancellation_test_hooks::configure(if mode == "later" { "" } else { mode });
            }
            match pending.resume_native(
                vec![(id, ExtFunctionResult::Return(MontyObject::none()))],
                Some(if *phase == "cleanup" { "FIRST" } else { "REPEAT" }.into()),
                PrintWriter::Stdout,
            ) {
                Ok(next) => progress = Some(next),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        let mut repl = if let Some(failure) = failure {
            assert!(
                mode.contains("internal") || mode.contains("uncatchable") || mode == "terminal",
                "{mode}: {}",
                failure.error
            );
            let message = failure.error.to_string();
            let marker = if mode.contains("internal") {
                "REPAIR10_INTERNAL"
            } else if mode.contains("uncatchable") {
                "REPAIR10_UNCATCHABLE"
            } else {
                "REPAIR10_EXPORT_TERMINAL"
            };
            assert!(message.contains(marker), "{message}");
            assert!(!message.contains("asyncio.CancelledError: FIRST"));
            failure.repl
        } else {
            assert!(
                matches!(mode, "uncaught" | "later" | "depth"),
                "fatal must not Complete: {mode}"
            );
            let (repl, value) = progress.unwrap().into_complete().unwrap();
            let fields = value.as_ref().pairs().unwrap();
            let field = |name| fields.iter().find(|(key, _)| key.as_str() == Some(name)).unwrap().1;
            assert_eq!(field("status").as_str(), Some("cancelled"));
            assert_eq!(field("reason").as_str(), Some("FIRST"));
            assert_eq!(
                field("value_export_error").as_str(),
                if mode == "depth" {
                    Some("export-depth-limit")
                } else {
                    None
                }
            );
            if mode != "depth" {
                assert_eq!(
                    field("error").as_str().unwrap().lines().last(),
                    Some(if mode == "uncaught" {
                        "asyncio.CancelledError: FIRST"
                    } else {
                        "TypeError: LATER"
                    })
                );
            }
            drop(value);
            repl
        };
        #[cfg(feature = "cancellation-test-hooks")]
        if matches!(mode, "depth" | "terminal") {
            let stats = cancellation_test_hooks::export_stats();
            assert!(stats.visits > 1 && stats.peak_pins > 0 && stats.dropped, "{stats:?}");
            assert_eq!(stats.peak_pins, stats.retired_pins);
        }
        #[cfg(feature = "cancellation-test-hooks")]
        cancellation_test_hooks::configure("");
        let trace = if mode.starts_with("delivery-") {
            "[]"
        } else {
            "['caught']"
        };
        repl.feed_run(
            &format!("assert TRACE == {trace}\nTRACE = []\npulse = []\npulse = None"),
            vec![],
            PrintWriter::Stdout,
        )
        .unwrap();
        assert_eq!(repl.heap_entry_count(), baseline, "{mode}: terminal before teardown");
    }
}

/// Check delivery from both a protected exit and a suspended exception selector.
#[test]
fn interrupted_error_chaining_semantics_and_snapshots() {
    let cause = |kind, msg| link("cause", kind, msg, false);
    let context = |kind, msg| link("context", kind, Some(msg), false);
    let root = |kind, msg, links| diagnostic(kind, Some(msg), false, links, false);
    let explicit = root("RuntimeError", "ROOT", vec![cause("ValueError", Some("CAUSE"))]);
    let cases = [
        ("unchained", root("TypeError", "ROOT", vec![])),
        ("cause_and_context", explicit.clone()),
        ("selector", explicit),
        ("from_none", root("RuntimeError", "ROOT", vec![])),
        ("handled_history", root("ValueError", "ROOT", vec![])),
        (
            "cleanup_context",
            root("RuntimeError", "CLEANUP", vec![context("ValueError", "BODY")]),
        ),
        (
            "mixed_depth_exact",
            root(
                "RuntimeError",
                "ROOT",
                vec![
                    cause("LookupError", Some("E1")),
                    context("TypeError", "E2"),
                    cause("ValueError", Some("E3")),
                    context("KeyError", "E4"),
                ],
            ),
        ),
        (
            "null_and_empty",
            diagnostic(
                "RuntimeError",
                None,
                false,
                vec![cause("ValueError", Some("")), cause("KeyError", None)],
                false,
            ),
        ),
        (
            "cyclic_args",
            diagnostic(
                "TypeError",
                None,
                false,
                vec![cause("ValueError", Some("MID")), cause("KeyError", None)],
                false,
            ),
        ),
    ];
    for (name, expected) in cases {
        check_chain(name, expected);
    }
}

#[test]
fn interrupted_error_chaining_bounds_cycles_and_utf8_budget() {
    check_chain(
        "depth_limit",
        diagnostic(
            "OSError",
            Some("ROOT"),
            false,
            vec![
                link("cause", "RuntimeError", Some("L1"), false),
                link("cause", "ValueError", Some("L2"), false),
                link("cause", "TypeError", Some("L3"), false),
                link("cause", "LookupError", Some("L4"), false),
            ],
            true,
        ),
    );
    check_chain(
        "self_cycle",
        diagnostic("ValueError", Some("SELF"), false, vec![], true),
    );
    check_chain(
        "two_cycle",
        diagnostic(
            "ValueError",
            Some("A"),
            false,
            vec![link("cause", "TypeError", Some("B"), false)],
            true,
        ),
    );
    // The second link leaves one byte free, too little for the third link's first character.
    check_chain(
        "utf8_budget",
        diagnostic(
            "RuntimeError",
            Some(&"R".repeat(4096)),
            true,
            vec![
                link("cause", "ValueError", Some(&"A".repeat(3000)), false),
                link("cause", "KeyError", Some(&format!("B{}", "é".repeat(547))), true),
                link("cause", "LookupError", Some(""), true),
            ],
            false,
        ),
    );
}

/// Compare the entire terminal result, including omission of both chain fields on unchained errors.
fn check_chain(name: &str, expected: MontyObject) {
    let (entry, first) = if name == "selector" {
        ("asyncio.run(active_selector_chain())".to_owned(), "selector")
    } else {
        (format!("asyncio.run(trigger_chain('{name}'))"), "cleanup")
    };
    let outcome = MontyObject::dict([
        (MontyObject::string("status"), MontyObject::string("cancelled")),
        (MontyObject::string("reason"), MontyObject::string("FIRST")),
        (MontyObject::string("value"), MontyObject::string("recovered")),
        (MontyObject::string("error"), MontyObject::none()),
        (MontyObject::string("interrupted_error"), expected),
        (MontyObject::string("value_export_error"), MontyObject::none()),
    ]);
    let mut repl = new_repl();
    repl.feed_run(
        include_str!("../fixtures/concurrency/native_cleanup/interrupted_chain.py"),
        vec![("exchange".into(), MontyObject::function("exchange", None))],
        PrintWriter::Disabled,
    )
    .unwrap();
    let baseline = repl.heap_entry_count();
    for restore in [false, true] {
        let mut progress = repl.feed_start(&entry, vec![], PrintWriter::Disabled).unwrap();
        for phase in [first, "recovery"] {
            let call = progress.into_function_call().unwrap();
            assert_eq!(call.args.arg(0).unwrap().as_str(), Some(phase), "{name}");
            progress = call.resume_pending(PrintWriter::Disabled).unwrap();
            if phase == first {
                // The selector is interruptible. Protected cleanup still needs its reply.
                progress = progress
                    .into_resolve_futures()
                    .unwrap()
                    .resume_native(vec![], Some("FIRST".into()), PrintWriter::Disabled)
                    .unwrap();
                if first == "selector" {
                    continue;
                }
            }
            if restore {
                progress = restore_after_disposal(
                    progress,
                    "chain.py",
                    baseline,
                    "TRACE = []\npulse = []\npulse = None",
                    format!("{name}/{phase}"),
                );
            }
            let pending = progress.into_resolve_futures().unwrap();
            let id = pending.pending_call_ids()[0];
            progress = pending
                .resume_native(
                    vec![(id, ExtFunctionResult::Return(MontyObject::none()))],
                    Some("REPEAT".into()),
                    PrintWriter::Disabled,
                )
                .unwrap();
        }
        let (completed, result) = progress.into_complete().unwrap();
        assert_eq!(result, outcome, "{name}, restore={restore}");
        repl = completed;
        repl.feed_run(
            "assert TRACE == [['caught', 'FIRST']]\nTRACE = []\npulse = []\npulse = None",
            vec![],
            PrintWriter::Disabled,
        )
        .unwrap();
        assert_eq!(repl.heap_entry_count(), baseline, "{name}, restore={restore}");
    }
}

fn diagnostic(
    kind: &str,
    message: Option<&str>,
    clipped: bool,
    links: Vec<MontyObject>,
    truncated: bool,
) -> MontyObject {
    let mut fields = vec![
        (MontyObject::string("type"), MontyObject::string(kind)),
        (
            MontyObject::string("message"),
            message.map_or_else(MontyObject::none, MontyObject::string),
        ),
        (MontyObject::string("message_truncated"), MontyObject::bool(clipped)),
        (
            MontyObject::string("representation"),
            MontyObject::string("metadata-only"),
        ),
    ];
    if !links.is_empty() || truncated {
        fields.push((MontyObject::string("chain"), MontyObject::list(links)));
        fields.push((MontyObject::string("chain_truncated"), MontyObject::bool(truncated)));
    }
    MontyObject::dict(fields)
}

fn link(relation: &str, kind: &str, message: Option<&str>, clipped: bool) -> MontyObject {
    MontyObject::dict([
        (MontyObject::string("relation"), MontyObject::string(relation)),
        (MontyObject::string("type"), MontyObject::string(kind)),
        (
            MontyObject::string("message"),
            message.map_or_else(MontyObject::none, MontyObject::string),
        ),
        (MontyObject::string("message_truncated"), MontyObject::bool(clipped)),
    ])
}
