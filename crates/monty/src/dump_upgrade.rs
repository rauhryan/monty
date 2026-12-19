//! Restore state written before the fork recorded names and hash encoding explicitly.

use crate::{
    hash::{HashWidth, identity_hash},
    heap::{Heap, HeapData},
    value::Value,
};

pub(crate) mod names;

/// Older snapshots persisted table hashes without naming the producer's pointer width.
/// A direct identity key identifies it without running Python or changing any table.
/// With no evidence, retain same-target behaviour for existing sessions.
pub(crate) fn legacy_hash_width(heap: &mut Heap) -> HashWidth {
    let tables = heap.ids_where(|data| matches!(data, HeapData::Dict(_) | HeapData::Set(_) | HeapData::FrozenSet(_)));
    let check = |(key, hash): (&Value, u64)| {
        let Value::Ref(id) = *key else {
            return None;
        };
        match heap.get(id) {
            HeapData::Object(_)
            | HeapData::Class(_)
            | HeapData::Module(_)
            | HeapData::Generator(_)
            | HeapData::ExternalFuture(_)
            | HeapData::GatherFuture(_)
            | HeapData::Task(_) => {}
            HeapData::BoundMethod(method) if !matches!(method.func, Value::NativeMethod(_)) => {}
            _ => return None,
        }
        [HashWidth::Portable, HashWidth::Legacy32]
            .into_iter()
            .find(|&width| identity_hash(id, width).raw() == hash)
    };
    for id in tables {
        let width = match heap.get(id) {
            HeapData::Dict(dict) => dict.stored_hashes().find_map(check),
            HeapData::Set(set) => set.storage().stored_hashes().find_map(check),
            HeapData::FrozenSet(set) => set.storage().stored_hashes().find_map(check),
            _ => unreachable!("filtered to hash tables"),
        };
        if let Some(width) = width {
            return width;
        }
    }
    if usize::BITS == 32 {
        HashWidth::Legacy32
    } else {
        HashWidth::Portable
    }
}
