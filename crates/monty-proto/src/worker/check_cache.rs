//! One positive result per opted-in worker. Nothing here belongs to a session dump.

use std::collections::BTreeMap;

use monty_type_checking::{SourceFile, TypeCheckContext};
use monty_types::{ModuleFile, TypeCheckingConfig};
use sha2::{Digest as _, Sha256};

/// Only the first feed of a new session can consult or replace the entry.
/// Later feeds must check the session history and leave the startup entry intact.
#[derive(Default)]
pub(super) struct CheckCache {
    pub(super) first_feed: bool,
    pub(super) success: Option<CheckKey>,
}

/// A fixed-size fingerprint of the inputs to `TypeChecker::run_with_imports`.
/// No source, host data or checker allocations survive reset in the cache.
#[derive(PartialEq, Eq)]
pub(super) struct CheckKey {
    digest: [u8; 32],
    config: TypeCheckingConfig,
}

impl CheckKey {
    pub(super) fn new(
        source: &SourceFile<'_>,
        context: &TypeCheckContext<'_>,
        files: &BTreeMap<String, ModuleFile>,
        config: TypeCheckingConfig,
    ) -> Self {
        // Frame every variable-length field, including collection lengths. Arbitrary
        // source and path bytes must never move a boundary between checker inputs.
        let mut hash = Sha256::new();
        let TypeCheckContext {
            stubs,
            module_stubs,
            prelude,
        } = context;
        add_file(&mut hash, source);
        hash.update([u8::from(stubs.is_some())]);
        if let Some(stubs) = stubs {
            add_file(&mut hash, stubs);
        }
        add_text(&mut hash, prelude);
        hash.update(module_stubs.len().to_le_bytes());
        for stub in *module_stubs {
            add_text(&mut hash, stub.module());
            add_text(&mut hash, stub.source());
        }
        hash.update(files.len().to_le_bytes());
        for (module, ModuleFile { path, source }) in files {
            add_text(&mut hash, module);
            add_text(&mut hash, path);
            add_text(&mut hash, source);
        }
        Self {
            digest: hash.finalize().into(),
            config,
        }
    }
}

/// Hashes both the checker's virtual path and the exact contents.
fn add_file(hash: &mut Sha256, SourceFile { path, source_code }: &SourceFile<'_>) {
    add_text(hash, path);
    add_text(hash, source_code);
}

/// Lengths only have to agree within this worker process.
fn add_text(hash: &mut Sha256, text: &str) {
    hash.update(text.len().to_le_bytes());
    hash.update(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PROTOCOL_VERSION,
        pb::{self, worker_event::Kind},
        worker::{VecEventSink, Worker},
    };

    /// Starts a new checkout on the same worker, including its real reset path.
    fn start(worker: &mut Worker, name: &str, code: &str, skip: bool) -> Kind {
        worker.reset();
        let reply = worker.handle_configure(pb::Configure {
            script_name: name.to_owned(),
            type_check: true,
            protocol_version: PROTOCOL_VERSION,
            ..Default::default()
        });
        assert!(matches!(reply.kind, Some(Kind::Ok(_))));
        feed(worker, code, skip)
    }

    fn feed(worker: &mut Worker, code: &str, skip: bool) -> Kind {
        let request = pb::Feed {
            code: code.to_owned(),
            cwd: "/".to_owned(),
            skip_type_check: skip,
            ..Default::default()
        };
        worker.handle_repl_feed(request, &mut VecEventSink::new()).kind.unwrap()
    }

    /// A real hit avoids constructing a checker. Failed and unchecked feeds cannot
    /// replace a good result, and a different successful program evicts it.
    #[test]
    fn only_successful_first_feeds_are_reused() {
        let mut worker = Worker::default();
        let code = "x: int = 42";
        for _ in 0..2 {
            assert!(matches!(start(&mut worker, "a.py", code, false), Kind::Complete(_)));
            assert!(worker.type_checker.is_some());
        }
        worker.enable_type_check_cache();
        assert!(matches!(start(&mut worker, "a.py", code, false), Kind::Complete(_)));
        assert!(worker.type_checker.is_some());
        assert!(matches!(start(&mut worker, "a.py", code, false), Kind::Complete(_)));
        assert!(worker.type_checker.is_none());
        assert!(matches!(feed(&mut worker, "y: int = x", false), Kind::Complete(_)));
        assert!(worker.type_checker.is_some());
        let bad = "x: int = 'bad'";
        assert!(matches!(start(&mut worker, "a.py", bad, true), Kind::Complete(_)));
        for _ in 0..2 {
            assert!(matches!(start(&mut worker, "a.py", bad, false), Kind::TypingError(_)));
        }
        for (name, hit) in [("a.py", true), ("b.py", false), ("a.py", false)] {
            assert!(matches!(start(&mut worker, name, code, false), Kind::Complete(_)));
            assert_eq!(worker.type_checker.is_none(), hit);
        }
    }

    /// Module names, paths (including .py vs .pyi), contents and field boundaries matter.
    #[test]
    fn resolved_file_identity() {
        let key = |module: &str, path: &str, contents: &str| {
            let file = ModuleFile {
                path: path.to_owned(),
                source: contents.to_owned(),
            };
            CheckKey::new(
                &SourceFile::new("import a", "main.py"),
                &TypeCheckContext::default(),
                &BTreeMap::from([(module.to_owned(), file)]),
                TypeCheckingConfig::default(),
            )
        };
        let original = key("a", "/a.py", "ix = 1");
        assert!(original != key("b", "/a.py", "ix = 1"));
        assert!(original != key("a", "/a.py", "ix = 2"));
        assert!(original != key("a", "/a.pyi", "x = 1"));
    }
}
