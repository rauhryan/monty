//! Generator scopes, async context managers and structured cleanup ownership.

use monty::{Dump, ReplProgress, Session, SessionRef, dump};
use monty_types::{ExtFunctionResult, MontyObject, PrintWriter};

use super::support::{checked_run, new_repl};

/// Count the actual scope-library task/frame graph before teardown, including a
/// host cut inside an executing child (activation pin) and dormant phase cuts.
#[test]
fn scope_releases_active_and_parked_children_on_abandonment() {
    let library = include_str!("../fixtures/concurrency/generator_scopes/library.py");
    let helpers = include_str!("../fixtures/concurrency/generator_scopes/ownership.py");
    let stages = [
        ("body-wait", "park_children()\nhost()"),
        (
            "queued-acquire",
            "step()\nstep()\nstep()\nstep('T1')\nsettle('T1', token)\nhost()",
        ),
        ("queued-value", "park_children()\nsettle('T1', token)\nhost()"),
        ("queued-error", "park_children()\nsettle('T1', token, 'error')\nhost()"),
        (
            "queued-join",
            "park_children()\nsettle('T1', 'failed', 'error')\nfinish_child('T1')\nassert state['tasks']['T0']['resume'][1] is state['tasks']['T1']['result']\nhost()",
        ),
        ("drain", "park_children()\ncancel()\nstep()\nhost()"),
        (
            "child-cleanup",
            "park_children()\ncancel()\nstep()\nstep('T1')\nstep('T1')\nassert state['tasks']['T1']['deferred'][0][1] is token\nhost()",
        ),
        (
            "parent-cleanup",
            "park_children()\ncancel()\nstep()\nfinish_child('T1')\nfinish_child('T2')\nstep()\nhost()",
        ),
        ("active-child", "step()\nstep()\nstep()\nstep('T1')"),
    ];
    for (stage, cut) in stages {
        let mut repl = new_repl();
        let library = if stage == "active-child" {
            library.replace(
                "    hold = yield",
                "    global saved_events\n    saved_events = state['events'][:]\n    scope_probe()\n    hold = yield",
            )
        } else {
            library.to_owned()
        };
        repl.feed_run(
            &format!("{library}\n{helpers}\ntoken = []\nsaved_events = None\nstate = None"),
            vec![
                ("host".to_owned(), MontyObject::function("host", None)),
                ("scope_probe".to_owned(), MontyObject::function("scope_probe", None)),
            ],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let progress = repl
            .feed_start(
                &format!(
                    "state = new_driver('normal')\n{}",
                    cut.replace("host()", "saved_events = state['events'][:]\nhost()")
                ),
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
        assert!(matches!(progress, ReplProgress::FunctionCall(_)), "{stage}");
        let bytes = dump("generator.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("{stage}: suspended aggregate required")
        };
        let mut measurements = Vec::new();
        for (kind, progress) in [("original", progress), ("restored", *restored)] {
            // into_repl abandons suspended VM owners without executing guest code;
            // retain the heap to measure collection rather than just process exit.
            let mut abandoned = progress.into_function_call().unwrap().into_repl();
            abandoned
                .feed_run(
                    "assert state['events'] == saved_events\nsaved_events = None\nstate = None\nassert saved_events is None and state is None",
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
            let first = abandoned.heap_entry_count();
            // Collection is allocation-triggered, not forced by an allocation-
            // free feed. Tick the existing collector after releasing all roots.
            abandoned
                .feed_run("pulse = []\npulse = None", vec![], PrintWriter::Stdout)
                .unwrap();
            measurements.push((kind, first, abandoned.heap_entry_count()));
        }
        for (kind, first, final_count) in measurements {
            assert_eq!(final_count, baseline, "{stage}/{kind}: first={first}, before teardown");
        }
    }
}

/// Inspect live handle/result owners as well as final reclamation. Queued owned
/// values/errors must retire on cancellation; rejected duplicate replies cannot
/// replace them. Event history is deliberately cleared for lifetime measurement.
#[test]
fn scope_releases_queued_values_and_retains_delivered_results() {
    let library = include_str!("../fixtures/concurrency/generator_scopes/library.py");
    let helpers = include_str!("../fixtures/concurrency/generator_scopes/ownership.py");
    let output = checked_run(&format!(
        "{library}\n{helpers}\n{}",
        r"
token = []
state = new_driver('normal')
park_children()
assert state['tasks']['T1']['deferred'][0][1] is token
settle('T1', token)
command(state, {'run':'R7', 'kind':'settle', 'task':'T1', 'boundary':'wrong', 'outcome':'error', 'value':token})
assert state['tasks']['T1']['resume'][1] is token
cancel()
step()
step('T1')
step('T1')
assert state['tasks']['T1']['deferred'][0][1] is token
wait = state['tasks']['T1']['wait']
cancel()
assert state['tasks']['T1']['wait'] is wait
settle('T1')
step('T1')
finish_child('T2')
step()
settle('T0')
step()
assert state['tasks']['T0']['result']['kind'] == 'cancelled'
state = wait = None
None
"
    ));
    assert_eq!(output.counts["token"], 1, "only the global handle survives");
    // The same aggregate with successful results must retain an intentional alias
    // until the task table and event history are both released.
    let result_program = format!(
        "{library}\n{helpers}\n{}",
        r"
token = []
state = new_driver('normal')
park_children()
settle('T1', token)
finish_child('T1')
assert state['tasks']['T0']['resume'][1] is state['tasks']['T1']['result']
step()
settle('T2', token)
finish_child('T2')
step()
step()
settle('T0')
step()
retained = state['tasks']['T0']['result']['value'][0]
assert retained['value'] is token
state = None
None
"
    );
    let output = checked_run(&result_program);
    assert_eq!(output.counts["token"], 2, "global plus intentionally retained result");
    let output = checked_run(&format!("{result_program}\nretained = None\nNone"));
    assert_eq!(
        output.counts["token"], 1,
        "last retained result released before teardown"
    );
    let output = checked_run(&format!(
        "{library}\n{helpers}\n{}",
        r"
token = []
state = new_driver('normal')
park_children()
settle('T1', token, 'error')
cancel()
state = None
None
"
    ));
    assert_eq!(output.counts["token"], 1, "queued error and cyclic frames released");
}

/// Check ownership with a local echo, then suspend at every exchange with the
/// same guest assertions for effect order, exception identity and exit paths.
fn check_async_context(source: &str, expected_calls: usize) -> monty::RefCountOutput {
    let output = checked_run(&format!("async def exchange(label):\n    return label\n{source}"));
    let mut progress = new_repl()
        .feed_start(
            source,
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Disabled,
        )
        .unwrap();
    for _ in 0..expected_calls {
        let call = progress.into_function_call().unwrap();
        let reply = MontyObject::string(call.args.arg(0).unwrap().as_str().unwrap());
        let id = call.call_id;
        progress = call
            .resume_pending(PrintWriter::Disabled)
            .unwrap()
            .into_resolve_futures()
            .unwrap()
            .resume(vec![(id, ExtFunctionResult::Return(reply))], PrintWriter::Disabled)
            .unwrap();
    }
    progress.into_complete().unwrap();
    output
}

/// A pending return or body exception survives a failing audit and a final release.
#[test]
fn async_context_normal_error_return_and_suppression() {
    let library = include_str!("../fixtures/concurrency/async_contexts/guest.py");
    let source = format!(
        "{library}\n{}",
        r"
import asyncio
token = []
token.append(token)

async def effect(payload):
    assert payload == requests.pop(0)
    assert await exchange(payload[0]) == payload[0]
    if payload[0] == 'audit-release':
        raise ValueError('cleanup-failed')
    if payload[0] == 'use' and mode == 'catch':
        raise ValueError('cancel')
    if payload[0] in ('acquire', 'use'):
        return token

for mode in ['normal', 'return', 'error', 'suppress', 'catch']:
    events = []
    failures = []
    requests = [['scope-enter', 50], ['acquire']]
    if mode in ('normal', 'catch'):
        requests.append(['use', token])
    requests.extend([['audit-release', token], ['release', token]])
    work = cart(events, failures, mode)
    assert events == []
    try:
        result = asyncio.run(work)
        assert mode != 'error'
        if mode == 'suppress':
            assert result == 'suppressed'
        elif mode == 'catch':
            assert result == 'caught'
        else:
            assert result is token
    except ValueError as error:
        assert mode == 'error' and str(error) == 'body-failed'
    assert requests == []
    assert failures == ['cleanup-failed']
    cause = 'body-failed' if mode in ('error', 'suppress') else None
    assert events == [['enter', 50], ['exit', cause]]
    work = result = events = failures = None
cart = Timebox = effect = None
None
"
    );
    // Each mode enters, acquires, audits and releases. Two also use the handle.
    let output = check_async_context(&source, 5 * 4 + 2);
    assert_eq!(output.counts["token"], 2, "one global and one self edge");
}

/// Original/restored context and continuation cycles are released before teardown.
#[test]
fn generator_scope_original_restored_disposal() {
    let setup = r"
events = []
token = None
g = None
checkpoint = None
cut_at = None

def pause(where):
    if cut_at == where:
        global checkpoint
        checkpoint = events[:]
        host()
    return (yield token)

class C:
    def __init__(self, value):
        self.value = value
    def enter(self):
        yield from pause('entry')
        return self
    def exit(self, error):
        if error is not None:
            assert error.args[0] is token
        events.append('exit')
        yield from pause('exit')
        events.append('finished')

def work(mode):
    scope = yield from C(token).enter()
    failure = None
    try:
        assert scope.value is token
        if mode == 'return':
            return token
        yield from pause('body')
    except ValueError as error:
        failure = error
        raise
    finally:
        yield from scope.exit(failure)
";
    for (stage, cut) in [
        ("new", "g = work('return')"),
        ("entry", "g = work('return')\nassert next(g) is token"),
        ("body", "g = work('body')\nnext(g)\nassert g.send(None) is token"),
        ("return", "g = work('return')\nnext(g)\nassert g.send(None) is token"),
        (
            "error",
            "g = work('body')\nnext(g)\ng.send(None)\nassert g.throw(ValueError(token)) is token",
        ),
        ("active-entry", "cut_at = 'entry'\ng = work('body')\nnext(g)"),
        (
            "active-exit",
            "cut_at = 'exit'\ng = work('body')\nnext(g)\ng.send(None)\ng.throw(ValueError(token))",
        ),
    ] {
        let mut repl = new_repl();
        repl.feed_run(
            setup,
            vec![("host".to_owned(), MontyObject::function("host", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let end = if stage.starts_with("active-") {
            ""
        } else {
            "\ncheckpoint = events[:]\nhost()"
        };
        let source = format!("token = []\ntoken.append(token)\n{cut}{end}");
        let progress = repl.feed_start(&source, vec![], PrintWriter::Stdout).unwrap();
        assert!(matches!(progress, ReplProgress::FunctionCall(_)), "{stage}");
        let bytes = dump("host.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("suspended")
        };
        for (kind, progress) in [("original", progress), ("restored", *restored)] {
            let mut repl = progress.into_function_call().unwrap().into_repl();
            repl.feed_run("assert events == checkpoint\ng = token = checkpoint = cut_at = None\nevents = []\npulse = []\npulse = None", vec![], PrintWriter::Stdout).unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{stage}/{kind}: before teardown");
        }
    }
}

/// Ordinary coroutine results keep gather argument order.
#[test]
fn native_async_scheduler_still_works() {
    checked_run(
        r"
import asyncio
async def leaf(value):
    return value
async def main():
    return await asyncio.gather(leaf(1), leaf(2))
assert asyncio.run(main()) == [1, 2]
None
",
    );
}

/// Normal fallthrough, loop exits, nested managers and protected target binding.
#[test]
fn async_context_nonlocal_and_binding_paths() {
    let source = r"
import asyncio
events = []
class C:
    def __init__(self, label):
        self.label = label
    async def __aenter__(self):
        return [1, 2]
    async def __aexit__(self, typ, value, tb):
        assert tb is None
        if self.label == 'unpack':
            assert typ is ValueError and isinstance(value, ValueError)
        else:
            assert typ is None and value is None
        events.append(self.label)
        assert await exchange(self.label) == self.label
        return False
async def work(mode):
    for i in [1, 2]:
        async with C('a') as (x, y), C('b'):
            assert x == 1 and y == 2
            if mode == 'continue':
                continue
            if mode == 'break':
                break
    return 'done'
for mode in ['normal', 'continue', 'break']:
    events = []
    assert asyncio.run(work(mode)) == 'done'
    assert events == (['b', 'a'] if mode == 'break' else ['b', 'a', 'b', 'a'])
async def bad_target():
    async with C('unpack') as (a, b, c):
        assert False
try:
    asyncio.run(bad_target())
    assert False
except ValueError:
    pass
assert events[-1] == 'unpack'
None
";
    // Normal and continue exit both contexts twice, break once, then unpack fails.
    check_async_context(source, 4 + 4 + 2 + 1);
}

/// Combined scopes own pending completions, deferred handles and cyclic task frames.
#[test]
fn abandoned_scope_releases_pending_exits_and_deferred_handles() {
    let library = include_str!("../fixtures/concurrency/structured_cleanup/library.py");
    let driver = include_str!("../fixtures/concurrency/structured_cleanup/driver.py");
    let helpers = include_str!("../fixtures/concurrency/structured_cleanup/ownership.py");
    for (stage, cut) in [
        ("new", "host()"),
        ("body", "park_children()\nhost()"),
        (
            "queued-acquire",
            "step()\nstep()\nstep()\nstep('T1')\nsettle('T1', token)\nhost()",
        ),
        ("queued-value", "park_children()\nsettle('T1', token)\nhost()"),
        ("queued-error", "park_children()\nsettle('T1', token, 'error')\nhost()"),
        (
            "cancel-overwrite",
            "park_children()\nsettle('T1', token)\ncancel()\nhost()",
        ),
        ("child-drain", "park_children()\ncancel()\nstep()\nstep('T1')\nhost()"),
        (
            "child-cleanup",
            "park_children()\ncancel()\nstep()\nstep('T1')\nstep('T1')\nhost()",
        ),
        (
            "queued-cleanup",
            "park_children()\ncancel()\nstep()\nstep('T1')\nstep('T1')\nsettle('T1', token)\ncancel('repeat')\nhost()",
        ),
        (
            "parent-cleanup",
            "park_children()\ncancel()\nstep()\nfinish_child('T1')\nfinish_child('T2')\nstep()\nhost()",
        ),
        (
            "pending-return",
            "state = new_driver('early')\nstep()\nstep()\nstep()\nhost()",
        ),
        (
            "pending-error",
            "state = new_driver('error')\npark_children()\nsettle(value=token, outcome='error')\nstep()\nhost()",
        ),
        (
            "queued-join",
            "park_children()\nsettle('T1', token)\nfinish_child('T1')\nhost()",
        ),
        (
            "pending-result-alias",
            "park_children()\nsettle('T1', token)\nfinish_child('T1')\nsettle('T2', token)\nfinish_child('T2')\nstep()\nstep()\nhost()",
        ),
        (
            "nested-exit",
            "state = new_driver('nested')\nstep()\nsettle(value=token)\nstep()\nstep()\nhost()",
        ),
        ("active-child", "step()\nstep()\nstep()\nstep('T1')"),
    ] {
        let mut repl = new_repl();
        let library = if stage == "active-child" {
            library.replace(
                "    hold = yield from tg.operation",
                "    global saved_events\n    saved_events = state['events'][:]\n    host()\n    hold = yield from tg.operation",
            )
        } else {
            library.to_owned()
        };
        let setup = format!("{library}\n{driver}\n{helpers}\nstate = token = saved_events = None");
        repl.feed_run(
            &setup,
            vec![("host".to_owned(), MontyObject::function("host", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let checkpoint = if stage == "active-child" {
            ""
        } else {
            "\nsaved_events = state['events'][:]"
        };
        let source = format!(
            "token = []\ntoken.append(token)\nstate = new_driver('normal')\n{}",
            cut.replace("host()", &format!("{checkpoint}\nhost()"))
        );
        let progress = repl.feed_start(&source, vec![], PrintWriter::Stdout).unwrap();
        assert!(matches!(progress, ReplProgress::FunctionCall(_)), "{stage}");
        let bytes = dump("host.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("suspended")
        };
        for (kind, progress) in [("original", progress), ("restored", *restored)] {
            let mut repl = progress.into_function_call().unwrap().into_repl();
            repl.feed_run(
                "assert state['events'] == saved_events\nstate = token = saved_events = None\npulse = []\npulse = None",
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{stage}/{kind}: before teardown");
        }
    }
}

/// Cancellation drops a queued acquisition owner while keeping live deferred handles.
#[test]
fn cancellation_releases_queued_acquisition_before_cleanup() {
    let library = include_str!("../fixtures/concurrency/structured_cleanup/library.py");
    let driver = include_str!("../fixtures/concurrency/structured_cleanup/driver.py");
    let helpers = include_str!("../fixtures/concurrency/structured_cleanup/ownership.py");
    let output = checked_run(&format!(
        "{library}\n{driver}\n{helpers}\n{}",
        r"
token = []
state = new_driver('normal')
park_children()
settle('T1', token)
cancel()
step()
step('T1')
step('T1')
wait = state['tasks']['T1']['wait']
assert wait['phase'] == 'resource-cleanup'
assert wait['payload'][1] is token
settle('T1', token)
cancel('repeat')
assert state['tasks']['T1']['resume'][1] is token
step('T1')
settle('T1')
step('T1')
finish_child('T2')
step()
settle()
step()
assert state['tasks']['T0']['result']['kind'] == 'cancelled'
state = wait = None
None
"
    ));
    assert_eq!(output.counts["token"], 1, "only the global token remains");
}

/// Release protected nested-exit graphs while globals and heap remain live.
#[test]
fn abandoned_nested_exits_release_pending_cancellation() {
    let library = include_str!("../fixtures/concurrency/structured_cleanup/library.py").replace(
        "inner.defer('inner-arbitrary', 'I')",
        "inner.defer('inner-arbitrary', token)",
    );
    let driver = include_str!("../fixtures/concurrency/structured_cleanup/driver.py");
    let helpers = include_str!("../fixtures/concurrency/structured_cleanup/ownership.py");
    for (stage, cut) in [
        ("inner-drain", "cancel('LATE-INNER')"),
        ("inner-cleanup", "cancel('LATE-INNER')\nstep()"),
        (
            "queued-inner-value",
            "step()\nsettle(value=token)\ncancel('LATE-INNER')\nassert state['tasks']['T0']['cancel_pending']\nassert state['tasks']['T0']['resume'][1] is token",
        ),
        (
            "queued-inner-error",
            "step()\nsettle(value=token, outcome='error')\ncancel('LATE-INNER')\nassert state['tasks']['T0']['resume'][1] is token",
        ),
        (
            "queued-body-cancel",
            "step()\nsettle(value=token)\ncancel('LATE-INNER')\nstep()\nassert state['tasks']['T0']['resume'] == ['error', 'LATE-INNER']\nassert not state['tasks']['T0']['cancel_pending']\nassert state['scopes']['S1']['phase'] == 'exited'",
        ),
        (
            "outer-drain",
            "step()\nsettle(value=token)\ncancel('LATE-INNER')\nstep()\nstep()",
        ),
        (
            "outer-cleanup",
            "step()\nsettle(value=token)\ncancel('LATE-INNER')\nstep()\nstep()\nstep()",
        ),
        (
            "queued-outer-reply",
            "step()\nsettle(value=token)\ncancel('LATE-INNER')\nstep()\nstep()\nstep()\nsettle(value=token)\ncancel('repeat')",
        ),
    ] {
        let mut repl = new_repl();
        repl.feed_run(
            &format!("{library}\n{driver}\n{helpers}\nstate = token = saved_events = None"),
            vec![("host".to_owned(), MontyObject::function("host", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let source = format!(
            "token = []\ntoken.append(token)\nstate = new_driver('nested')\nstep()\nsettle(value=token)\nstep()\nassert state['scopes']['S1']['deferred'][0][1] is token\n{cut}\nsaved_events = state['events'][:]\nhost()"
        );
        let progress = repl.feed_start(&source, vec![], PrintWriter::Stdout).unwrap();
        let bytes = dump("host.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("suspended")
        };
        for (kind, progress) in [("original", progress), ("restored", *restored)] {
            let mut repl = progress.into_function_call().unwrap().into_repl();
            repl.feed_run(
                "assert state['events'] == saved_events\nif state['scopes']['S1']['phase'] != 'exited':\n    assert state['scopes']['S1']['deferred'][0][1] is token\n    if state['tasks']['T0']['wait'] is None and state['tasks']['T0']['phase'] == 'resource-cleanup':\n        assert state['tasks']['T0']['resume'][1] is token\n        assert state['tasks']['T0']['cancel_pending']\nstate = token = saved_events = None\npulse = []\npulse = None",
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{stage}/{kind}: before teardown");
        }
    }
}

/// Accepted cleanup aliases survive deferred cancellation and return to one owner.
#[test]
fn nested_cleanup_keeps_aliases_until_cancellation_dispatch() {
    let library = include_str!("../fixtures/concurrency/structured_cleanup/library.py").replace(
        "inner.defer('inner-arbitrary', 'I')",
        "inner.defer('inner-arbitrary', token)",
    );
    let driver = include_str!("../fixtures/concurrency/structured_cleanup/driver.py");
    let helpers = include_str!("../fixtures/concurrency/structured_cleanup/ownership.py");
    let output = checked_run(&format!(
        "{library}\n{driver}\n{helpers}\n{}",
        r"
token = []
state = new_driver('nested')
step()
settle(value=token)
step()
step()
assert state['tasks']['T0']['wait']['payload'][1] is token
settle(value=token)
cancel('LATE-INNER')
assert state['tasks']['T0']['cancel_pending']
assert state['tasks']['T0']['resume'][1] is token
cancel('repeat')
assert state['tasks']['T0']['resume'][1] is token
step()
assert state['scopes']['S1']['cursor'] == 0
assert state['scopes']['S1']['failures'] == []
assert state['tasks']['T0']['resume'] == ['error', 'LATE-INNER']
step()
step()
assert state['tasks']['T0']['wait']['payload'] == ['parent-arbitrary', 'P']
settle()
step()
assert state['tasks']['T0']['result'] == {'kind': 'cancelled', 'value': None, 'cause': 'LATE-INNER', 'cancel': 'LATE-INNER', 'failures': [], 'children': []}
state = None
None
"
    ));
    assert_eq!(output.counts["token"], 1, "only the global token remains");
}

/// New contexts and rejected input owners release on original/restored abandonment.
#[test]
fn abandoned_scope_releases_context_and_rejected_inputs() {
    let library = include_str!("../fixtures/concurrency/structured_cleanup/library.py");
    let driver = include_str!("../fixtures/concurrency/structured_cleanup/driver.py");
    let helpers = include_str!("../fixtures/concurrency/structured_cleanup/ownership.py");
    let fixture = include_str!("../fixtures/concurrency/structured_cleanup/retained_ownership.py");
    for (stage, cut) in [
        ("new-scope", "enter_fresh_scope()"),
        ("queued-rejection", "enter_fresh_scope()\nhost()"),
        ("host-rejected-repeat", "enter_fresh_scope()\nreject_spawn()\nhost()"),
        ("fresh-body", "enter_fresh_scope()\nreject_spawn()\nstep()\nhost()"),
        ("fresh-drain", "enter_fresh_scope()\nstep()\nsettle()\nstep()\nhost()"),
        (
            "fresh-cleanup",
            "enter_fresh_scope()\nstep()\nsettle()\nstep()\nstep()\nhost()",
        ),
        (
            "fresh-queued-reply",
            "enter_fresh_scope()\nstep()\nsettle()\nstep()\nstep()\nsettle(value=token)\ncancel('REPEAT-CLEANUP')\nhost()",
        ),
        (
            "outer-cleanup",
            "enter_fresh_scope()\nstep()\nsettle()\nstep()\nstep()\nsettle(value=token)\nstep()\nstep()\nhost()",
        ),
    ] {
        let mut repl = new_repl();
        repl.feed_run(
            &format!("{library}\n{driver}\n{helpers}\n{fixture}\nstate = token = saved_events = stage = None"),
            vec![("host".to_owned(), MontyObject::function("host", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let source = format!(
            "token = []\ntoken.append(token)\nstate = new_driver('normal')\nstage = '{stage}'\n{}",
            cut.replace("host()", "saved_events = state['events'][:]\nhost()")
        );
        let progress = repl.feed_start(&source, vec![], PrintWriter::Stdout).unwrap();
        let bytes = dump("host.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("suspended")
        };
        for (kind, progress) in [("original", progress), ("restored", *restored)] {
            let mut repl = progress.into_function_call().unwrap().into_repl();
            repl.feed_run(
                "assert state['events'] == saved_events\nassert state['next_task'] == 1\nassert len(state['tasks']) == 1\nif state['scopes']['S2']['phase'] != 'exited':\n    assert state['scopes']['S2']['deferred'][0][1] is token\nassert state['scopes']['S0']['deferred'][0][1] is token\nstate = token = saved_events = stage = None\npulse = []\npulse = None",
                vec![], PrintWriter::Stdout,
            ).unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{stage}/{kind}: before teardown");
        }
    }
}

/// Rejection releases label/mode inputs while deferred handles survive real cleanup.
#[test]
fn rejected_spawn_releases_inputs_and_keeps_deferred_handles() {
    let library = include_str!("../fixtures/concurrency/structured_cleanup/library.py");
    let driver = include_str!("../fixtures/concurrency/structured_cleanup/driver.py");
    let helpers = include_str!("../fixtures/concurrency/structured_cleanup/ownership.py");
    let fixture = include_str!("../fixtures/concurrency/structured_cleanup/retained_ownership.py");
    let output = checked_run(&format!(
        "{library}\n{driver}\n{helpers}\n{fixture}\n{}",
        r"
stage = None
token = []
state = new_driver('normal')
enter_fresh_scope()
reject_spawn()
step()
settle()
step()
step()
assert state['tasks']['T0']['wait']['payload'][1] is token
settle(value=token)
cancel('REPEAT-CLEANUP')
assert state['tasks']['T0']['resume'][1] is token
step()
step()
assert state['tasks']['T0']['wait']['payload'][1] is token
settle(value=token)
step()
assert state['tasks']['T0']['result'] == {'kind':'cancelled','value':'returned','cause':'FIRST','cancel':'FIRST','failures':[],'children':[]}
assert state['scopes']['S2']['deferred'] == []
state = None
None
"
    ));
    assert_eq!(output.counts["token"], 1, "only the intentional global owner remains");
}

/// Coordinator census while the heap and globals remain live, including independent restores.
#[test]
fn coordinator_heap_stays_bounded_across_restore_and_abandonment() {
    let source = [
        include_str!("../fixtures/concurrency/coordinator_stress/bindings.py"),
        include_str!("../fixtures/concurrency/coordinator_stress/kernel.py"),
        include_str!("../fixtures/concurrency/coordinator_stress/coordinator.py"),
        include_str!("../fixtures/concurrency/coordinator_stress/stress_workload.py"),
        include_str!("../fixtures/concurrency/coordinator_stress/ownership.py"),
        "state = None",
    ]
    .join("\n");
    for (stage, prepare) in [
        ("ready", "state = new_driver('success', False)\nturn(state, [], 4)"),
        ("sample", "state = new_driver('success', False)\npump(state, [])"),
        (
            "cleanup",
            "state = new_driver('cancel', False)\npump(state, [])\nfor _ in range(20):\n    settle_stress()\ncancel_stress()\nassert any(t['wait'] is not None and t['wait']['payload'][0] == 'audit' for t in state['tasks'].values())",
        ),
    ] {
        let mut repl = new_repl();
        repl.feed_run(
            &source,
            vec![("host".to_owned(), MontyObject::function("host", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        let progress = repl
            .feed_start(&format!("{prepare}\nhost()"), vec![], PrintWriter::Stdout)
            .unwrap();
        let bytes = dump("host.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
        let Session::Suspended(restored) = Dump::load(&bytes).unwrap().state else {
            panic!("suspended")
        };
        for (kind, progress) in [("original", progress), ("restored", *restored)] {
            let mut repl = progress.into_function_call().unwrap().into_repl();
            if stage == "sample" {
                let mut counts = Vec::new();
                for _ in 0..28 {
                    repl.feed_run("settle_stress()", vec![], PrintWriter::Stdout).unwrap();
                    counts.push(repl.heap_entry_count());
                }
                let low = *counts.iter().min().unwrap();
                let high = *counts.iter().max().unwrap();
                assert!(
                    high - low <= 8 && high <= baseline + 160,
                    "{kind} coordinator heap grew from {baseline} entries: {counts:?}"
                );
            }
            repl.feed_run("state = None\npulse = []\npulse = None", vec![], PrintWriter::Stdout)
                .unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{stage}/{kind}: before teardown");
        }
    }
}

/// Verify live ownership of the parent and two gathered child coroutines, including the
/// partially joined cut and repeated lifecycles on the same REPL.
#[test]
fn concurrent_io_live_ownership() {
    let mut repl = new_repl();
    repl.feed_run(
        r"
import asyncio
CLEAN = []
async def operation(label):
    cycle = []
    cycle.append(cycle)
    try:
        return [label, await exchange(label)]
    finally:
        CLEAN.append(label)
async def parent():
    return await asyncio.gather(operation('A'), operation('B'))
",
        vec![("exchange".into(), MontyObject::function("exchange", None))],
        PrintWriter::Stdout,
    )
    .unwrap();
    let baseline = repl.heap_entry_count();
    for iteration in 0..12 {
        let mut progress = repl
            .feed_start("asyncio.run(parent())", vec![], PrintWriter::Stdout)
            .unwrap();
        let mut ids = Vec::new();
        while let ReplProgress::FunctionCall(call) = progress {
            ids.push(call.call_id);
            progress = call.resume_pending(PrintWriter::Stdout).unwrap();
        }
        assert_eq!(ids.len(), 2);
        for cut in 0..2 {
            let bytes = dump("concurrent_io.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
            // Independent restoration and abandonment must release cycles and
            // gather/result records while leaving the original branch usable.
            let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                panic!("suspended")
            };
            let (abandon, active) = if iteration % 2 == 0 {
                (*copy, progress)
            } else {
                (progress, *copy)
            };
            progress = active;
            let mut abandoned = abandon.into_repl();
            abandoned
                .feed_run(
                    if cut == 0 {
                        "assert CLEAN == []"
                    } else {
                        "assert CLEAN == ['B']"
                    },
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
            abandoned
                .feed_run("pulse = []\npulse = None", vec![], PrintWriter::Stdout)
                .unwrap();
            assert_eq!(abandoned.heap_entry_count(), baseline);
            let pending = progress.into_resolve_futures().unwrap();
            assert_eq!(pending.pending_call_ids().len(), 2 - cut);
            progress = pending
                .resume(
                    vec![(
                        ids[1 - cut],
                        ExtFunctionResult::Return(MontyObject::string(if cut == 0 { "beta" } else { "alpha" })),
                    )],
                    PrintWriter::Stdout,
                )
                .unwrap();
        }
        let (mut completed, value) = progress.into_complete().unwrap();
        assert_eq!(
            value,
            MontyObject::list([
                MontyObject::list([MontyObject::string("A"), MontyObject::string("alpha")]),
                MontyObject::list([MontyObject::string("B"), MontyObject::string("beta")]),
            ])
        );
        completed
            .feed_run(
                "assert CLEAN == ['B', 'A']\nCLEAN.clear()\npulse = []\npulse = None",
                vec![],
                PrintWriter::Stdout,
            )
            .unwrap();
        assert_eq!(completed.heap_entry_count(), baseline);
        repl = completed;
    }
}

/// Cancellation/drain roots must disappear while the REPL heap is still live.
#[test]
fn concurrent_io_child_scope_ownership() {
    for fixture in [
        include_str!("../fixtures/concurrency/concurrent_io/children_drain.py"),
        include_str!("../fixtures/concurrency/concurrent_io/children_errors.py"),
        include_str!("../fixtures/concurrency/concurrent_io/children_owner.py"),
        include_str!("../fixtures/concurrency/concurrent_io/children_cancel.py"),
        include_str!("../fixtures/concurrency/concurrent_io/host_cancel.py"),
        include_str!("../fixtures/concurrency/concurrent_io/deferred_cleanup.py"),
        include_str!("../fixtures/concurrency/concurrent_io/gather_host.py"),
        include_str!("../fixtures/concurrency/concurrent_io/gather_first_error.py"),
    ] {
        let mut repl = new_repl();
        repl.feed_run(
            include_str!("../fixtures/concurrency/concurrent_io/scope.py"),
            vec![],
            PrintWriter::Stdout,
        )
        .unwrap();
        let definitions = fixture.replace("asyncio.run(parent())", "").replace(
            "async def operation(label):",
            "async def operation(label):\n    cycle = []\n    cycle.append(cycle)",
        );
        repl.feed_run(
            &definitions,
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
        let baseline = repl.heap_entry_count();
        for _ in 0..12 {
            let mut progress = repl
                .feed_start("asyncio.run(parent())", vec![], PrintWriter::Stdout)
                .unwrap();
            let mut calls = Vec::new();
            let mut first_turn = true;
            loop {
                while let ReplProgress::FunctionCall(call) = progress {
                    calls.push((call.call_id, call.args.arg(0).unwrap().as_str().unwrap().to_owned()));
                    progress = call.resume_pending(PrintWriter::Stdout).unwrap();
                }
                if matches!(progress, ReplProgress::Complete { .. }) {
                    break;
                }
                let bytes = dump("children.py", None, &[], SessionRef::Suspended(&progress)).unwrap();
                let Session::Suspended(copy) = Dump::load(&bytes).unwrap().state else {
                    panic!("suspended")
                };
                let mut abandoned = copy.into_repl();
                abandoned
                    .feed_run("TRACE = []\npulse = []\npulse = None", vec![], PrintWriter::Stdout)
                    .unwrap();
                // A cancellation fixture without TRACE defines it here; account for that empty list.
                assert_eq!(
                    abandoned.heap_entry_count(),
                    baseline + usize::from(!fixture.contains("TRACE = []"))
                );
                let pending = progress.into_resolve_futures().unwrap();
                let ids = pending.pending_call_ids();
                let selected = calls
                    .iter()
                    .find(|(id, label)| {
                        ids.contains(id) && (label == "exit" || label == "cancel" || label == "continue")
                    })
                    .or_else(|| {
                        calls
                            .iter()
                            .find(|(id, label)| ids.contains(id) && label.starts_with("cleanup-"))
                    })
                    .or_else(|| calls.iter().find(|(id, _)| ids.contains(id)))
                    .unwrap()
                    .0;
                progress = pending
                    .resume_native(
                        if first_turn
                            && (fixture.contains("scope.defer")
                                || fixture.contains("['caught', label")
                                || fixture.contains("async def branch():"))
                        {
                            Vec::new()
                        } else {
                            vec![(selected, ExtFunctionResult::Return(MontyObject::string("beta")))]
                        },
                        (fixture.contains("scope.defer")
                            || fixture.contains("['caught', label")
                            || fixture.contains("async def branch():"))
                        .then(|| "FIRST".to_owned()),
                        PrintWriter::Stdout,
                    )
                    .unwrap();
                first_turn = false;
            }
            let (mut completed, _) = progress.into_complete().unwrap();
            completed
                .feed_run(
                    if fixture.contains("TRACE = []") {
                        "TRACE.clear()\npulse = []\npulse = None"
                    } else {
                        "pulse = []\npulse = None"
                    },
                    vec![],
                    PrintWriter::Stdout,
                )
                .unwrap();
            assert_eq!(completed.heap_entry_count(), baseline);
            repl = completed;
        }
    }
}

/// Abandon the child, callback captures and active exceptions at every external wait.
#[test]
fn authored_cleanup_live_ownership() {
    use super::support::{COLLECT, restore_after_disposal};

    let helper = include_str!("../fixtures/concurrency/authored_cleanup/cleanup.py");
    let driver = include_str!("../fixtures/concurrency/authored_cleanup/driver.py")
        .strip_suffix("asyncio.run(main())\n")
        .unwrap()
        .replace("from cleanup import Cleanup", "");
    let mut repl = new_repl();
    repl.feed_run(
        &format!("{helper}\n{driver}"),
        vec![("exchange".into(), MontyObject::function("exchange", None))],
        PrintWriter::Disabled,
    )
    .unwrap();
    let baseline = repl.heap_entry_count();
    for mode in ["success", "failure", "cancel"] {
        for restore in [false, true] {
            let mut turn = repl.feed_start("asyncio.run(main())", vec![], PrintWriter::Disabled);
            for label in [
                "child",
                "inner-success",
                "inner-always",
                "parent-work",
                if mode == "failure" {
                    "outer-failure"
                } else {
                    "outer-success"
                },
                "outer-always",
            ] {
                let call = turn.unwrap().into_function_call().unwrap();
                assert_eq!(call.args.arg(0).unwrap().as_str(), Some(label));
                let mut suspended = call.resume_pending(PrintWriter::Disabled).unwrap();
                if restore {
                    suspended = restore_after_disposal(suspended, "cleanup.py", baseline, COLLECT, label);
                }
                let pending = suspended.into_resolve_futures().unwrap();
                let [id] = *pending.pending_call_ids() else {
                    panic!("expected one pending {label}")
                };
                let cancel = match (mode, label) {
                    ("cancel", "outer-success") => Some("FIRST".to_owned()),
                    ("cancel", "outer-always") => Some("SECOND".to_owned()),
                    _ => None,
                };
                let reply = if label == "child" { mode } else { "ok" };
                turn = pending.resume_native(
                    vec![(id, ExtFunctionResult::Return(MontyObject::string(reply)))],
                    cancel,
                    PrintWriter::Disabled,
                );
            }
            repl = if mode == "failure" {
                let failure = turn.unwrap_err();
                assert_eq!(failure.error.exc_type(), monty_types::ExcType::ValueError);
                assert_eq!(failure.error.message(), Some("body-original"));
                failure.repl
            } else {
                let (repl, value) = turn.unwrap().into_complete().unwrap();
                if mode == "cancel" {
                    let fields = value.as_ref().pairs().unwrap();
                    let field = |name| fields.iter().find(|(key, _)| key.as_str() == Some(name)).unwrap().1;
                    assert_eq!(field("reason").as_str(), Some("FIRST"));
                    assert_eq!(
                        field("error").as_str().unwrap().lines().last(),
                        Some("asyncio.CancelledError: FIRST")
                    );
                } else {
                    assert_eq!(value, MontyObject::string("done"));
                }
                repl
            };
            repl.feed_run(COLLECT, vec![], PrintWriter::Disabled).unwrap();
            assert_eq!(repl.heap_entry_count(), baseline, "{mode}/restore={restore}");
        }
    }
}
