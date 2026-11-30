use rustc_hash::FxHashMap;
use std::sync::Arc;

use mir_types::{Name, Type};

/// `(file_path, [class, function, const] alias→FQN maps)` returned by
/// [`MirDatabase::file_import_snapshots`], `Arc`-shared with the file's `StubSlice`.
pub type FileImportSnapshot = (Arc<str>, [Arc<FxHashMap<Name, Name>>; 3]);

/// Pass-scoped cache for `extends_or_implements`, keyed by the FxHash of the
/// `(child, ancestor)` `&str` pair so lookups need no interning. The stored
/// `(child, ancestor, result)` lets the lookup verify the strings against the
/// key — a hash collision degrades to a recompute, never a wrong subtype
/// answer. Shared across body-pass workers via `Arc` (DashMap is sharded for
/// concurrent access); created and dropped per frozen pass, so it cannot
/// outlive the immutable-graph window that makes it sound.
pub type SubtypeCache = dashmap::DashMap<(u64, u64), (Box<str>, Box<str>, bool)>;

// MirDatabase trait

/// Salsa database trait for mir incremental analysis.
#[salsa::db]
pub trait MirDatabase: salsa::Database {
    /// The PHP version configured for this analysis run.
    fn php_version_str(&self) -> Arc<str>;

    /// Whether repeated zero-arg method calls are assumed to return the same
    /// value (Psalm's `memoizeMethodCallResults`).
    fn memoize_method_call_results(&self) -> bool;

    /// Whether taint is tracked and `Tainted*` issues are reported. Fixed for
    /// the life of a session; reads are not tracked by salsa.
    fn taint_analysis(&self) -> bool;

    /// Whether the text and array parameters of analyzed public functions and methods are taint
    /// sources, for auditing a library that has no request entry points. Fixed for the life of a
    /// session; reads are not tracked by salsa.
    fn public_api_taint(&self) -> bool;

    /// Whether command-line input (`$argv`, `getopt()`, STDIN, console arguments and options) is a
    /// taint source, for auditing console programs. Fixed for the life of a session; reads are not
    /// tracked by salsa.
    fn cli_input_taint(&self) -> bool;

    /// Whether data the application stored earlier (database rows, the session, Eloquent model
    /// attributes) is a taint source, to find second-order flows. Fixed for the life of a session;
    /// reads are not tracked by salsa.
    fn stored_taint(&self) -> bool;

    /// The frameworks whose function rules apply: those the configuration names, or else those
    /// detected in the files ingested so far. Reads are not tracked by salsa.
    fn frameworks(&self) -> crate::frameworks::FrameworkSet;

    /// Whether `name` (case-insensitive, no leading `\`) is in the configured forbidden-functions list.
    fn is_forbidden_function(&self, name: &str) -> bool;

    /// Return this file's first declared namespace, if any.
    fn file_namespace(&self, file: &str) -> Option<Arc<str>>;

    /// Per-`namespace`-block data; empty unless the file declares several.
    fn file_namespace_blocks(&self, file: &str) -> Arc<[mir_codebase::NamespaceBlock]>;

    /// This file's (or active namespace block's) `use` class-like aliases.
    fn file_class_imports(&self, file: &str) -> Arc<FxHashMap<Name, Name>>;

    /// This file's (or active namespace block's) `use function` aliases.
    fn file_function_imports(&self, file: &str) -> Arc<FxHashMap<Name, Name>>;

    /// This file's (or active namespace block's) `use const` aliases.
    fn file_const_imports(&self, file: &str) -> Arc<FxHashMap<Name, Name>>;

    /// Cached `Fqcn` interning id for `name`, if this db clone has already
    /// interned it since the last salsa input write — see
    /// [`crate::db::Fqcn::interned`]. `None` on a cache miss; the caller
    /// falls through to real interning and stores the result via
    /// [`Self::cache_fqcn_id`].
    ///
    /// A hit records no salsa read of the id, which is sound only because
    /// `Fqcn` is never collected.
    fn cached_fqcn_id(&self, name: Name) -> Option<salsa::Id>;

    /// Record `id` as `name`'s interned `Fqcn` id for the remainder of this
    /// db clone's current revision — see [`Self::cached_fqcn_id`].
    fn cache_fqcn_id(&self, name: Name, id: salsa::Id);

    /// Return the known type for a PHP global variable.
    fn global_var_type(&self, name: &str) -> Option<Type>;

    /// Return `(file, imports)` snapshots for every known file.
    fn file_import_snapshots(&self) -> Vec<FileImportSnapshot>;

    /// Return the defining file for a symbol, if known.
    fn symbol_defining_file(&self, symbol: &str) -> Option<Arc<str>>;

    /// Return all files that reference `symbol_key`.
    /// O(1) via the `symbol_referencers` reverse index; valid even after
    /// the symbol has been removed from its defining file.
    fn symbol_referencers_of(&self, symbol_key: &str) -> Vec<Arc<str>>;

    /// Record a reference-location entry.
    fn record_reference_location(&self, loc: RefLoc);

    /// Drain pending reference locations staged on this db handle.
    ///
    /// body analysis routes each `record_reference_location` call through a
    /// per-clone staging buffer; consumers (rayon orchestrators, the
    /// `analyze_file` tracked query) drain via this trait method so the
    /// underlying `MirDbStorage` doesn't need to be named.
    fn take_pending_ref_locs(&self) -> Vec<RefLoc>;

    /// Push a fresh reference-location staging frame. Pure per-scope
    /// analysis entry points bracket their walk with push/pop so refs
    /// recorded by a nested tracked query on the same db handle don't leak
    /// into the caller's staged refs.
    fn push_ref_loc_frame(&self);

    /// Pop the top staging frame, returning the refs recorded since the
    /// matching [`Self::push_ref_loc_frame`]. An unbalanced pop drains the
    /// base frame instead of removing it.
    fn pop_ref_loc_frame(&self) -> Vec<RefLoc>;

    /// Extract reference locations for one file in cache-storage shape.
    fn extract_file_reference_locations(&self, file: &str) -> Vec<(Arc<str>, u32, u16, u16)>;

    /// Return all reference locations for one public symbol key.
    fn reference_locations(&self, symbol: &str) -> Vec<(Arc<str>, u32, u16, u16)>;

    /// Whether the public symbol key has at least one recorded reference.
    fn has_reference(&self, symbol: &str) -> bool;

    /// Visit every referenced symbol key with its `(file, line, col_start)` positions.
    fn for_each_reference(&self, visit: &mut crate::db::ref_index::ReferenceVisitor<'_>);

    /// Clear reference locations for a file before re-analysis.
    fn clear_file_references(&self, file: &str);

    /// Return all `(file, symbol_key)` pairs recorded across every file.
    /// Used to build the dependency graph from bare-FQN references.
    fn all_reference_location_pairs(&self) -> Vec<(Arc<str>, Arc<str>)>;

    /// Return all symbol keys referenced by `file`. O(degree) via the
    /// file→symbols forward index; use this instead of scanning
    /// `extract_file_reference_locations` for dependency-graph lookups.
    fn file_referenced_symbols(&self, file: &str) -> Vec<Arc<str>>;

    /// Return the Salsa SourceFile handle registered for `path`, if any.
    fn lookup_source_file(&self, path: &str) -> Option<SourceFile>;

    /// [`Self::lookup_source_file`], registering `path` with `text()` when it
    /// isn't yet (and wasn't removed). Callable from tracked queries: it
    /// creates an input without writing one, so no revision moves. `None`
    /// when `text()` is.
    fn load_on_demand(
        &self,
        path: &str,
        durability: salsa::Durability,
        text: &dyn Fn() -> Option<Arc<str>>,
    ) -> Option<SourceFile>;

    /// Reader for resolver-mapped files; records a dependency on `resolver_config().revision(db)`.
    fn source_provider(&self) -> Option<Arc<dyn crate::SourceProvider>>;

    /// Return the singleton [`AnalyzeFileInput`] input handle, lazily
    /// creating it (seeded from `php_version_str()`) on first use. Tracked
    /// queries read `cfg.php_version(db)` so a version change invalidates
    /// their memos; the handle itself is stable for the session, giving
    /// queries like `analyze_file` a repeatable memo key.
    fn analyze_config(&self) -> AnalyzeFileInput;

    /// Return the singleton [`ResolverConfig`] input handle. Tracked queries
    /// read `cfg.revision(db)` to anchor on the resolver's version so
    /// they're invalidated when the resolver or source provider changes.
    fn resolver_config(&self) -> ResolverConfig;

    /// The current class resolver, if any; records a dependency on `resolver_config().revision(db)`.
    fn current_resolver(&self) -> Option<Arc<dyn crate::ClassResolver>>;

    /// Return the singleton [`WorkspaceRevision`] input. Tracked
    /// workspace-enumeration queries (`workspace_classes`,
    /// `workspace_functions`) read its `revision` to anchor on
    /// add/remove invalidations.
    fn workspace_revision(&self) -> WorkspaceRevision;

    /// Return the pre-built workspace symbol index singleton, if populated.
    /// **Side channel** — not salsa-tracked. Tracked queries read the index
    /// only through the per-name `indexed_*_loc` projections. Falls back to
    /// the tracked `workspace_symbol_index` query when `None`.
    fn workspace_symbol_index_singleton(&self) -> Option<WorkspaceSymbolIndexSingleton>;

    /// Borrow a frozen, immutable snapshot of the workspace symbol index, if
    /// this db clone has one (set via `MirDbStorage::freeze_workspace_index`
    /// on an ephemeral read-only pass). Returns `None` on the canonical db and
    /// every clone that hasn't been frozen — callers fall back to
    /// `workspace_index(db)`.
    ///
    /// Borrow-only (`Option<&_>`): the hot `find_class_like` path reads the
    /// index with zero per-call atomics instead of cloning the singleton's
    /// three `Arc`s on every lookup. See the `frozen_index` field docs.
    fn frozen_workspace_index(&self) -> Option<&WorkspaceSymbolIndex>;

    /// Pass-scoped memoization cache for `extends_or_implements`, present only
    /// on a frozen read-only pass (set alongside `frozen_workspace_index`).
    /// `None` on the long-lived owner db, which outlives class-graph changes.
    /// See [`SubtypeCache`].
    fn subtype_cache(&self) -> Option<&SubtypeCache>;

    /// Diagnostic hook: one execution of the tracked O(all-files)
    /// `workspace_symbol_index` walk (the fallback the singleton avoids).
    fn note_workspace_index_walk(&self) {}

    /// Diagnostic hook: `n` units of `work` done (see [`WorkCounts`]).
    fn note_work(&self, _work: Work, _n: u64) {}

    /// Every registered SourceFile; records a dependency on `workspace_revision().revision(db)`.
    fn all_source_files(&self) -> Vec<SourceFile>;

    /// Return the subset of registered SourceFile inputs that are user-provided
    /// stubs. Used by `workspace_symbol_index` to give user stubs priority
    /// over native stubs for the same symbol.
    fn user_stub_source_files(&self) -> Vec<SourceFile>;

    /// Whether `file` is one of [`Self::user_stub_source_files`], without
    /// collecting them — per-class queries ask this for every class.
    fn is_user_stub_source_file(&self, file: SourceFile) -> bool;

    /// Return the disk-backed stub slice cache, if configured. **Side channel**
    /// — not salsa-tracked. Safe to use inside tracked queries because the
    /// cache is content-addressed: same `(path, hash, php_version)` always
    /// yields the same `StubSlice`.
    fn stub_cache(&self) -> Option<Arc<crate::stub_cache::StubSliceCache>>;

    /// Return the in-process parse-result cache. **Side channel** — not
    /// salsa-tracked. Populated by `collect_and_ingest_file` so that
    /// `collect_file_definitions_uncached` avoids re-parsing files that were
    /// already parsed in the same session.
    fn parse_cache(&self) -> Arc<crate::parse_cache::ParseCache>;

    /// The running batch's parse of `path`, when it parsed this `text` at `version`.
    fn batch_parse(
        &self,
        path: &str,
        text: &str,
        version: crate::PhpVersion,
    ) -> Option<Arc<crate::recursion::GuardedParse>>;
}

/// Whether `path` lies under a `vendor` directory (Composer dependencies).
pub(crate) fn is_vendor_path(path: &str) -> bool {
    path.split(['/', '\\']).any(|segment| segment == "vendor")
}

/// Durability for a source file at `path`: dependencies don't change within a
/// session, so salsa skips re-verifying them after project edits.
pub(crate) fn durability_for_path(path: &str) -> salsa::Durability {
    if is_vendor_path(path) {
        salsa::Durability::HIGH
    } else {
        salsa::Durability::LOW
    }
}

// Re-export all public items from sub-modules to preserve the flat db::* namespace.
pub use self::class_mention_index::{
    ClassMentionIndex, ClassMentionStats, FileScan, MentionQuery, MentionScanner,
};
pub(crate) use self::deps::structural_symbols_of_slice;
pub use self::deps::{file_structural_deps, file_structural_symbols};
pub(crate) use self::file_slab::FileSlab;
pub use self::find_queries::{
    analyzed_class_defs, analyzed_class_likes, analyzed_enum_defs, analyzed_function_defs,
    analyzed_interface_defs, analyzed_trait_defs, ancestry_declares_templates,
    class_ancestors_by_fqcn, class_array_property_defaults, class_in_file, class_like_decl_file,
    class_like_indexed, enum_in_file, find_class_constant_in_chain, find_class_constant_in_class,
    find_class_like, find_class_like_ref, find_function, find_function_from, find_global_constant,
    find_implicit_doc_parent, find_inheritdoc_parent, find_method_in_chain, find_method_in_class,
    find_method_respecting_precedence, find_property_in_chain, find_property_in_class,
    function_in_file, global_constant_in_file, has_method_in_chain, inheritdoc_param,
    interface_in_file, is_method_concretely_implemented, method_is_pure_in_chain,
    property_in_own_composition, trait_in_file, ClassLike, ClassLikeRef,
};
pub(crate) use self::find_queries::{
    class_like_loc, constant_loc, find_stub_function, function_loc, function_loc_from,
    indexed_symbol_loc, symbol_loc,
};
pub use self::inferred_types::{
    function_param_sinks, function_taint_summary, global_var_taint,
    inferred_function_return_type_demand, inferred_function_return_type_from,
    inferred_method_return_type_demand, inferred_property_type_demand, method_param_sinks,
    method_taint_summary,
};
pub(crate) use self::inferred_types::{include_defines_any, included_file_vars, IncludedVar};
pub(crate) use self::mirdb::BatchAst;
pub use self::mirdb::MirDbStorage;
pub use self::nodes::*;
pub use self::path_interner::PathInterner;
pub use self::per_function::{infer_function, FunctionInferenceResult};
pub(crate) use self::queries::{
    allows_dynamic_properties, db_php_version, prefix_file_namespace, resolve_name_deferred,
    resolve_qualified_name, NameResolution,
};
pub use self::queries::{
    class_constant_exists_in_chain, class_exists, class_is_immutable, class_kind,
    class_template_params, classes_implementing, collect_file_definitions,
    collect_file_definitions_uncached, constant_exists, declared_template_params,
    extends_or_implements, file_name_scope, function_exists, has_unknown_ancestor,
    infer_file_return_types, inherited_template_bindings, is_final, is_interface,
    is_unchecked_exception, member_location, method_is_immutable_class_member,
    object_type_is_immutable, owner_type_is_mutation_free_by_construction, parse_file,
    prepare_analysis_file, rebind_scope_templates, resolve_docblock_type_name, resolve_name,
    resolve_receiver_fqcn, template_bindings_for_ancestor, trait_alias_original_name, ClassKind,
    InferredFileTypes, TrackedParseResult,
};
pub use self::ref_index::{FileNo, RefIndex};
pub use self::reference_locations::*;
pub use self::resolver::{resolve_fqcn_to_path, source_file_for_fqcn, Fqcn, ResolverConfig};
pub(crate) use self::scopes::infer_member;
pub use self::scopes::{
    analyze_file_per_scope, file_scopes, infer_scope, ScopeInferenceResult, ScopeKey,
};
pub use self::subtype_index::{ClassLikeKind, SubtypeEntry, SubtypeIndex, SubtypeSite};
pub use self::work_counts::{Work, WorkCounts};
pub use self::workspace::{
    build_workspace_symbol_index, collect_file_declarations, decls_from_slice, workspace_classes,
    workspace_functions, workspace_global_vars, workspace_index, workspace_symbol_index, FileDecl,
    FileDeclarations, GlobalVarMap, SymbolLoc, SymbolTier, WorkspaceRevision, WorkspaceSymbolIndex,
    WorkspaceSymbolIndexSingleton,
};

// Sub-modules
pub(crate) mod class_mention_index;
mod deps;
mod file_slab;
mod find_queries;
pub(crate) mod fixed_props;
mod inferred_types;
mod mirdb;
pub(crate) mod model_state;
mod nodes;
pub(crate) mod ns_scope;
mod path_interner;
mod per_function;
mod queries;
pub mod ref_index;
mod reference_locations;
mod resolver;
mod scopes;
pub(crate) mod subtype_index;
pub(crate) mod taint_sources;
mod work_counts;
mod workspace;

#[cfg(test)]
mod query_tests;
#[cfg(test)]
pub mod tests;
