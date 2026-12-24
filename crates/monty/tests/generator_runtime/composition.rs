//! Generator collection, iterable delegation and synchronous context managers.

use std::time::Duration;

use monty::MontyRun;
use monty_types::{CompileOptions, ExcType, PrintWriter, ResourceLimits, ResourceTracker};

use super::support::{check_public_fixture_snapshots, checked_run};

/// Collection, iterable delegation and context managers retain Python exception identity.
#[test]
fn generator_composition_semantics() {
    let output = checked_run(include_str!(
        "../fixtures/concurrency/generator_composition/semantics.py"
    ));
    assert_eq!(output.counts["token"], 1);
}

/// Repeated adapters and nested frozen calls balance recursion admission.
#[test]
fn generator_composition_recursion_balance() {
    checked_run(
        r"
from contextlib import contextmanager
@contextmanager
def manager():
    yield 1
def delegate():
    yield from [1]
for index in range(1200):
    assert list(delegate()) == [1]
    with manager() as value:
        assert value == 1
None
",
    );
}

/// Frozen helpers remain subject to the VM's terminal execution limits.
#[test]
fn generator_composition_execution_limits() {
    for source in [
        "import itertools\nfor x in map(lambda x: x, itertools.count()):\n    pass",
        "for x in reversed(range(10**12)):\n    pass",
        "import itertools\nnext(filter(lambda x: False, itertools.count()))",
        "import itertools\nfor item in zip(itertools.count(), itertools.count(), strict=True):\n    pass",
        "import itertools\nfor item in enumerate(itertools.count()):\n    pass",
        "def values():\n    while True:\n        yield 1\nlist(values())",
        "def values():\n    while True:\n        yield 1\ntuple(values())",
        "import itertools\ndef values():\n    yield from itertools.count()\nfor item in values():\n    pass",
        "from contextlib import contextmanager\n@contextmanager\ndef manager():\n    try:\n        yield\n    finally:\n        while True:\n            pass\nwith manager():\n    pass",
    ] {
        let mut run = MontyRun::new(source.to_owned(), "limits.py", vec![], CompileOptions::default()).unwrap();
        let limits = ResourceLimits::default().max_feed_duration(Duration::from_millis(50));
        let error = run
            .run(vec![], ResourceTracker::new(limits), PrintWriter::Disabled)
            .unwrap_err();
        assert_eq!(error.exc_type(), ExcType::TimeoutError, "{source}");
    }
}

/// A completed manager does not retain the factory closure or its captured values.
#[test]
fn contextmanager_releases_factory_after_enter() {
    let output = checked_run(
        r"
from contextlib import contextmanager
token = []
def factory(captured):
    @contextmanager
    def manager():
        yield captured
    return manager
wrapped = factory(token)
manager = wrapped()
with manager as value:
    assert value is token
wrapped = factory = value = None
None
",
    );
    assert_eq!(output.counts["token"], 1);
}

/// Composition preserves active frames and releases every original/restored owner.
#[test]
fn generator_composition_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!(
        "../fixtures/concurrency/generator_composition/suspension.py"
    ));
}

/// Upstream chaining and annotation helpers coexist with task/generator ownership.
#[test]
fn upstream_exception_chain_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/upstream_merge/suspension.py"));
}

/// A caught exception and the cached task failure keep the same aliases across every restore.
#[test]
fn task_exception_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/upstream_merge/task_exception.py"));
}

/// Cause cycles and rejected raise causes release every owned exception reference.
#[test]
fn upstream_exception_chain_cycles() {
    checked_run(
        r"
for index in range(100):
    error = ValueError('cycle')
    try:
        raise error from error
    except ValueError as caught:
        assert caught.__cause__ is error
    try:
        raise error from 1
    except TypeError:
        pass
    error = None
None
",
    );
}

/// Public exception causes drive contextmanager identity across independent restores.
#[test]
fn contextmanager_cause_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!(
        "../fixtures/concurrency/contextmanager_cause/suspension.py"
    ));
}

/// Closing preserves exception identity and releases resources through suspended exit calls.
#[test]
fn closing_semantics_and_ownership() {
    checked_run(include_str!("../../test_cases/contextlib__closing.py"));
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/contextlib_closing/suspension.py"));
}

/// Lazy iterator state releases cycles after completed, failed and abandoned resumes.
#[test]
fn enumerate_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/enumerate/suspension.py"));
}

#[test]
fn enumerate_semantics_and_ownership() {
    checked_run(include_str!("../../test_cases/builtin__enumerate_lazy.py"));
}

/// Partial rows and source errors retain no orphaned owners across restoration.
#[test]
fn zip_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/zip/suspension.py"));
}

#[test]
fn zip_semantics_and_ownership() {
    checked_run(include_str!("../../test_cases/builtin__zip_lazy.py"));
}

#[test]
fn filter_semantics_and_ownership() {
    checked_run(include_str!("../../test_cases/builtin__filter_lazy.py"));
}

#[test]
fn filter_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/filter/suspension.py"));
}

#[test]
fn map_reverse_semantics_and_ownership() {
    checked_run(include_str!("../../test_cases/builtin__map_lazy.py"));
    checked_run(include_str!("../../test_cases/builtin__reversed_lazy.py"));
}

#[test]
fn map_reverse_snapshot_ownership() {
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/map/suspension.py"));
    check_public_fixture_snapshots(include_str!("../fixtures/concurrency/reversed/suspension.py"));
}
