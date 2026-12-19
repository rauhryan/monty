//! Keep the legacy dump layout: an idle REPL stores its execution state in
//! `repl`, and a suspended REPL stores it in `vm_state`.

use std::sync::Arc;

use ahash::AHashMap;
use monty_types::SourceRange;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};

use super::{CompileOptions, Executor, Interns, MontyRepl, NameMap, OsPolicy, ReplResolveFutures, ReplSnapshot};
use crate::{
    bytecode::{ExecutionState, ModuleCache, SnapshotDumpRef, SuspendedExecution},
    heap::TrackedHeap,
    types::SessionRandom,
    value::Value,
};

/// The idle session or the session metadata of a suspended snippet.
#[derive(Deserialize)]
#[serde(rename = "MontyRepl")]
pub(super) struct DumpedRepl {
    script_name: Arc<str>,
    next_input_id: u64,
    global_names: NameMap,
    interns: Interns,
    sources: AHashMap<String, Arc<str>>,
    options: CompileOptions,
    os_policy: Arc<OsPolicy>,
    #[serde(default)]
    legacy_binary_writes: bool,
    cwd: Arc<str>,
    random: SessionRandom,
    #[serde(default)]
    modules: ModuleCache,
    #[serde(default)]
    future_annotations: bool,
    #[serde(deserialize_with = "crate::dump_upgrade::names::deserialize_heap")]
    heap: TrackedHeap,
    globals: Vec<Value>,
}

impl From<DumpedRepl> for MontyRepl {
    fn from(dump: DumpedRepl) -> Self {
        Self {
            script_name: dump.script_name,
            next_input_id: dump.next_input_id,
            global_names: dump.global_names,
            interns: dump.interns,
            sources: dump.sources,
            options: dump.options,
            os_policy: dump.os_policy,
            legacy_binary_writes: dump.legacy_binary_writes,
            future_annotations: dump.future_annotations,
            heap: dump.heap,
            state: ExecutionState {
                cwd: dump.cwd,
                globals: dump.globals,
                random: dump.random,
                modules: dump.modules,
            },
        }
    }
}

impl Serialize for MontyRepl {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ReplDumpRef {
            repl: self,
            snippet: None,
        }
        .serialize(serializer)
    }
}

/// Asks for the legacy placeholders instead of the live state when the
/// accompanying `vm_state` already serializes the latter.
struct ReplDumpRef<'a> {
    repl: &'a MontyRepl,
    snippet: Option<&'a Executor>,
}

impl Serialize for ReplDumpRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let repl = self.repl;
        let placeholder;
        let state = if let Some(snippet) = self.snippet {
            placeholder = ExecutionState::new(Vec::new(), Arc::clone(&snippet.program.cwd));
            &placeholder
        } else {
            &repl.state
        };
        let mut map = serializer.serialize_struct("MontyRepl", 14)?;
        map.serialize_field("script_name", &repl.script_name)?;
        map.serialize_field("next_input_id", &repl.next_input_id)?;
        map.serialize_field("global_names", &repl.global_names)?;
        map.serialize_field("interns", &repl.interns)?;
        map.serialize_field("sources", &repl.sources)?;
        map.serialize_field("options", &repl.options)?;
        map.serialize_field("os_policy", &repl.os_policy)?;
        map.serialize_field("legacy_binary_writes", &repl.legacy_binary_writes)?;
        map.serialize_field("cwd", &state.cwd)?;
        map.serialize_field("random", &state.random)?;
        map.serialize_field("modules", &state.modules)?;
        map.serialize_field("future_annotations", &repl.future_annotations)?;
        map.serialize_field("heap", &repl.heap)?;
        map.serialize_field("globals", &state.globals)?;
        map.end()
    }
}

/// Legacy map for a REPL suspended on one host call or name lookup.
#[derive(Deserialize, Serialize)]
#[serde(rename = "ReplSnapshot")]
pub(super) struct DumpedReplSnapshot<R, E, V> {
    repl: R,
    executor: E,
    vm_state: V,
}

impl ReplSnapshot {
    /// Borrows the fields shared by both suspended REPL dump forms.
    fn dump_ref(&self) -> DumpedReplSnapshot<ReplDumpRef<'_>, &Executor, SnapshotDumpRef<'_>> {
        DumpedReplSnapshot {
            repl: ReplDumpRef {
                repl: &self.repl,
                snippet: Some(&self.executor),
            },
            executor: &self.executor,
            vm_state: SnapshotDumpRef::new(&self.repl.state, &self.vm_state),
        }
    }
}

impl Serialize for ReplSnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.dump_ref().serialize(serializer)
    }
}

impl From<DumpedReplSnapshot<MontyRepl, Executor, SuspendedExecution>> for ReplSnapshot {
    fn from(dump: DumpedReplSnapshot<MontyRepl, Executor, SuspendedExecution>) -> Self {
        let DumpedReplSnapshot {
            mut repl,
            executor,
            vm_state,
        } = dump;
        repl.state = vm_state.state;
        Self {
            repl,
            executor,
            vm_state: vm_state.snapshot,
        }
    }
}

/// Legacy map for a REPL suspended on unresolved futures.
#[derive(Deserialize, Serialize)]
#[serde(rename = "ReplResolveFutures")]
pub(super) struct DumpedReplFutures<R, E, V, C, P> {
    repl: R,
    executor: E,
    vm_state: V,
    pending_call_ids: C,
    position: P,
}

impl Serialize for ReplResolveFutures {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let DumpedReplSnapshot {
            repl,
            executor,
            vm_state,
        } = self.snapshot.dump_ref();
        DumpedReplFutures {
            repl,
            executor,
            vm_state,
            pending_call_ids: &self.pending_call_ids,
            position: &self.position,
        }
        .serialize(serializer)
    }
}

impl From<DumpedReplFutures<MontyRepl, Executor, SuspendedExecution, Vec<u32>, SourceRange>> for ReplResolveFutures {
    fn from(dump: DumpedReplFutures<MontyRepl, Executor, SuspendedExecution, Vec<u32>, SourceRange>) -> Self {
        Self {
            snapshot: DumpedReplSnapshot {
                repl: dump.repl,
                executor: dump.executor,
                vm_state: dump.vm_state,
            }
            .into(),
            pending_call_ids: dump.pending_call_ids,
            position: dump.position,
        }
    }
}

#[cfg(test)]
mod tests {
    use monty_types::{CompileOptions, PrintWriter, ResourceTracker};

    use super::MontyRepl;
    use crate::hash::HashWidth;

    /// Older dumps have no width field. A saved identity key gives the encoding
    /// for the whole heap, including keys that depend on several other hashes.
    #[test]
    fn stored_hashes_survive_legacy_load_and_redump() {
        for width in [HashWidth::Portable, HashWidth::Legacy32] {
            let mut repl = MontyRepl::new("keys.py", ResourceTracker::default(), CompileOptions::default());
            assert_eq!(repl.heap.hash_width, HashWidth::Portable);
            repl.heap.heap.hash_width = width;
            repl.feed_run(
                "key = object()\nkeys = [key, (key, 'tag'), frozenset([key]), b'ok', 2**100]\n\
                 d = {k: hash(k) for k in keys}\ns = set(keys)",
                vec![],
                PrintWriter::Disabled,
            )
            .unwrap();
            let mut state = serde_json::to_value(&repl).unwrap();
            state["heap"].as_object_mut().unwrap().remove("hash_width").unwrap();
            for _ in 0..2 {
                let mut restored: MontyRepl = serde_json::from_value(state).unwrap();
                assert_eq!(restored.heap.hash_width, width);
                // Miri perturbs floating-point powers. Multiply two exact factors so
                // the float lookup key equals the stored integer 2**100.
                restored
                    .feed_run(
                        concat!(
                            "factor = float(2**50)\n",
                            "for k in [key, (key, 'tag'), frozenset([key]), bytes([111, 107]), factor * factor]:\n",
                            "    assert d[k] == hash(k) and k in s",
                        ),
                        vec![],
                        PrintWriter::Disabled,
                    )
                    .unwrap();
                state = serde_json::to_value(&restored).unwrap();
                assert!(state["heap"].get("hash_width").is_some());
            }
        }
    }
}
