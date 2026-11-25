use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::sync::Arc;

use mir_codebase::StubSlice;
use mir_types::{Name, Type};

use super::*;

/// Per-clone staging buffer for reference locations recorded during a parallel
/// body analysis worker.  `record_reference_location` pushes here instead of directly
/// into the shared reference index, eliminating cross-thread contention.
/// After the parallel phase the owner calls `take_pending_ref_locs` and commits
/// the batch serially.
///
/// Internally a *stack of frames* (the base frame is always present): pure
/// per-scope analysis entry points push a fresh frame on entry and pop it on
/// exit, so refs recorded by a nested tracked query running on the same db
/// handle land in the nested frame instead of leaking into the caller's
/// staged refs. The flat-buffer behavior (record → base frame, take → drain
/// base frame) is the degenerate one-frame case.
///
/// The custom `Clone` impl returns a *new empty buffer* so that each `MirDbStorage`
/// worker clone starts fresh — we do NOT propagate one clone's pending entries
/// to another worker.
struct PendingRefLocs(Mutex<Vec<Vec<super::reference_locations::RefLoc>>>);

impl Default for PendingRefLocs {
    fn default() -> Self {
        Self(Mutex::new(vec![Vec::new()]))
    }
}

impl Clone for PendingRefLocs {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Pending-index paths taken for reconciliation. Dropping the claim without
/// [`Self::commit`] (cancellation, panic) returns them to the pending set.
#[must_use]
pub(crate) struct IndexPendingClaim {
    paths: HashSet<Arc<str>>,
    pending: Arc<parking_lot::RwLock<HashSet<Arc<str>>>>,
}

impl IndexPendingClaim {
    pub(crate) fn paths(&self) -> &HashSet<Arc<str>> {
        &self.paths
    }

    /// The claimed paths are reconciled with the symbol index.
    pub(crate) fn commit(mut self) {
        self.paths.clear();
    }
}

impl Drop for IndexPendingClaim {
    fn drop(&mut self) {
        if !self.paths.is_empty() {
            self.pending.write().extend(self.paths.drain());
        }
    }
}

/// Concrete in-process Salsa database.
///
/// Threads share it by cloning: each clone gets its own `ZalsaLocal` over
/// the shared memo storage. `&MirDbStorage` can't cross threads, since
/// `salsa::Database` is `Send` but not `Sync`.
#[salsa::db]
#[derive(Clone)]
pub struct MirDbStorage {
    storage: salsa::Storage<Self>,
    /// Path ↔ [`crate::db::FileNo`], shared by every file-keyed index and
    /// read without taking any index lock.
    path_interner: Arc<crate::db::PathInterner>,
    /// Unified reference index: symbol→locations, file→symbols and
    /// symbol→files views behind one lock with a single writer path, so the
    /// views cannot drift apart. See [`crate::db::ref_index::RefIndex`].
    ref_index: Arc<Mutex<crate::db::ref_index::RefIndex>>,
    /// Times `ref_index` was locked, shared across clones. Perf gates assert
    /// posting access stays lookup-shaped (bounded locks per request, none
    /// per candidate file).
    ref_index_locks: Arc<std::sync::atomic::AtomicU64>,
    /// Delta-maintained inverted inheritance index: resolved parent FQCN →
    /// direct children, replacing per-query workspace scans. See
    /// [`crate::db::subtype_index::SubtypeIndex`].
    subtype_index: Arc<Mutex<crate::db::subtype_index::SubtypeIndex>>,
    /// file → declared class-like short names its text mentions, so the
    /// reference-query gate answers repeat single-needle checks with a set
    /// lookup instead of rescanning raw text. Internally synchronized (not
    /// a salsa input), so snapshots and parallel workers record into it.
    /// See [`crate::db::class_mention_index`].
    class_mentions: Arc<crate::db::class_mention_index::ClassMentionIndex>,
    /// Per-clone staging area for reference locations.  Workers push here
    /// during parallel analysis; the orchestrator drains and commits serially.
    pending_ref_locs: PendingRefLocs,
    /// File path → Salsa SourceFile input handle.
    source_files: Arc<FxHashMap<Arc<str>, SourceFile>>,
    /// Paths removed via `remove_source_file` and not registered since. Their
    /// salsa inputs live on, so this stops on-demand lookups resolving them.
    deleted_files: Arc<HashSet<Arc<str>>>,
    /// Files a read registered on demand ([`MirDatabase::load_on_demand`]).
    /// Shared by every clone and append-only, so concurrent readers loading
    /// one path agree on its handle. The owner adopts them into
    /// `source_files` at its next write ([`Self::adopt_on_demand_files`]).
    on_demand_files: Arc<parking_lot::RwLock<FxHashMap<Arc<str>, OnDemandFile>>>,
    /// `on_demand_files.len()` at this handle's last adoption; entries are
    /// never removed, so equal means nothing new to adopt.
    on_demand_adopted: usize,
    /// On-demand registrations whose content the owner hasn't recorded yet.
    on_demand_unobserved: Arc<Mutex<Vec<Arc<str>>>>,
    /// Paths whose on-demand read found nothing, shared by every clone.
    on_demand_misses: Arc<Mutex<OnDemandMisses>>,
    /// Side-channel resolver state. The `ResolverConfig` salsa input is
    /// created with the db; its `revision` is bumped on every resolver or
    /// source-provider change so dependent tracked queries (e.g.
    /// `resolve_fqcn_to_path`) are invalidated. The trait objects live
    /// off-salsa because they don't participate in `salsa::Update`.
    resolver_state: Arc<parking_lot::RwLock<ResolverState>>,
    /// [`WorkspaceRevision`] singleton input, created with the db; bumped on
    /// file add/remove so workspace-enumeration tracked queries
    /// (`workspace_classes`, `workspace_functions`) invalidate. `None` only
    /// inside [`Default::default`].
    workspace_revision_input: Option<WorkspaceRevision>,
    /// Off-salsa mirror of the workspace revision, kept in lockstep with
    /// `workspace_revision_input`. [`Self::workspace_revision_value`] reads
    /// it so fetching the index generation records no salsa dependency.
    workspace_revision_counter: Arc<std::sync::atomic::AtomicU64>,
    /// Paths of user-provided stub files (registered via `ingest_user_stubs`).
    /// Used by `workspace_symbol_index` to give user stubs priority over
    /// native stubs when two files define the same symbol.
    user_stub_paths: Arc<parking_lot::RwLock<rustc_hash::FxHashSet<Arc<str>>>>,
    /// Target PHP version for this analysis run. Defaults to "8.2".
    /// Set once before any analysis begins; read by `collect_file_definitions`
    /// to filter `@since`/`@removed` stub symbols.
    php_version: Arc<parking_lot::RwLock<Arc<str>>>,
    /// Seed for [`crate::db::AnalyzeFileInput::memoize_method_call_results`].
    memoize_method_call_results: Arc<std::sync::atomic::AtomicBool>,
    /// Read untracked: set once while building the session, before any analysis.
    taint_analysis: Arc<std::sync::atomic::AtomicBool>,
    /// Read untracked, like `taint_analysis`.
    public_api_taint: Arc<std::sync::atomic::AtomicBool>,
    cli_input_taint: Arc<std::sync::atomic::AtomicBool>,
    stored_taint: Arc<std::sync::atomic::AtomicBool>,
    /// [`crate::frameworks::FrameworkSet`] bits, or `u16::MAX` to detect frameworks.
    frameworks_override: Arc<std::sync::atomic::AtomicU16>,
    /// Frameworks whose marker text an ingested file contains: the union of `framework_marks`,
    /// cached for lock-free reads.
    detected_frameworks: Arc<std::sync::atomic::AtomicU8>,
    framework_marks: Arc<parking_lot::Mutex<crate::frameworks::FrameworkMarks>>,
    /// Whether source texts stored from here on are LZ4-compressed; see [`SourceText::compressed`].
    compress_sources: Arc<std::sync::atomic::AtomicBool>,
    /// Seed for [`crate::db::AnalyzeFileInput::forbidden_functions`].
    forbidden_functions: Arc<parking_lot::RwLock<Arc<[Arc<str>]>>>,
    /// Lazily-created [`crate::db::AnalyzeFileInput`] singleton input (see
    /// [`MirDatabase::analyze_config`]). Holds the PHP version as a tracked
    /// field so `analyze_file` / `infer_function` memos invalidate on
    /// version change while keeping a stable memo key.
    analyze_config_input: Arc<parking_lot::RwLock<Option<crate::db::AnalyzeFileInput>>>,
    /// Optional disk-backed definition cache. Shared with `AnalyzerDb::stub_cache`
    /// so `collect_file_definitions` can consult it directly without going
    /// through `collect_and_ingest_file`.
    stub_cache: Arc<parking_lot::RwLock<Option<Arc<crate::stub_cache::StubSliceCache>>>>,
    /// In-process parse-result cache: content-hash → StubSlice. Populated by
    /// `collect_and_ingest_file` so that `collect_file_definitions_uncached`
    /// can skip re-parsing files that were already parsed in the same session.
    /// Keyed by blake3 hash of the source text so stale entries from prior
    /// file versions are naturally evicted (different hash → different key).
    /// Sharded so parallel workers don't serialise on one lock.
    parse_cache: Arc<crate::parse_cache::ParseCache>,
    batch_asts: Arc<parking_lot::RwLock<BatchAsts>>,
    /// Pre-built FQCN symbol index singleton. Written imperatively by
    /// `rebuild_workspace_symbol_index` and read only by the per-name
    /// `indexed_*_loc` projections (one HIGH-durability dep each) instead of
    /// the O(N_files) tracked dep list that `workspace_symbol_index` accumulates.
    workspace_symbol_index_input:
        Arc<parking_lot::RwLock<Option<crate::db::WorkspaceSymbolIndexSingleton>>>,
    /// Shared per-file declaration tables used both for name-change detection
    /// and as the canonical declaration rows feeding workspace-index rebuilds
    /// and incremental replacement.
    file_decl_snapshots:
        Arc<parking_lot::RwLock<FxHashMap<SourceFile, crate::db::FileDeclarations>>>,
    /// Frozen, borrow-only snapshot of the workspace symbol index for a
    /// single read-only analysis pass. Set ONLY on ephemeral per-pass db
    /// clones (the batch body/class passes) via [`freeze_workspace_index`];
    /// the canonical `self.db` clone always leaves this `None`.
    ///
    /// When `Some`, `find_class_like` / `find_function` / `find_global_constant`
    /// **borrow** `&WorkspaceSymbolIndex` through it (`frozen_workspace_index`)
    /// instead of calling `workspace_index(db)`, which clones the singleton's
    /// three `Arc<FxHashMap>`s on every call — cross-core atomic refcount
    /// traffic that makes the parallel body pass scale *negatively*. The
    /// borrow moves the Arc refcount only once per worker (at `map_with`
    /// clone), so the hot path is atomic-free.
    ///
    /// Correct by construction: only the owner writes the index, and a write
    /// cancels in-flight passes, so a frozen read always equals the live
    /// `workspace_index(db)` it replaces. On-demand loads never touch it.
    ///
    /// Holds the singleton **handle** alongside the snapshot so the borrow path
    /// can register a salsa dependency by reading `handle.revision(db)` (a
    /// `Copy` field, no map clone) — see [`MirDatabase::frozen_workspace_index`].
    /// The handle is cached here (not re-read from `workspace_symbol_index_input`
    /// per call) so the hot path takes no `parking_lot` read-lock either.
    frozen_index: Option<(
        crate::db::WorkspaceSymbolIndexSingleton,
        Arc<crate::db::WorkspaceSymbolIndex>,
    )>,
    /// Pass-scoped subtype-check cache, set alongside `frozen_index` on the
    /// ephemeral body-pass clone and shared across rayon workers. `None` on the
    /// canonical / open-file db. See [`crate::db::SubtypeCache`] and
    /// [`MirDatabase::subtype_cache`].
    subtype_cache: Option<Arc<crate::db::SubtypeCache>>,
    /// Files whose text changed through a plain mirror write while the
    /// symbol-index singleton exists — mutations that bypass `ingest_file`'s
    /// incremental index maintenance (watcher-driven external edits, bulk
    /// re-mirrors). Drained by `AnalysisSession::settle_workspace_index`
    /// before index-consuming queries; the singleton may be stale for exactly
    /// these files until then.
    pending_index_files: Arc<parking_lot::RwLock<rustc_hash::FxHashSet<Arc<str>>>>,
    /// Executions of the tracked `workspace_symbol_index` fallback (the
    /// O(all-files) walk the singleton exists to avoid). Diagnostic only —
    /// hosts assert warm-started sessions keep this at zero.
    workspace_index_walks: Arc<std::sync::atomic::AtomicU64>,
    /// Analysis-path counters shared across clones; see [`crate::db::WorkCounts`].
    work_counts: Arc<crate::db::WorkCounts>,
    /// Monotonic counter of subtype-edge mutations — class-like edge
    /// commits/clears ([`Self::set_file_class_edges`]) and anonymous-class
    /// `impl:` posting commits. These mutate query-visible
    /// state off-salsa, so the session's revision-keyed memo caches include
    /// this epoch in their keys: a result cached before an edge lands
    /// (e.g. a member-references hierarchy fan-out) must not outlive it
    /// within one salsa revision. Unchanged recommits don't bump.
    subtype_edges_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// See [`Self::defer_revision_bumps`].
    revision_bump_deferral: RevisionBumpDeferral,
    /// Per-clone memo for `Fqcn` interning and per-file `use`-import maps —
    /// see [`NameResolutionCache`].
    name_resolution_cache: NameResolutionCache,
}

type ClassImportsCacheEntry = (Arc<str>, Arc<FxHashMap<Name, Name>>);

#[derive(Default)]
struct NameResolutionCacheInner {
    revision: Option<salsa::Revision>,
    class_imports: Option<ClassImportsCacheEntry>,
    fqcn_ids: FxHashMap<Name, salsa::Id>,
}

impl NameResolutionCacheInner {
    /// Drop all entries if the db has been written to since they were
    /// cached — a stale entry would otherwise silently outlive the input
    /// change that invalidated it.
    fn reset_if_stale(&mut self, current: salsa::Revision) {
        if self.revision != Some(current) {
            self.class_imports = None;
            self.fqcn_ids.clear();
            self.revision = Some(current);
        }
    }
}

/// Per-clone memo for two salsa reads that dominate name resolution's
/// dispatch cost: `Fqcn` interning (`#[salsa::interned]`, hit once per
/// distinct class name touched in a pass) and a file's `use`-import map
/// (`#[salsa::tracked] collect_file_definitions`, re-fetched by
/// `resolve_name` on **every** class-name reference even though it cannot
/// change mid-pass). A hit skips the full dispatch (hash the key, probe the
/// memo table, record a `QueryEdge`), so the calling query records no
/// dependency on the answer. That's sound for `Fqcn` ids because the struct
/// is never collected, and for imports while every caller resolves names in
/// the file it analyzes, so it already depends on that file's text.
///
/// Keyed defensively by [`salsa::plumbing::current_revision`] — salsa's own
/// global "some input changed" counter, a plain field read — rather than
/// relying on every caller re-cloning `MirDbStorage` per pass. This makes
/// the cache correct even if a caller reuses one clone across edits, not
/// just the batch pipeline's per-pass fresh `snapshot_db()` clone.
///
/// `Clone` resets to empty, mirroring [`PendingRefLocs`]: a worker clone
/// starts cold rather than inheriting another clone's cached entries.
struct NameResolutionCache(Mutex<NameResolutionCacheInner>);

impl Default for NameResolutionCache {
    fn default() -> Self {
        Self(Mutex::new(NameResolutionCacheInner::default()))
    }
}

impl Clone for NameResolutionCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// A [`MirDbStorage::on_demand_files`] entry.
#[derive(Clone, Copy)]
struct OnDemandFile {
    file: SourceFile,
    /// Durability the text was last set at; an owner write asking for more
    /// raises it (see [`MirDbStorage::upsert_source_file_with_durability`]).
    durability: salsa::Durability,
}

/// On-demand reads that found nothing at `revision`. Any input write can
/// make a path loadable, so a newer revision drops the set.
#[derive(Default)]
struct OnDemandMisses {
    revision: Option<salsa::Revision>,
    paths: HashSet<Arc<str>>,
}

impl OnDemandMisses {
    fn contains(&self, revision: salsa::Revision, path: &str) -> bool {
        self.revision == Some(revision) && self.paths.contains(path)
    }

    fn insert(&mut self, revision: salsa::Revision, path: &str) {
        if self.revision != Some(revision) {
            self.revision = Some(revision);
            self.paths.clear();
        }
        self.paths.insert(Arc::from(path));
    }
}

/// Open [`MirDbStorage::defer_revision_bumps`] scopes, and whether a bump
/// requested inside them is still owed.
#[derive(Clone, Copy, Default)]
struct RevisionBumpDeferral {
    depth: usize,
    owed: bool,
}

/// Resolver-related state held outside salsa storage. Wrapped in a
/// `parking_lot::RwLock` so `MirDbStorage::clone()` (cheap for parallel readers)
/// shares one slot rather than copying.
#[derive(Default)]
struct ResolverState {
    /// Created in [`MirDbStorage::default`], so a lookup run before any
    /// resolver is attached still depends on it.
    config: Option<ResolverConfig>,
    /// Currently active resolver. `None` for sessions configured without
    /// PSR-4 / classmap support.
    resolver: Option<Arc<dyn crate::ClassResolver>>,
    /// Reads the text of files a resolver maps to. `None` disables on-demand
    /// loading of resolver-mapped files.
    source_provider: Option<Arc<dyn crate::SourceProvider>>,
}

impl Default for MirDbStorage {
    fn default() -> Self {
        let path_interner = Arc::<crate::db::PathInterner>::default();
        let mut db = Self {
            storage: salsa::Storage::default(),
            ref_index: Arc::new(Mutex::new(crate::db::ref_index::RefIndex::with_paths(
                Arc::clone(&path_interner),
            ))),
            path_interner,
            ref_index_locks: Arc::default(),
            subtype_index: Arc::default(),
            class_mentions: Arc::default(),
            pending_ref_locs: PendingRefLocs::default(),
            source_files: Arc::default(),
            deleted_files: Arc::default(),
            on_demand_files: Arc::default(),
            on_demand_adopted: 0,
            on_demand_unobserved: Arc::default(),
            on_demand_misses: Arc::default(),
            resolver_state: Arc::default(),
            workspace_revision_input: None,
            workspace_revision_counter: Arc::default(),
            user_stub_paths: Arc::default(),
            php_version: Arc::new(parking_lot::RwLock::new(Arc::from("8.2"))),
            memoize_method_call_results: Arc::default(),
            taint_analysis: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            public_api_taint: Arc::default(),
            cli_input_taint: Arc::default(),
            stored_taint: Arc::default(),
            frameworks_override: Arc::new(std::sync::atomic::AtomicU16::new(u16::MAX)),
            detected_frameworks: Arc::default(),
            framework_marks: Arc::default(),
            compress_sources: Arc::default(),
            forbidden_functions: Arc::new(parking_lot::RwLock::new(Arc::from([]))),
            analyze_config_input: Arc::default(),
            stub_cache: Arc::default(),
            parse_cache: Arc::default(),
            batch_asts: Arc::default(),
            workspace_symbol_index_input: Arc::default(),
            file_decl_snapshots: Arc::default(),
            frozen_index: None,
            subtype_cache: None,
            pending_index_files: Arc::default(),
            workspace_index_walks: Arc::default(),
            work_counts: Arc::default(),
            subtype_edges_epoch: Arc::default(),
            revision_bump_deferral: RevisionBumpDeferral::default(),
            name_resolution_cache: NameResolutionCache::default(),
        };
        // Created up front so `workspace_symbol_index` always reads it: a
        // query run before any file is added would otherwise memoize an empty
        // result with no dependency to invalidate it.
        db.workspace_revision_input = Some(WorkspaceRevision::new(&db, 0));
        let resolver_config = ResolverConfig::new(&db, 0);
        db.resolver_state.write().config = Some(resolver_config);
        db
    }
}

#[salsa::db]
impl salsa::Database for MirDbStorage {}

impl MirDbStorage {
    fn active_ns_block(&self, file: &str) -> Option<mir_codebase::NamespaceBlock> {
        crate::db::ns_scope::active_block(file, || self.file_namespace_blocks(file))
    }
}

#[salsa::db]
impl MirDatabase for MirDbStorage {
    fn php_version_str(&self) -> Arc<str> {
        self.php_version.read().clone()
    }

    fn memoize_method_call_results(&self) -> bool {
        *self.analyze_config().memoize_method_call_results(self)
    }

    fn taint_analysis(&self) -> bool {
        self.taint_analysis
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn public_api_taint(&self) -> bool {
        self.public_api_taint
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn cli_input_taint(&self) -> bool {
        self.cli_input_taint
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn stored_taint(&self) -> bool {
        self.stored_taint.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn frameworks(&self) -> crate::frameworks::FrameworkSet {
        use std::sync::atomic::Ordering::Relaxed;
        let bits = u8::try_from(self.frameworks_override.load(Relaxed))
            .unwrap_or_else(|_| self.detected_frameworks.load(Relaxed));
        crate::frameworks::FrameworkSet::from_bits(bits)
    }

    fn is_forbidden_function(&self, name: &str) -> bool {
        self.analyze_config()
            .forbidden_functions(self)
            .iter()
            .any(|f| f.eq_ignore_ascii_case(name))
    }

    fn note_workspace_index_walk(&self) {
        self.count_workspace_index_walk();
    }

    fn note_work(&self, work: crate::db::Work, n: u64) {
        self.work_counts.add(work, n);
    }

    fn file_namespace(&self, file: &str) -> Option<Arc<str>> {
        if let Some(block) = self.active_ns_block(file) {
            return block.namespace;
        }
        let sf = self.lookup_source_file(file)?;
        crate::db::file_name_scope(self, sf).namespace.clone()
    }

    fn file_namespace_blocks(&self, file: &str) -> Arc<[mir_codebase::NamespaceBlock]> {
        let Some(sf) = self.lookup_source_file(file) else {
            return Arc::default();
        };
        Arc::clone(&crate::db::file_name_scope(self, sf).namespace_blocks)
    }

    fn file_function_imports(&self, file: &str) -> Arc<HashMap<Name, Name>> {
        if let Some(block) = self.active_ns_block(file) {
            return block.function_imports;
        }
        let Some(sf) = self.lookup_source_file(file) else {
            return Arc::new(HashMap::default());
        };
        Arc::clone(&crate::db::file_name_scope(self, sf).function_imports)
    }

    fn file_const_imports(&self, file: &str) -> Arc<HashMap<Name, Name>> {
        if let Some(block) = self.active_ns_block(file) {
            return block.const_imports;
        }
        let Some(sf) = self.lookup_source_file(file) else {
            return Arc::new(HashMap::default());
        };
        Arc::clone(&crate::db::file_name_scope(self, sf).const_imports)
    }

    fn file_class_imports(&self, file: &str) -> Arc<HashMap<Name, Name>> {
        if let Some(block) = self.active_ns_block(file) {
            return block.class_imports;
        }
        let mut cache = self.name_resolution_cache.0.lock();
        cache.reset_if_stale(salsa::plumbing::current_revision(self));
        if let Some((cached_file, imports)) = cache.class_imports.as_ref() {
            if cached_file.as_ref() == file {
                return imports.clone();
            }
        }
        let Some(sf) = self.lookup_source_file(file) else {
            return Arc::new(HashMap::default());
        };
        let imports = Arc::clone(&crate::db::file_name_scope(self, sf).class_imports);
        cache.class_imports = Some((Arc::from(file), imports.clone()));
        imports
    }

    fn cached_fqcn_id(&self, name: Name) -> Option<salsa::Id> {
        let mut cache = self.name_resolution_cache.0.lock();
        cache.reset_if_stale(salsa::plumbing::current_revision(self));
        cache.fqcn_ids.get(&name).copied()
    }

    fn cache_fqcn_id(&self, name: Name, id: salsa::Id) {
        let mut cache = self.name_resolution_cache.0.lock();
        cache.reset_if_stale(salsa::plumbing::current_revision(self));
        cache.fqcn_ids.insert(name, id);
    }

    fn global_var_type(&self, name: &str) -> Option<Type> {
        crate::db::workspace_global_vars(self).0.get(name).cloned()
    }

    fn file_import_snapshots(&self) -> Vec<crate::db::FileImportSnapshot> {
        self.source_files
            .iter()
            .map(|(path, &sf)| {
                let slice = &crate::db::collect_file_definitions(self, sf).slice;
                let imports = [
                    Arc::clone(&slice.class_imports),
                    Arc::clone(&slice.function_imports),
                    Arc::clone(&slice.const_imports),
                ];
                (path.clone(), imports)
            })
            .collect()
    }

    fn symbol_defining_file(&self, symbol: &str) -> Option<Arc<str>> {
        let loc = crate::db::symbol_loc(self, symbol)?;
        Some(loc.file().path(self).clone())
    }

    fn symbol_referencers_of(&self, symbol_key: &str) -> Vec<Arc<str>> {
        self.locked_ref_index().referencers_of(symbol_key)
    }

    fn record_reference_location(&self, loc: RefLoc) {
        let mut frames = self.pending_ref_locs.0.lock();
        frames
            .last_mut()
            .expect("PendingRefLocs base frame always present")
            .push(loc);
    }

    fn take_pending_ref_locs(&self) -> Vec<RefLoc> {
        let mut frames = self.pending_ref_locs.0.lock();
        std::mem::take(
            frames
                .last_mut()
                .expect("PendingRefLocs base frame always present"),
        )
    }

    fn push_ref_loc_frame(&self) {
        self.pending_ref_locs.0.lock().push(Vec::new());
    }

    fn pop_ref_loc_frame(&self) -> Vec<RefLoc> {
        let mut frames = self.pending_ref_locs.0.lock();
        if frames.len() > 1 {
            frames.pop().expect("len checked above")
        } else {
            // Unbalanced pop: drain the base frame instead of removing it,
            // preserving the invariant that the base frame always exists.
            std::mem::take(
                frames
                    .last_mut()
                    .expect("PendingRefLocs base frame always present"),
            )
        }
    }

    fn extract_file_reference_locations(&self, file: &str) -> Vec<(Arc<str>, u32, u16, u16)> {
        let Some(file_no) = self.lookup_path(file) else {
            return Vec::new();
        };
        self.locked_ref_index().file_locations(file_no)
    }

    fn reference_locations(&self, symbol: &str) -> Vec<(Arc<str>, u32, u16, u16)> {
        self.locked_ref_index().locations_of(symbol)
    }

    fn has_reference(&self, symbol: &str) -> bool {
        self.locked_ref_index().has_reference(symbol)
    }

    fn for_each_reference(&self, visit: &mut crate::db::ref_index::ReferenceVisitor<'_>) {
        self.locked_ref_index().for_each_symbol(visit);
    }

    fn clear_file_references(&self, file: &str) {
        let Some(file_no) = self.lookup_path(file) else {
            return;
        };
        self.locked_ref_index().clear_file(file_no);
    }

    fn all_reference_location_pairs(&self) -> Vec<(Arc<str>, Arc<str>)> {
        self.locked_ref_index().all_pairs()
    }

    fn file_referenced_symbols(&self, file: &str) -> Vec<Arc<str>> {
        let Some(file_no) = self.lookup_path(file) else {
            return Vec::new();
        };
        self.locked_ref_index().symbols_referenced_by(file_no)
    }

    fn lookup_source_file(&self, path: &str) -> Option<SourceFile> {
        self.source_files
            .get(path)
            .copied()
            .or_else(|| self.on_demand_file(path))
    }

    fn load_on_demand(
        &self,
        path: &str,
        durability: salsa::Durability,
        text: &dyn Fn() -> Option<Arc<str>>,
    ) -> Option<SourceFile> {
        if let Some(sf) = self.lookup_source_file(path) {
            return Some(sf);
        }
        if self.deleted_files.contains(path) {
            return None;
        }
        let revision = self.current_revision();
        if self.on_demand_misses.lock().contains(revision, path) {
            return None;
        }
        // Read before locking, so a slow host read stalls no other loader.
        let Some(text) = text() else {
            self.on_demand_misses.lock().insert(revision, path);
            return None;
        };
        let text = self.pack_source(text);
        let mut on_demand = self.on_demand_files.write();
        // A racing loader may have registered `path` during the read; every
        // reader must share its handle.
        if let Some(entry) = on_demand.get(path) {
            return Some(entry.file);
        }
        let path: Arc<str> = Arc::from(path);
        let file = SourceFile::builder(path.clone(), text)
            .durability(durability)
            .new(self);
        on_demand.insert(path.clone(), OnDemandFile { file, durability });
        drop(on_demand);
        // Stubs ship with the binary, whose identity already keys the cache.
        if !crate::stubs::is_stub_path(&path) {
            self.on_demand_unobserved.lock().push(path.clone());
        }
        self.mark_index_pending(&path);
        Some(file)
    }

    fn source_provider(&self) -> Option<Arc<dyn crate::SourceProvider>> {
        let _ = self.resolver_config().revision(self);
        self.resolver_state.read().source_provider.clone()
    }

    fn analyze_config(&self) -> crate::db::AnalyzeFileInput {
        if let Some(cfg) = *self.analyze_config_input.read() {
            return cfg;
        }
        let mut slot = self.analyze_config_input.write();
        // Double-checked: another clone may have created it between locks.
        if let Some(cfg) = *slot {
            return cfg;
        }
        let cfg = crate::db::AnalyzeFileInput::new(
            self,
            self.php_version.read().clone(),
            self.memoize_method_call_results
                .load(std::sync::atomic::Ordering::Relaxed),
            self.forbidden_functions.read().clone(),
        );
        *slot = Some(cfg);
        cfg
    }

    fn resolver_config(&self) -> ResolverConfig {
        self.resolver_state
            .read()
            .config
            .expect("created in MirDbStorage::default")
    }

    fn current_resolver(&self) -> Option<Arc<dyn crate::ClassResolver>> {
        let _ = self.resolver_config().revision(self);
        self.resolver_state.read().resolver.clone()
    }

    fn workspace_revision(&self) -> WorkspaceRevision {
        self.workspace_revision_input
            .expect("created in MirDbStorage::default")
    }

    fn workspace_symbol_index_singleton(&self) -> Option<crate::db::WorkspaceSymbolIndexSingleton> {
        *self.workspace_symbol_index_input.read()
    }

    fn frozen_workspace_index(&self) -> Option<&crate::db::WorkspaceSymbolIndex> {
        let (handle, index) = self.frozen_index.as_ref()?;
        // Register a salsa dependency on the workspace index BEFORE the caller's
        // map lookup (and unconditionally, so even a miss — a negative result —
        // carries the dep). Reading the `Copy` `revision` field is a real input
        // read that joins the active tracked query's dep set, but clones no maps.
        // This is what keeps `class_ancestors_by_fqcn` & friends correct across
        // a mid-run index mutation while still avoiding the per-call Arc clones.
        let _ = handle.revision(self);
        Some(index.as_ref())
    }

    fn subtype_cache(&self) -> Option<&crate::db::SubtypeCache> {
        self.subtype_cache.as_deref()
    }

    fn all_source_files(&self) -> Vec<SourceFile> {
        let _ = self.workspace_revision().revision(self);
        self.source_files.values().copied().collect()
    }

    fn user_stub_source_files(&self) -> Vec<SourceFile> {
        let _ = self.workspace_revision().revision(self);
        let user_paths = self.user_stub_paths.read();
        self.source_files
            .iter()
            .filter(|(path, _)| user_paths.contains(path.as_ref()))
            .map(|(_, &sf)| sf)
            .collect()
    }

    fn is_user_stub_source_file(&self, file: SourceFile) -> bool {
        let path = file.path(self);
        self.user_stub_paths.read().contains(path.as_ref())
            && self.source_files.get(path.as_ref()) == Some(&file)
    }

    fn stub_cache(&self) -> Option<Arc<crate::stub_cache::StubSliceCache>> {
        self.stub_cache.read().clone()
    }

    fn parse_cache(&self) -> Arc<crate::parse_cache::ParseCache> {
        self.parse_cache.clone()
    }

    fn batch_parse(
        &self,
        path: &str,
        text: &str,
        version: crate::PhpVersion,
    ) -> Option<Arc<crate::recursion::GuardedParse>> {
        let lazy = {
            let asts = self.batch_asts.read();
            let ast = asts.get(path)?;
            (ast.version == version && ast.source.as_ref() == text)
                .then(|| Arc::clone(&ast.parsed))?
        };
        Some(Arc::clone(lazy.get()))
    }
}

pub(crate) struct BatchAst {
    pub source: Arc<str>,
    pub version: crate::PhpVersion,
    pub parsed: Arc<crate::recursion::LazyParse>,
}

type BatchAsts = FxHashMap<Arc<str>, BatchAst>;

impl MirDbStorage {
    pub(crate) fn set_batch_asts(&self, asts: BatchAsts) {
        *self.batch_asts.write() = asts;
    }
}

impl MirDbStorage {
    /// The single gateway to the reference index's postings: every lock is
    /// counted so hosts can assert the index stays untouched on their hot
    /// paths. Resolving a path to its id ([`Self::lookup_path`]) is not a
    /// posting access and takes no lock here.
    pub fn locked_ref_index(&self) -> parking_lot::MutexGuard<'_, crate::db::ref_index::RefIndex> {
        self.ref_index_locks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.ref_index.lock()
    }

    /// The id for `path`, assigned on first sight and stable for the life of
    /// this database and its clones.
    pub fn intern_path(&self, path: &Arc<str>) -> crate::db::FileNo {
        self.path_interner.intern(path)
    }

    /// The id for `path`, if it has been interned.
    pub fn lookup_path(&self, path: &str) -> Option<crate::db::FileNo> {
        self.path_interner.lookup(path)
    }

    /// The path an id was assigned to. Panics if the id is invalid.
    pub fn path_of(&self, file: crate::db::FileNo) -> Arc<str> {
        self.path_interner.path_of(file)
    }

    /// Times the reference index has been locked (all clones combined).
    pub fn ref_index_lock_count(&self) -> u64 {
        self.ref_index_locks
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Wire a disk-backed stub cache into this db so `collect_file_definitions`
    /// can skip reparsing on cache hits. Called by `AnalyzerDb::attach_cache_dir`.
    pub fn set_stub_cache(&self, cache: Arc<crate::stub_cache::StubSliceCache>) {
        *self.stub_cache.write() = Some(cache);
    }

    /// Store a pre-computed `StubSlice` and its issues for a given content
    /// hash + PHP version so that `collect_file_definitions_uncached` can
    /// skip re-parsing files already processed by `collect_and_ingest_file`
    /// in the same session — and still return the correct issues on that hit.
    pub fn prime_parse_cache(
        &self,
        hash: [u8; 32],
        php_v: u8,
        slice: Arc<StubSlice>,
        issues: Arc<Vec<mir_issues::Issue>>,
    ) {
        self.parse_cache.insert(hash, php_v, slice, issues);
    }

    /// Snapshot the current workspace symbol index into this db clone's
    /// borrow-only `frozen_index`, so a subsequent read-only analysis pass can
    /// **borrow** the index per `find_class_like` call instead of cloning the
    /// singleton's three `Arc<FxHashMap>`s on every lookup.
    ///
    /// Call this only on an ephemeral per-pass clone, after the pass's last
    /// index write. The long-lived owner db must stay unfrozen: it outlives
    /// its own index writes.
    pub fn freeze_workspace_index(&mut self) {
        // Only freeze the index when the singleton is populated: the borrow path
        // anchors its salsa dep on the singleton's `revision` field. With no
        // singleton (e.g. unit-test dbs that never rebuild), leave `frozen_index`
        // None so callers fall back to the live `workspace_index(db)`.
        if let Some(handle) = self.workspace_symbol_index_singleton() {
            let index = handle.index(self).clone();
            self.frozen_index = Some((handle, Arc::new(index)));
        }
        // Sound with or without the singleton: it relies only on the class
        // graph staying fixed for the pass, as the frozen index does.
        self.subtype_cache = Some(Arc::new(crate::db::SubtypeCache::default()));
    }

    /// Rebuild the `WorkspaceSymbolIndexSingleton` salsa input from scratch.
    ///
    /// Iterates every registered `SourceFile`, calls `collect_file_declarations`
    /// on each (salsa-memoized — cheap after Parse-1 primes the caches), builds
    /// a fresh `WorkspaceSymbolIndex`, and sets it on the singleton input with
    /// `Durability::HIGH`. Lookups read it through per-name `indexed_*_loc`
    /// projections: body edits leave it untouched, and a write re-runs only
    /// those projections, backdating every name whose location didn't change.
    ///
    /// Also updates `file_decl_snapshots` so `file_declarations_changed` can
    /// quickly detect whether a subsequent edit changed any declared names.
    ///
    /// **Must be called outside any tracked-query context** (it sets a salsa
    /// input field).  Typical call sites: end of `collect_definitions`, end of
    /// `AnalysisSession::rebuild_workspace_symbol_index`, and after any
    /// `ingest_file` that detects a declaration change.
    pub fn rebuild_workspace_symbol_index(&mut self) {
        use crate::db::{build_workspace_symbol_index, collect_file_declarations, SymbolLoc};
        self.adopt_on_demand_files();
        let files = self.all_source_files();
        let user_stubs: std::collections::HashSet<_> =
            self.user_stub_source_files().into_iter().collect();

        let mut class_like: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
        let mut functions: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
        let mut constants: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
        let mut class_like_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
        let mut function_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
        let mut constant_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
        let mut new_snapshots: FxHashMap<SourceFile, crate::db::FileDeclarations> =
            FxHashMap::default();

        // Files registered since the last rebuild (lazy-loaded classes, on-demand
        // reads) have no declarations memo yet; computing them in the serial
        // loop below would parse and collect each one on this thread.
        {
            use rayon::prelude::*;
            files.par_iter().for_each_with(self.clone(), |db, &file| {
                let _ = collect_file_declarations(&*db as &dyn MirDatabase, file);
            });
        }

        let db: &dyn MirDatabase = &*self;
        for &file in &files {
            let decls = collect_file_declarations(db, file);
            for decl in decls.class_like() {
                crate::db::workspace::insert_symbol(
                    &mut class_like,
                    &mut class_like_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            for decl in decls.functions() {
                crate::db::workspace::insert_symbol(
                    &mut functions,
                    &mut function_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            for decl in decls.constants() {
                crate::db::workspace::insert_symbol(
                    &mut constants,
                    &mut constant_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            new_snapshots.insert(file, decls.clone());
        }

        *self.file_decl_snapshots.write() = new_snapshots;
        self.add_class_mention_names(class_like.keys().map(|k| k.as_str()));

        let new_index = build_workspace_symbol_index(
            class_like,
            functions,
            constants,
            class_like_collisions,
            function_collisions,
            constant_collisions,
        );
        self.set_workspace_index(new_index);
    }

    /// Commit a freshly-built [`WorkspaceSymbolIndex`] onto the singleton
    /// input (creating it on first call), at `Durability::HIGH`. Skips the
    /// write when the new index has the same contents as the existing one.
    fn set_workspace_index(&mut self, new_index: crate::db::WorkspaceSymbolIndex) {
        use crate::db::WorkspaceSymbolIndexSingleton;
        use salsa::Setter as _;
        let existing = *self.workspace_symbol_index_input.read();
        match existing {
            Some(s) => {
                let old = s.index(self);
                if !old.same_contents(&new_index) {
                    // Bump `revision` in lockstep with `index` so frozen-path
                    // readers (which anchor on `revision` to avoid cloning the
                    // maps) are invalidated exactly when the index changes.
                    let next = s.revision(self).wrapping_add(1);
                    s.set_index(self)
                        .with_durability(salsa::Durability::HIGH)
                        .to(new_index);
                    s.set_revision(self)
                        .with_durability(salsa::Durability::HIGH)
                        .to(next);
                }
            }
            None => {
                let s = WorkspaceSymbolIndexSingleton::builder(new_index, 0)
                    .durability(salsa::Durability::HIGH)
                    .new(self);
                *self.workspace_symbol_index_input.write() = Some(s);
                // Lookups memoized before this read the fallback walk, which
                // is keyed on the workspace revision, not on the singleton.
                self.advance_workspace_revision();
            }
        }
    }

    /// Build the workspace symbol index from **precomputed** per-file
    /// declarations — no `collect_file_declarations` (no parse) runs here, so
    /// the write is just map construction; the caller computes `decls` on a
    /// snapshot. Used by [`crate::AnalysisSession::index_batch`] to seed the
    /// singleton.
    pub fn build_workspace_index_from_decls(
        &mut self,
        decls: Vec<(SourceFile, crate::db::FileDeclarations)>,
    ) {
        use crate::db::SymbolLoc;
        let user_stubs: std::collections::HashSet<_> =
            self.user_stub_source_files().into_iter().collect();
        let mut class_like: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
        let mut functions: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
        let mut constants: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
        let mut class_like_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
        let mut function_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
        let mut constant_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
        let mut snaps = FxHashMap::default();
        let db: &dyn MirDatabase = &*self;
        for (file, d) in &decls {
            for decl in d.class_like() {
                crate::db::workspace::insert_symbol(
                    &mut class_like,
                    &mut class_like_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            for decl in d.functions() {
                crate::db::workspace::insert_symbol(
                    &mut functions,
                    &mut function_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            for decl in d.constants() {
                crate::db::workspace::insert_symbol(
                    &mut constants,
                    &mut constant_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            snaps.insert(*file, d.clone());
        }
        self.add_class_mention_names(class_like.keys().map(|k| k.as_str()));
        *self.file_decl_snapshots.write() = snaps;
        let new_index = crate::db::build_workspace_symbol_index(
            class_like,
            functions,
            constants,
            class_like_collisions,
            function_collisions,
            constant_collisions,
        );
        self.set_workspace_index(new_index);
        // Files loaded on demand after `decls` were collected are queued now
        // that the singleton exists.
        self.adopt_on_demand_files();
    }

    /// Merge per-file declarations the caller already collected into the
    /// singleton, skipping files already in `file_decl_snapshots`. Before the
    /// singleton exists, only records their snapshots.
    pub fn merge_precomputed_into_workspace_index(
        &mut self,
        decls: &[(SourceFile, crate::db::FileDeclarations)],
    ) {
        let mention_keys: Vec<Name> = decls
            .iter()
            .flat_map(|(_, d)| d.class_like().map(|decl| decl.lookup_key()))
            .collect();
        self.add_class_mention_names(mention_keys.iter().map(|key| key.as_str()));
        let Some(singleton) = *self.workspace_symbol_index_input.read() else {
            let mut snaps = self.file_decl_snapshots.write();
            for (file, d) in decls {
                snaps.entry(*file).or_insert_with(|| d.clone());
            }
            return;
        };
        let user_stubs: std::collections::HashSet<_> =
            self.user_stub_source_files().into_iter().collect();
        let cur = singleton.index(self);
        let mut class_like = cur.class_like_map().clone();
        let mut functions = cur.function_map().clone();
        let mut constants = cur.constant_map().clone();
        let mut class_like_collisions: FxHashMap<Name, Vec<SymbolLoc>> = cur
            .class_like_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let mut function_collisions: FxHashMap<Name, Vec<SymbolLoc>> = cur
            .function_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let mut constant_collisions: FxHashMap<Name, Vec<SymbolLoc>> = cur
            .constant_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let db: &dyn MirDatabase = &*self;
        {
            let mut snaps = self.file_decl_snapshots.write();
            for (file, d) in decls {
                if snaps.contains_key(file) {
                    continue;
                }
                for decl in d.class_like() {
                    crate::db::workspace::insert_symbol(
                        &mut class_like,
                        &mut class_like_collisions,
                        decl.lookup_key(),
                        decl.loc,
                        db,
                        &user_stubs,
                    );
                }
                for decl in d.functions() {
                    crate::db::workspace::insert_symbol(
                        &mut functions,
                        &mut function_collisions,
                        decl.lookup_key(),
                        decl.loc,
                        db,
                        &user_stubs,
                    );
                }
                for decl in d.constants() {
                    crate::db::workspace::insert_symbol(
                        &mut constants,
                        &mut constant_collisions,
                        decl.lookup_key(),
                        decl.loc,
                        db,
                        &user_stubs,
                    );
                }
                snaps.insert(*file, d.clone());
            }
        }
        let new_index = crate::db::build_workspace_symbol_index(
            class_like,
            functions,
            constants,
            class_like_collisions,
            function_collisions,
            constant_collisions,
        );
        self.set_workspace_index(new_index);
    }

    /// Incrementally update the singleton for ONE edited file: subtract its old
    /// declarations (from `file_decl_snapshots`) and add its new ones.
    ///
    /// Returns `true` if the update was applied incrementally. Returns `false`
    /// — having made **no** mutation — when subtraction is ambiguous (a removed
    /// name is still declared by another file and this file was the winning
    /// entry, so the replacement loc is unknown); the caller must then call
    /// [`Self::rebuild_workspace_symbol_index`].
    ///
    /// Also returns `false` if no singleton exists yet (nothing to update).
    pub fn update_workspace_index_for_file(
        &mut self,
        file: SourceFile,
        new_decls: crate::db::FileDeclarations,
    ) -> bool {
        use crate::db::SymbolLoc;
        let Some(singleton) = *self.workspace_symbol_index_input.read() else {
            return false;
        };
        let user_stubs: std::collections::HashSet<_> =
            self.user_stub_source_files().into_iter().collect();
        let old_decls = self.file_decl_snapshots.read().get(&file).cloned();

        let mention_keys: Vec<Name> = new_decls
            .class_like()
            .map(|decl| decl.lookup_key())
            .collect();
        self.add_class_mention_names(mention_keys.iter().map(|key| key.as_str()));
        if old_decls
            .as_ref()
            .is_some_and(|snapshot| snapshot == &new_decls)
        {
            return true;
        }

        let cur = singleton.index(self);
        let mut class_like = cur.class_like_map().clone();
        let mut functions = cur.function_map().clone();
        let mut constants = cur.constant_map().clone();
        let mut class_like_collisions: FxHashMap<Name, Vec<SymbolLoc>> = cur
            .class_like_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let mut function_collisions: FxHashMap<Name, Vec<SymbolLoc>> = cur
            .function_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let mut constant_collisions: FxHashMap<Name, Vec<SymbolLoc>> = cur
            .constant_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();

        let db: &dyn MirDatabase = &*self;
        if let Some(old) = &old_decls {
            for decl in old.class_like() {
                crate::db::workspace::remove_symbol(
                    &mut class_like,
                    &mut class_like_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            for decl in old.functions() {
                crate::db::workspace::remove_symbol(
                    &mut functions,
                    &mut function_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
            for decl in old.constants() {
                crate::db::workspace::remove_symbol(
                    &mut constants,
                    &mut constant_collisions,
                    decl.lookup_key(),
                    decl.loc,
                    db,
                    &user_stubs,
                );
            }
        }

        for decl in new_decls.class_like() {
            crate::db::workspace::insert_symbol(
                &mut class_like,
                &mut class_like_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stubs,
            );
        }
        for decl in new_decls.functions() {
            crate::db::workspace::insert_symbol(
                &mut functions,
                &mut function_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stubs,
            );
        }
        for decl in new_decls.constants() {
            crate::db::workspace::insert_symbol(
                &mut constants,
                &mut constant_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stubs,
            );
        }
        self.file_decl_snapshots
            .write()
            .insert(file, new_decls.clone());

        let new_index = crate::db::build_workspace_symbol_index(
            class_like,
            functions,
            constants,
            class_like_collisions,
            function_collisions,
            constant_collisions,
        );
        self.set_workspace_index(new_index);
        true
    }

    /// Whether `decls` matches the names recorded at the last index update.
    pub(crate) fn file_declarations_match(
        &self,
        file: SourceFile,
        decls: &crate::db::FileDeclarations,
    ) -> bool {
        self.file_decl_snapshots
            .read()
            .get(&file)
            .is_some_and(|old| old == decls)
    }

    /// Check whether the declared names in `file` differ from the last
    /// snapshot captured by `rebuild_workspace_symbol_index`.
    ///
    /// Returns `true` if the declarations changed (or the file is new) so
    /// the caller should call `rebuild_workspace_symbol_index`. Returns
    /// `false` if the names are identical (body-only edit) so the rebuild
    /// — and its HIGH-durability singleton set — can be skipped.
    ///
    /// Updates the snapshot for `file` when a change is detected.
    pub fn file_declarations_changed(&mut self, file: SourceFile) -> bool {
        let new_decls = {
            let db: &dyn MirDatabase = &*self;
            crate::db::collect_file_declarations(db, file).clone()
        };
        let mut snapshots = self.file_decl_snapshots.write();
        match snapshots.get(&file) {
            Some(old) if old == &new_decls => false,
            _ => {
                snapshots.insert(file, new_decls);
                true
            }
        }
    }

    /// Commit a batch of reference locations into the shared index in one
    /// lock acquisition.  Must be called serially after all parallel workers
    /// have dropped their db clones and returned their pending buffers.
    pub fn commit_reference_locations_batch(&self, locs: Vec<RefLoc>) {
        if locs.is_empty() {
            return;
        }
        if self.locked_ref_index().append_batch(locs) {
            self.bump_subtype_edges_epoch();
        }
    }

    /// Replace `file`'s reference locations wholesale (clear + append) in
    /// one lock acquisition. Use when `locs` is known to be the file's
    /// *complete* reference set — fresh `analyze_file` output or a
    /// disk-cache replay. Entries in `locs` belonging to other files (e.g.
    /// recorded by nested on-demand inference) are appended without
    /// clearing those files.
    pub fn set_file_reference_locations(&self, file: crate::db::FileNo, locs: Vec<RefLoc>) {
        if self.locked_ref_index().set_file_refs(file, locs) {
            self.bump_subtype_edges_epoch();
        }
    }

    /// Replace `file`'s class-like declarations in the subtype edge index.
    /// Also feeds the declared short names into the mention universe so the
    /// gate index can answer for them.
    pub fn set_file_class_edges(
        &self,
        file: crate::db::FileNo,
        entries: Vec<crate::db::subtype_index::SubtypeEntry>,
    ) {
        let file_path = self.path_of(file);
        self.add_class_mention_names(entries.iter().map(|e| e.fqcn.as_ref()));
        if self
            .subtype_index
            .lock()
            .set_file_classes(file, file_path, entries)
        {
            self.bump_subtype_edges_epoch();
        }
    }

    /// See the field doc on `subtype_edges_epoch`.
    pub fn subtype_edges_epoch(&self) -> u64 {
        self.subtype_edges_epoch
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn bump_subtype_edges_epoch(&self) {
        self.subtype_edges_epoch
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Register class-like FQCNs (any case/form) in the mention-name
    /// universe. Idempotent; bumps the universe epoch only for new names.
    pub fn add_class_mention_names<'a>(&self, fqcns: impl IntoIterator<Item = &'a str>) {
        let names: Vec<Name> = fqcns
            .into_iter()
            .map(|f| Name::new(crate::db::subtype_index::short_name_of(f)).ascii_lowercase())
            .collect();
        if names.is_empty() {
            return;
        }
        self.class_mentions.add_names(names);
    }

    /// Register arbitrary literal needles verbatim (no short-name
    /// stripping) in the same universe as [`Self::add_class_mention_names`]
    /// — for a caller whose needle isn't a declared symbol's bare short
    /// name (e.g. a fully-qualified literal). Idempotent; shares the same
    /// per-file scan and cache, so a file scanned for one answers the
    /// other for free.
    pub fn add_literal_mention_names<'a>(&self, needles: impl IntoIterator<Item = &'a str>) {
        let names: Vec<Name> = needles
            .into_iter()
            .map(|n| Name::new(n).ascii_lowercase())
            .collect();
        if names.is_empty() {
            return;
        }
        self.class_mentions.add_names(names);
    }

    /// Register needles matched as a raw substring — no word-boundary check
    /// — in the same universe as [`Self::add_literal_mention_names`]. For a
    /// needle that isn't itself a whole identifier (e.g. a call token like
    /// `->__construct`; see [`crate::db::ClassMentionIndex::add_raw_names`]
    /// for why the boundary check would reject it in real usage). Shares
    /// the same per-file scan and cache as every other admission path.
    pub fn add_raw_mention_needles<'a>(&self, needles: impl IntoIterator<Item = &'a str>) {
        let names: Vec<Name> = needles
            .into_iter()
            .map(|n| Name::new(n).ascii_lowercase())
            .collect();
        if names.is_empty() {
            return;
        }
        self.class_mentions.add_raw_names(names);
    }

    /// The whole-universe mention scanner for the current epoch. `None`
    /// while the universe is empty.
    pub fn class_mention_scanner(
        &self,
    ) -> Option<Arc<crate::db::class_mention_index::MentionScanner>> {
        self.class_mentions.scanner()
    }

    /// Mention scanner for passes that tolerate a slightly stale universe.
    pub fn class_mention_scanner_reusing_cached(
        &self,
    ) -> Option<Arc<crate::db::class_mention_index::MentionScanner>> {
        self.class_mentions.scanner_reusing_cached()
    }

    /// Resolve a gate needle against the mention universe. `None` when the
    /// name is unknown (callers keep the raw-scan path).
    pub fn prepare_class_mention_query(
        &self,
        needle: &str,
    ) -> Option<crate::db::class_mention_index::MentionQuery> {
        self.class_mentions.prepare_query(needle)
    }

    /// See [`crate::db::class_mention_index::ClassMentionIndex::answer`].
    pub fn class_mention_answer(
        &self,
        file: &str,
        q: &crate::db::class_mention_index::MentionQuery,
        current_text: &SourceText,
    ) -> Option<bool> {
        let file_no = self.lookup_path(file)?;
        self.class_mentions.answer(file_no, q, current_text)
    }

    /// Whether `file` already holds a mention scan of exactly `text` at
    /// `epoch` or newer.
    pub fn class_mentions_current(&self, file: &str, text: &SourceText, epoch: u64) -> bool {
        let Some(file_no) = self.lookup_path(file) else {
            return false;
        };
        self.class_mentions.is_current(file_no, text, epoch)
    }

    /// Record one file's mention-scan result.
    pub fn set_file_class_mentions(
        &self,
        file: &Arc<str>,
        text: &SourceText,
        epoch: u64,
        scan: crate::db::FileScan,
    ) {
        let file_no = self.intern_path(file);
        self.class_mentions
            .set_file(file_no, text.clone(), epoch, scan);
    }

    /// Drop `file`'s mention entry (file removed, or its text replaced —
    /// frees the entry's pinned `Arc<str>`).
    pub fn clear_file_class_mentions(&self, file: crate::db::FileNo) {
        self.class_mentions.clear_file(file);
    }

    /// Coverage/size counters for the mention index.
    pub fn class_mention_stats(&self) -> crate::db::class_mention_index::ClassMentionStats {
        self.class_mentions.stats()
    }

    /// Drop `file`'s class-like declarations from the subtype edge index.
    pub fn clear_file_class_edges(&self, file: &str) {
        let Some(file_no) = self.lookup_path(file) else {
            return;
        };
        if self.subtype_index.lock().clear_file(file_no) {
            self.bump_subtype_edges_epoch();
        }
    }

    /// Subtypes of `fqcn` from the maintained edge index: transitive, or only
    /// those naming it as a direct parent when `direct_only`.
    pub fn subtype_sites_of(
        &self,
        fqcn: &str,
        include_trait_users: bool,
        direct_only: bool,
    ) -> Vec<crate::db::subtype_index::SubtypeSite> {
        let index = self.subtype_index.lock();
        if direct_only {
            index.direct_subtypes_of(fqcn, include_trait_users)
        } else {
            index.subtypes_of(fqcn, include_trait_users)
        }
    }

    /// Whether `@since`/`@removed` in `path` name PHP versions: bundled and user stubs only.
    pub(crate) fn collects_for_php_version(&self, path: &str) -> bool {
        crate::stubs::is_stub_path(path) || self.user_stub_paths.read().contains(path)
    }

    pub(crate) fn user_stub_paths(&self) -> rustc_hash::FxHashSet<Arc<str>> {
        self.user_stub_paths.read().clone()
    }

    /// Mark a file path as a user-provided stub so `workspace_symbol_index`
    /// gives it priority over native stubs for the same symbol.
    pub fn register_user_stub_path(&self, path: Arc<str>) {
        self.user_stub_paths.write().insert(path);
    }

    /// Update the target PHP version for `@since`/`@removed` filtering in
    /// `collect_file_definitions`. Must be called before any stub files are
    /// registered so the salsa cache sees consistent results.
    pub fn set_php_version(&mut self, version: Arc<str>) {
        *self.php_version.write() = version.clone();
        // Write through to the AnalyzeFileInput singleton (if it has been
        // created) so tracked queries reading `cfg.php_version(db)` are
        // invalidated. Never hold the lock across the salsa setter.
        let existing = *self.analyze_config_input.read();
        if let Some(cfg) = existing {
            use salsa::Setter as _;
            cfg.set_php_version(self).to(version);
        }
    }

    /// Enable or disable memoized zero-arg method call results; see
    /// [`MirDatabase::memoize_method_call_results`].
    pub fn set_memoize_method_call_results(&mut self, enabled: bool) {
        self.memoize_method_call_results
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        let existing = *self.analyze_config_input.read();
        if let Some(cfg) = existing {
            use salsa::Setter as _;
            cfg.set_memoize_method_call_results(self).to(enabled);
        }
    }

    /// Enable or disable taint tracking; see [`MirDatabase::taint_analysis`].
    /// Takes effect for analyses started afterwards, not for memoized results.
    pub fn set_taint_analysis(&mut self, enabled: bool) {
        self.taint_analysis
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Name the active frameworks instead of detecting them; see [`MirDatabase::frameworks`].
    pub fn set_frameworks(&mut self, frameworks: Option<crate::frameworks::FrameworkSet>) {
        let bits = frameworks.map_or(u16::MAX, |set| u16::from(set.bits()));
        self.frameworks_override
            .store(bits, std::sync::atomic::Ordering::Relaxed);
    }

    /// Treat stored data as tainted; see [`MirDatabase::stored_taint`].
    pub fn set_stored_taint(&mut self, enabled: bool) {
        self.stored_taint
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Treat command-line input as tainted; see [`MirDatabase::cli_input_taint`].
    pub fn set_cli_input_taint(&mut self, enabled: bool) {
        self.cli_input_taint
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Treat public API parameters as tainted; see [`MirDatabase::public_api_taint`].
    pub fn set_public_api_taint(&mut self, enabled: bool) {
        self.public_api_taint
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Compress source texts stored from now on. Pays off for long-lived hosts
    /// that hold every file but read few; a one-shot run reads each text many times.
    pub fn set_compress_sources(&self, enabled: bool) {
        self.compress_sources
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// `text` in the form [`Self::set_compress_sources`] selects.
    pub fn pack_source(&self, text: Arc<str>) -> SourceText {
        SourceText::packed(
            text,
            self.compress_sources
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// Set the functions whose calls are reported as `ForbiddenCode`.
    pub fn set_forbidden_functions(&mut self, names: Vec<String>) {
        let names: Arc<[Arc<str>]> = names
            .into_iter()
            .map(|n| Arc::from(n.trim_start_matches('\\').to_ascii_lowercase()))
            .collect();
        *self.forbidden_functions.write() = names.clone();
        let existing = *self.analyze_config_input.read();
        if let Some(cfg) = existing {
            use salsa::Setter as _;
            cfg.set_forbidden_functions(self).to(names);
        }
    }

    /// Install or replace the active class resolver. `None` clears it.
    /// Bumps the [`ResolverConfig`] revision so downstream tracked queries
    /// (notably [`crate::db::resolve_fqcn_to_path`]) are invalidated.
    pub fn set_resolver(&mut self, resolver: Option<Arc<dyn crate::ClassResolver>>) {
        self.resolver_state.write().resolver = resolver;
        self.bump_resolver_revision();
    }

    /// Set the reader for files the resolver maps to; see
    /// [`MirDatabase::load_on_demand`]. Bumps the [`ResolverConfig`]
    /// revision, since what a resolver-mapped file loads as depends on it.
    pub fn set_source_provider(&mut self, provider: Arc<dyn crate::SourceProvider>) {
        self.resolver_state.write().source_provider = Some(provider);
        self.bump_resolver_revision();
    }

    fn bump_resolver_revision(&mut self) {
        use salsa::Setter as _;
        let config = self.resolver_config();
        let next = config.revision(self).wrapping_add(1);
        config.set_revision(self).to(next);
    }

    /// Create a new or update an existing Salsa SourceFile input for `path`.
    /// Returns the stable handle that callers should retain for tracked queries.
    pub fn upsert_source_file(&mut self, path: Arc<str>, text: Arc<str>) -> SourceFile {
        self.upsert_source_file_with_durability(path, text, salsa::Durability::LOW)
    }

    /// Like [`upsert_source_file`] but lets callers set the salsa durability.
    ///
    /// Use `Durability::HIGH` for files that will not change within the session
    /// (built-in PHP stubs, vendor packages). This lets salsa skip O(N)
    /// dependency verification for `workspace_symbol_index` when only a
    /// `Durability::LOW` project file changes.
    pub fn upsert_source_file_with_durability(
        &mut self,
        path: Arc<str>,
        text: Arc<str>,
        durability: salsa::Durability,
    ) -> SourceFile {
        let contents = match self.source_files.get(&path) {
            Some(&sf) if sf.contents(self).matches(&text) => sf.contents(self).clone(),
            _ => self.pack_source(text),
        };
        self.upsert_source_text(path, contents, durability)
    }

    /// [`Self::upsert_source_file_with_durability`] for text the caller already packed.
    pub fn upsert_source_text(
        &mut self,
        path: Arc<str>,
        text: SourceText,
        durability: salsa::Durability,
    ) -> SourceFile {
        use salsa::Setter as _;
        self.adopt_on_demand_files();
        let found = if crate::stubs::is_stub_path(&path) {
            crate::frameworks::FrameworkSet::EMPTY
        } else {
            crate::frameworks::frameworks_in(&text.text())
        };
        let detected = self.framework_marks.lock().set(&path, found);
        self.detected_frameworks
            .store(detected.bits(), std::sync::atomic::Ordering::Relaxed);
        if let Some(&sf) = self.source_files.get(&path) {
            Arc::make_mut(&mut self.deleted_files).remove(path.as_ref());
            if *sf.contents(self) != text {
                // Entry pins the old text; the identity guard would already
                // sideline it, dropping it now frees the memory too.
                if let Some(file_no) = self.lookup_path(&path) {
                    self.clear_file_class_mentions(file_no);
                }
                sf.set_contents(self).with_durability(durability).to(text);
                self.mark_index_pending(&path);
            } else if self.raise_on_demand_durability(&path, sf, durability) {
                // The stored version keeps text-identity freshness marks valid.
                let text = sf.contents(self).clone();
                sf.set_contents(self).with_durability(durability).to(text);
            }
            return sf;
        }
        let sf = SourceFile::builder(path.clone(), text)
            .durability(durability)
            .new(self);
        Arc::make_mut(&mut self.source_files).insert(path.clone(), sf);
        self.bump_workspace_revision();
        self.mark_index_pending(&path);
        sf
    }

    /// A file a read registered on demand and the owner hasn't adopted.
    fn on_demand_file(&self, path: &str) -> Option<SourceFile> {
        if self.deleted_files.contains(path) {
            return None;
        }
        self.on_demand_files
            .read()
            .get(path)
            .map(|entry| entry.file)
    }

    /// Whether `sf`, registered on demand at a lower durability than
    /// `durability`, needs its text re-set to raise it. Records the new
    /// durability when it does.
    fn raise_on_demand_durability(
        &self,
        path: &str,
        sf: SourceFile,
        durability: salsa::Durability,
    ) -> bool {
        if durability == salsa::Durability::LOW {
            return false;
        }
        let mut on_demand = self.on_demand_files.write();
        match on_demand.get_mut(path) {
            Some(entry) if entry.file == sf && entry.durability < durability => {
                entry.durability = durability;
                true
            }
            _ => false,
        }
    }

    /// Move files reads registered on demand into this handle's own registry,
    /// so workspace enumeration sees them, and queue the ones the symbol
    /// index lacks. Bumps the workspace revision when any are new here.
    pub(crate) fn adopt_on_demand_files(&mut self) {
        let on_demand = self.on_demand_files.read();
        if on_demand.len() == self.on_demand_adopted {
            return;
        }
        let seen = on_demand.len();
        let adopted: Vec<(Arc<str>, SourceFile)> = on_demand
            .iter()
            .filter(|(path, _)| {
                !self.source_files.contains_key(*path) && !self.deleted_files.contains(*path)
            })
            .map(|(path, entry)| (path.clone(), entry.file))
            .collect();
        drop(on_demand);
        self.on_demand_adopted = seen;
        if adopted.is_empty() {
            return;
        }
        let unindexed: Vec<Arc<str>> = {
            let indexed = self.file_decl_snapshots.read();
            adopted
                .iter()
                .filter(|(_, sf)| !indexed.contains_key(sf))
                .map(|(path, _)| path.clone())
                .collect()
        };
        for path in &unindexed {
            self.mark_index_pending(path);
        }
        Arc::make_mut(&mut self.source_files).extend(adopted);
        self.bump_workspace_revision();
    }

    /// Drain the on-demand registrations made since the last call.
    pub(crate) fn take_unobserved_on_demand_files(&self) -> Vec<Arc<str>> {
        std::mem::take(&mut *self.on_demand_unobserved.lock())
    }

    /// Registered paths plus files loaded on demand and not yet adopted:
    /// every path [`MirDatabase::lookup_source_file`] resolves.
    pub(crate) fn known_file_paths(&self) -> Vec<Arc<str>> {
        let mut paths = self.source_file_paths();
        paths.extend(
            self.on_demand_files
                .read()
                .keys()
                .filter(|path| {
                    !self.source_files.contains_key(*path) && !self.deleted_files.contains(*path)
                })
                .cloned(),
        );
        paths
    }

    /// Files ever loaded on demand. Grows whenever a lookup registers one,
    /// so it versions state derived from on-demand lookups.
    pub(crate) fn on_demand_file_count(&self) -> usize {
        self.on_demand_files.read().len()
    }

    /// Record that `path`'s declarations may be out of step with the symbol
    /// index singleton (a plain text write bypassed `ingest_file`'s index
    /// maintenance). No-op without a singleton — the tracked
    /// `workspace_symbol_index` walk is always consistent by construction.
    fn mark_index_pending(&self, path: &Arc<str>) {
        if self.workspace_symbol_index_input.read().is_some() {
            self.pending_index_files.write().insert(path.clone());
        }
    }

    /// Clear `path`'s pending-index mark (its declarations were just merged
    /// into the singleton by an `ingest_file`-style update).
    pub(crate) fn clear_index_pending(&self, path: &str) {
        let mut pending = self.pending_index_files.write();
        pending.remove(path);
    }

    /// Take the current pending-index set, leaving it empty until the claim
    /// is committed or dropped.
    pub(crate) fn claim_index_pending(&self) -> IndexPendingClaim {
        IndexPendingClaim {
            paths: std::mem::take(&mut *self.pending_index_files.write()),
            pending: Arc::clone(&self.pending_index_files),
        }
    }

    /// Whether any mirror-written file awaits symbol-index reconciliation.
    pub fn index_pending_is_empty(&self) -> bool {
        self.pending_index_files.read().is_empty()
    }

    /// Whether a settle has work: files awaiting reconciliation, or files
    /// loaded on demand this handle hasn't adopted.
    pub(crate) fn needs_index_settle(&self) -> bool {
        self.on_demand_files.read().len() != self.on_demand_adopted
            || !self.index_pending_is_empty()
    }

    /// Executions of the tracked O(all-files) `workspace_symbol_index` walk.
    pub fn workspace_index_walks(&self) -> u64 {
        self.workspace_index_walks
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Units of `work` done by this db and its clones.
    pub fn work_count(&self, work: crate::db::Work) -> u64 {
        self.work_counts.get(work)
    }

    /// Count one tracked `workspace_symbol_index` execution (diagnostic).
    pub(crate) fn count_workspace_index_walk(&self) {
        self.workspace_index_walks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Remove the Salsa SourceFile handle for `path` from the registry and
    /// drop its contribution to the workspace symbol index singleton.
    ///
    /// The salsa input is never deleted, so a stale index entry would keep
    /// resolving the removed file's symbols. If the incremental subtract is
    /// ambiguous, the singleton is nulled so lookups fall back to the tracked
    /// query until a finalize rebuilds it.
    pub fn remove_source_file(&mut self, path: &str) {
        self.adopt_on_demand_files();
        self.clear_index_pending(path);
        let sf = self.source_files.get(path).copied();
        if Arc::make_mut(&mut self.source_files).remove(path).is_some() {
            Arc::make_mut(&mut self.deleted_files).insert(Arc::from(path));
            let detected = self.framework_marks.lock().remove(path);
            self.detected_frameworks
                .store(detected.bits(), std::sync::atomic::Ordering::Relaxed);
            if let Some(sf) = sf {
                if self.workspace_symbol_index_input.read().is_some()
                    && !self.remove_file_from_workspace_index(sf)
                {
                    *self.workspace_symbol_index_input.write() = None;
                }
                if let Some(file_no) = self.lookup_path(path) {
                    self.clear_file_class_mentions(file_no);
                }
                self.file_decl_snapshots.write().remove(&sf);
                // The input slot is immortal, but its text can be freed; this
                // also invalidates the file's cached memos.
                {
                    use salsa::Setter as _;
                    sf.set_contents(self)
                        .with_durability(salsa::Durability::LOW)
                        .to(SourceText::from(""));
                }
            }
            self.bump_workspace_revision();
        }
    }

    /// Bump the workspace revision so tracked `workspace_*` queries
    /// reading it invalidate.
    ///
    /// Leaves the workspace symbol index singleton alone: whoever mutates the
    /// input set refreshes it (bulk registration merges or finalizes, edits
    /// update, removals subtract). Nulling it would force an O(N) rebuild that
    /// invalidates every body-analysis memo. Body-only edits add no files and
    /// never bump.
    pub(crate) fn bump_workspace_revision(&mut self) {
        // Deferral is only sound while the singleton exists: without one,
        // `find_class_like` falls back to the tracked walk keyed on this
        // revision, and a deferred bump would leave `contains_class` blind
        // to a class loaded moments ago in the same scope.
        if self.revision_bump_deferral.depth > 0
            && self.workspace_symbol_index_input.read().is_some()
        {
            self.revision_bump_deferral.owed = true;
            return;
        }
        self.advance_workspace_revision();
    }

    fn advance_workspace_revision(&mut self) {
        use salsa::Setter as _;
        let rev = self.workspace_revision();
        let cur = *rev.revision(self);
        rev.set_revision(self).to(cur.wrapping_add(1));
        self.workspace_revision_counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Coalesce [`Self::bump_workspace_revision`] calls until the matching
    /// [`Self::resume_revision_bumps`]: each bump cancels in-flight snapshot
    /// readers, so a pass that lazy-loads N classes pays one instead of N.
    /// Scopes nest; the outermost resume performs the owed bump.
    pub(crate) fn defer_revision_bumps(&mut self) {
        self.revision_bump_deferral.depth += 1;
    }

    pub(crate) fn resume_revision_bumps(&mut self) {
        let deferral = &mut self.revision_bump_deferral;
        deferral.depth -= 1;
        if deferral.depth == 0 && std::mem::take(&mut deferral.owed) {
            self.bump_workspace_revision();
        }
    }

    /// Subtract one file's declarations from the singleton without re-adding
    /// (used on file removal). Returns `true` if applied or if there's nothing
    /// to do.
    fn remove_file_from_workspace_index(&mut self, file: SourceFile) -> bool {
        let Some(singleton) = *self.workspace_symbol_index_input.read() else {
            return true;
        };
        let old_decls = self.file_decl_snapshots.read().get(&file).cloned();
        let Some(old) = old_decls else {
            return true; // never indexed → nothing to subtract
        };
        let cur = singleton.index(self);
        let mut class_like = cur.class_like_map().clone();
        let mut functions = cur.function_map().clone();
        let mut constants = cur.constant_map().clone();
        let mut class_like_collisions: FxHashMap<Name, Vec<crate::db::SymbolLoc>> = cur
            .class_like_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let mut function_collisions: FxHashMap<Name, Vec<crate::db::SymbolLoc>> = cur
            .function_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let mut constant_collisions: FxHashMap<Name, Vec<crate::db::SymbolLoc>> = cur
            .constant_collisions()
            .iter()
            .map(|(k, v)| (*k, v.to_vec()))
            .collect();
        let user_stubs: std::collections::HashSet<_> =
            self.user_stub_source_files().into_iter().collect();
        let db: &dyn MirDatabase = &*self;
        for decl in old.class_like() {
            crate::db::workspace::remove_symbol(
                &mut class_like,
                &mut class_like_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stubs,
            );
        }
        for decl in old.functions() {
            crate::db::workspace::remove_symbol(
                &mut functions,
                &mut function_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stubs,
            );
        }
        for decl in old.constants() {
            crate::db::workspace::remove_symbol(
                &mut constants,
                &mut constant_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stubs,
            );
        }

        let new_index = crate::db::build_workspace_symbol_index(
            class_like,
            functions,
            constants,
            class_like_collisions,
            function_collisions,
            constant_collisions,
        );
        self.set_workspace_index(new_index);
        true
    }

    /// Current workspace generation counter. Bumped on every file add/remove.
    /// Exposed as the "are we up to date" epoch for background indexing
    /// ([`crate::AnalysisSession::index_generation`]).
    pub fn workspace_revision_value(&self) -> u64 {
        self.workspace_revision_counter
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Salsa's own global input-write revision — bumps on every write to
    /// *any* salsa input, unconditionally, regardless of which wrapper
    /// function performed it. Deliberately not a hand-rolled counter
    /// threaded through `upsert_source_file_with_durability`: a host that
    /// mutates a `SourceFile` directly via its generated `set_text` setter
    /// (e.g. one sharing this db via the converged-db integration pattern,
    /// rather than going through `ingest_file`/`set_file_text`) would
    /// silently bypass a bespoke counter, but can never bypass salsa's own
    /// revision bump — it's baked into every input write. Exposed via
    /// [`crate::AnalysisSession::text_revision`].
    pub fn current_revision(&self) -> salsa::Revision {
        salsa::plumbing::current_revision(self)
    }

    /// Number of source files currently registered.
    pub fn source_file_count(&self) -> usize {
        self.source_files.len()
    }

    /// All registered source file paths.
    pub fn source_file_paths(&self) -> Vec<Arc<str>> {
        self.source_files.keys().cloned().collect()
    }
}
