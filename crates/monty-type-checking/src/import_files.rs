//! Static discovery of file imports. The caller resolves each request through its host.

use std::collections::{BTreeMap, VecDeque};

use monty_types::{
    CHECKER_MODULE_NAMES, ExcType, ExtFunctionResult, ImportArgs, ModuleFile, MontyException, SANDBOX_MODULE_NAMES,
    is_identifier,
};
use ruff_python_ast::{
    Alias, Identifier, Stmt,
    visitor::{Visitor, walk_stmt},
};
use ruff_python_parser::parse_module;

/// Maximum candidates discovered per feed or files retained for mounted stub inference.
pub const MAX_IMPORT_MODULES: usize = 128;
/// Bound the extra queue storage for names that may turn out to be plain attributes.
const MAX_PENDING_BYTES: usize = 512 * 1024;
/// Maximum source bytes read per feed or retained for mounted stub inference.
pub const MAX_IMPORT_SOURCE_BYTES: usize = 16 * 1024 * 1024;

/// Resolves the static file imports of an already-guarded source through a synchronous host.
/// `guard_source` applies the host's source nesting limit before parsing each dependency.
pub fn resolve_import_files(
    source: &str,
    package: Option<&str>,
    cwd: &str,
    mut find: impl FnMut(&ImportArgs) -> Option<ExtFunctionResult>,
    mut guard_source: impl FnMut(&ModuleFile) -> Result<(), MontyException>,
) -> Result<BTreeMap<String, ModuleFile>, MontyException> {
    let discovery_error = |message: &str| MontyException::new(ExcType::RuntimeError, Some(message.to_owned()));
    let mut imports = ImportFiles::default();
    imports.scan(source, package).map_err(discovery_error)?;
    while let Some(search) = imports.next_search(cwd) {
        match find(&search.args) {
            Some(ExtFunctionResult::ModuleFile(file)) => {
                guard_source(&file)?;
                imports.add(search.args.module, file).map_err(discovery_error)?;
            }
            Some(ExtFunctionResult::Error(exc)) => imports.record_read_error(&search, exc)?,
            _ => {}
        }
    }
    imports.into_files()
}

/// The next file lookup in the static dependency graph.
pub struct ImportSearch {
    /// The same virtual candidates used by a runtime import.
    pub args: ImportArgs,
    /// `from pkg import name` can bind an attribute without loading `pkg.name`.
    pub optional: bool,
}

/// A bounded discovery pass over one feed and its static dependencies.
#[derive(Default)]
pub struct ImportFiles {
    queued: VecDeque<String>,
    seen: BTreeMap<String, Candidate>,
    candidates: usize,
    pending_bytes: usize,
    files: BTreeMap<String, ModuleFile>,
    optional_errors: Vec<(String, MontyException)>,
    source_bytes: usize,
}

/// A `from m import name` lookup counts toward the module limit only if `m` is a package.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Candidate {
    Required,
    Optional,
    Pending,
}

impl ImportFiles {
    /// Queues imports in `source`. `package` is the current module's package, if any.
    /// The caller must apply its parser nesting guard before scanning untrusted source.
    pub fn scan(&mut self, source: &str, package: Option<&str>) -> Result<(), &'static str> {
        if let Ok(parsed) = parse_module(source) {
            let mut scan = Scan {
                files: self,
                package,
                result: Ok(()),
            };
            for stmt in &parsed.syntax().body {
                scan.visit_stmt(stmt);
            }
            scan.result
        } else {
            Ok(())
        }
    }

    /// Returns the next request, skipping children of missing or non-package modules.
    pub fn next_search(&mut self, cwd: &str) -> Option<ImportSearch> {
        while let Some(module) = self.queued.pop_front() {
            let dir = match module.rsplit_once('.') {
                None => cwd,
                Some((parent, _)) => {
                    let Some(dir) = self.files.get(parent).and_then(|file| package_dir(&file.path)) else {
                        if self.seen.get(&module) == Some(&Candidate::Pending) {
                            self.pending_bytes -= pending_size(&module);
                            self.seen.remove(&module);
                        }
                        continue;
                    };
                    dir
                }
            };
            let optional = self.seen[&module] == Candidate::Optional;
            let args = ImportArgs {
                search_path: vec![dir.to_owned()],
                module,
            };
            return Some(ImportSearch { args, optional });
        }
        None
    }

    /// Stores the file and queues its dependencies. As with `scan`, the caller guards nesting.
    pub fn add(&mut self, module: String, file: ModuleFile) -> Result<(), &'static str> {
        self.source_bytes = self.source_bytes.saturating_add(file.source.len());
        if self.source_bytes > MAX_IMPORT_SOURCE_BYTES {
            return Err("type-checked imports exceed 16 MiB of source");
        }
        let is_package = package_dir(&file.path).is_some();
        let package = if is_package {
            Some(module.as_str())
        } else {
            module.rsplit_once('.').map(|(parent, _)| parent)
        };
        self.scan(&file.source, package)?;
        if is_package {
            // Preserve the original search order, including optional children queued
            // before a later top-level import. Only direct children become candidates.
            let prefix = format!("{module}.");
            for (name, kind) in self.seen.range_mut(prefix.clone()..) {
                let Some(child) = name.strip_prefix(&prefix) else { break };
                if *kind == Candidate::Pending && !child.contains('.') {
                    self.pending_bytes -= pending_size(name);
                    *kind = Candidate::Optional;
                    self.candidates += 1;
                }
            }
            self.check_limit()?;
        }
        self.files.insert(module, file);
        Ok(())
    }

    /// A failed optional probe matters only if a later dependency requires the module.
    pub fn record_read_error(&mut self, search: &ImportSearch, exc: MontyException) -> Result<(), MontyException> {
        if search.optional {
            self.optional_errors.push((search.args.module.clone(), exc));
            Ok(())
        } else {
            Err(exc)
        }
    }

    /// Returns the files keyed by module name, or the first deferred error for a required module.
    pub fn into_files(self) -> Result<BTreeMap<String, ModuleFile>, MontyException> {
        if let Some((_, exc)) = self
            .optional_errors
            .into_iter()
            .find(|(name, _)| self.seen.get(name) == Some(&Candidate::Required))
        {
            Err(exc)
        } else {
            Ok(self.files)
        }
    }

    /// Queues each parent before the module that needs it.
    fn queue(&mut self, name: &str, optional: bool) -> Result<(), &'static str> {
        let root = name.split('.').next().unwrap_or_default();
        if root == "__future__" || SANDBOX_MODULE_NAMES.contains(&root) || CHECKER_MODULE_NAMES.contains(&root) {
            return Ok(());
        }
        if name.len() > 4096 || !name.split('.').all(is_identifier) {
            return Ok(());
        }
        for end in name.match_indices('.').map(|(end, _)| end).chain([name.len()]) {
            let module = &name[..end];
            let kind = if optional && end == name.len() {
                let (parent, _) = module.rsplit_once('.').expect("a from-import has a parent");
                match self.files.get(parent) {
                    Some(file) if package_dir(&file.path).is_none() => continue,
                    Some(_) => Candidate::Optional,
                    None => Candidate::Pending,
                }
            } else {
                Candidate::Required
            };
            if let Some(previous) = self.seen.get_mut(module) {
                if kind == Candidate::Required {
                    if *previous == Candidate::Pending {
                        self.pending_bytes -= pending_size(module);
                        self.candidates += 1;
                    }
                    *previous = kind;
                }
            } else {
                if kind == Candidate::Pending {
                    self.pending_bytes += pending_size(module);
                    if self.pending_bytes > MAX_PENDING_BYTES {
                        return Err("type-checked imports exceed 512 KiB of pending names");
                    }
                } else {
                    self.candidates += 1;
                }
                self.seen.insert(module.to_owned(), kind);
                self.queued.push_back(module.to_owned());
            }
            self.check_limit()?;
        }
        Ok(())
    }

    fn check_limit(&self) -> Result<(), &'static str> {
        if self.candidates > MAX_IMPORT_MODULES {
            Err("type-checked imports exceed 128 module candidates")
        } else {
            Ok(())
        }
    }
}

/// Charge a 64-bit string header on every platform so Wasm and native agree.
fn pending_size(name: &str) -> usize {
    24 + name.len()
}

/// The search directory for a conventional package initializer.
pub(crate) fn package_dir(path: &str) -> Option<&str> {
    path.strip_suffix("/__init__.py")
        .or_else(|| path.strip_suffix("/__init__.pyi"))
}

/// Walks imports in every scope, including relative imports within a file module.
struct Scan<'a> {
    files: &'a mut ImportFiles,
    package: Option<&'a str>,
    result: Result<(), &'static str>,
}

impl Scan<'_> {
    /// Resolves `from ...name` against the importing file's package.
    fn queue_from(&mut self, level: u32, name: Option<&str>, names: &[Alias]) -> Result<(), &'static str> {
        let module = if level == 0 {
            let Some(name) = name else { return Ok(()) };
            name.to_owned()
        } else {
            let Some(mut base) = self.package else { return Ok(()) };
            for _ in 1..level {
                let Some((parent, _)) = base.rsplit_once('.') else {
                    return Ok(());
                };
                base = parent;
            }
            name.map_or_else(|| base.to_owned(), |name| format!("{base}.{name}"))
        };
        self.files.queue(&module, false)?;
        for alias in names {
            let name = alias.name.as_str();
            if name != "*" {
                self.files.queue(&format!("{module}.{name}"), true)?;
            }
        }
        Ok(())
    }
}

impl<'a> Visitor<'a> for Scan<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if self.result.is_err() {
            return;
        }
        match stmt {
            Stmt::Import(import) => {
                self.result = import
                    .names
                    .iter()
                    .try_for_each(|alias| self.files.queue(alias.name.as_str(), false));
            }
            Stmt::ImportFrom(import) => {
                self.result = self.queue_from(
                    import.level,
                    import.module.as_ref().map(Identifier::as_str),
                    &import.names,
                );
            }
            _ => walk_stmt(self, stmt),
        }
    }
}
