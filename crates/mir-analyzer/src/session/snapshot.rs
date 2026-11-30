use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use rustc_hash::FxHashSet as HashSet;
use salsa::Cancelled;

use super::index_state::{
    hash_files, AnalyzedFile, DefsFreshness, FreshFile, IndexState, QueryGeneration, RefFreshness,
    RefQueryCacheKey, RetireEpoch, StagedFile, SubtypeQueryCacheKey, ViewStamp,
};
use super::queries::{identifier_char_col, span_range, ReferenceGate};
use super::SubtypeClassSite;
use crate::cache::AnalysisCache;
use crate::db::{MirDatabase, MirDbStorage};
use crate::php_version::PhpVersion;

/// A read handle on one revision of an [`super::AnalysisSession`]:
/// `Send + Clone`, for running queries on threads other than the owner's.
///
/// No query writes salsa inputs. Class-likes and built-in stubs the symbol
/// index lacks load on demand as pure reads; the owner adopts them at its
/// next [`super::AnalysisSession::prepare_for_query`], which also settles
/// the index before a snapshot is handed out.
///
/// A snapshot blocks the owner's next input write until it is dropped (salsa
/// waits for outstanding handles), so hand snapshots out per request and
/// never park one. When the owner starts a write, in-flight queries unwind
/// and return `Err(Cancelled)`: drop the snapshot and request a fresh one.
///
/// Queries may still commit to the shared reference/subtype indexes (lazy
/// freshness passes); those commits land in the owner's state too.
#[derive(Clone)]
pub struct AnalysisSnapshot {
    pub(super) db: MirDbStorage,
    pub(super) index: Arc<IndexState>,
    pub(super) cache: Option<Arc<AnalysisCache>>,
    pub(super) php_version: PhpVersion,
    /// [`Self::index_generation`] captured when the owner created the
    /// snapshot, while no write could race it.
    pub(super) index_generation: u64,
    /// Retirements this snapshot's view already reflects; commits for files
    /// retired later are refused.
    pub(super) retire_epoch: RetireEpoch,
}

const _: () = {
    const fn assert_send_clone<T: Send + Clone>() {}
    assert_send_clone::<AnalysisSnapshot>();
};

/// An [`AnalysisSnapshot`] that borrows its owner, so the owner's next
/// `&mut self` write can't start while it's alive. A live handle across that
/// write would deadlock the owner in salsa's `cancel_others`.
pub(crate) struct DbView<'a> {
    snapshot: AnalysisSnapshot,
    _owner: std::marker::PhantomData<&'a super::AnalysisSession>,
}

impl<'a> DbView<'a> {
    pub(super) fn new(_owner: &'a super::AnalysisSession, snapshot: AnalysisSnapshot) -> Self {
        Self {
            snapshot,
            _owner: std::marker::PhantomData,
        }
    }
}

// Without a `Drop` impl, NLL ends the owner borrow at the view's last use
// while its db clone lives on to the end of scope.
struct ConstantDeclSite {
    file: Arc<str>,
    line: u32,
    stmt_col: u32,
    stmt_end: u32,
    name_col: u32,
    name_len: u32,
}

impl Drop for DbView<'_> {
    fn drop(&mut self) {}
}

impl std::ops::Deref for DbView<'_> {
    type Target = AnalysisSnapshot;
    fn deref(&self) -> &AnalysisSnapshot {
        &self.snapshot
    }
}

/// Analyses staged by [`AnalysisSnapshot::stage_warm`], awaiting commit.
struct WarmPass {
    mention_scanner: Option<Arc<crate::db::class_mention_index::MentionScanner>>,
    analyzed: Vec<AnalyzedFile>,
    /// Files skipped because their postings were already fresh.
    fresh: Vec<FreshFile>,
}

/// A fallback mention scan `(file, text scanned, names found)`, recorded
/// after the pass so later gate checks become set lookups.
type MentionScanRecord = (Arc<str>, crate::db::SourceText, crate::db::FileScan);

/// Below this many files the serial loop beats spawning workers.
const MIN_PARALLEL_FILES: usize = 4;

/// Stages `files` on dedicated analysis threads, each with its own clone of
/// the frozen `db`, pulling paths from a shared cursor (rust-analyzer's
/// cache-priming shape). Output keeps `files` order. `None` when `cancel`
/// fired. A salsa [`Cancelled`] on any worker stops the rest and is re-raised
/// unchanged on the caller; any other panic skips only the file it hit.
fn stage_in_parallel<T: Send>(
    db: &MirDbStorage,
    files: &[Arc<str>],
    cancel: &crate::IndexCancel,
    parallel: bool,
    stage: impl Fn(&MirDbStorage, &Arc<str>) -> Option<T> + Sync,
) -> Option<Vec<T>> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(files.len());
    if !parallel || threads < 2 || files.len() < MIN_PARALLEL_FILES {
        let mut analyzed = Vec::with_capacity(files.len());
        for path in files {
            if cancel.is_cancelled() {
                return None;
            }
            let staged = std::panic::catch_unwind(AssertUnwindSafe(|| {
                crate::indexing::with_active_cancel(cancel, || stage(db, path))
            }));
            match staged {
                Ok(staged) => analyzed.extend(staged),
                Err(payload) if payload.is::<Cancelled>() => std::panic::resume_unwind(payload),
                Err(_) => {}
            }
        }
        return Some(analyzed);
    }

    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let panic = Mutex::new(None::<Box<dyn std::any::Any + Send>>);
    let slots: Vec<Mutex<Option<T>>> = files.iter().map(|_| Mutex::new(None)).collect();

    let work = |db: MirDbStorage| loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if cancel.is_cancelled() {
            stop.store(true, Ordering::Relaxed);
            return;
        }
        let i = next.fetch_add(1, Ordering::Relaxed);
        let Some(path) = files.get(i) else { return };
        let staged = || crate::indexing::with_active_cancel(cancel, || stage(&db, path));
        match std::panic::catch_unwind(AssertUnwindSafe(staged)) {
            Ok(staged) => *slots[i].lock().unwrap() = staged,
            Err(payload) if !payload.is::<Cancelled>() => {}
            Err(payload) => {
                stop.store(true, Ordering::Relaxed);
                panic.lock().unwrap().get_or_insert(payload);
                return;
            }
        }
    };
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .filter_map(|n| {
                let db = db.clone();
                std::thread::Builder::new()
                    .name(format!("mir-warm-{n}"))
                    .stack_size(crate::recursion::STACK_SIZE)
                    .spawn_scoped(scope, || work(db))
                    .ok()
            })
            .collect();
        if handles.is_empty() {
            work(db.clone());
        }
        for h in handles {
            let _ = h.join();
        }
    });

    if let Some(payload) = panic.into_inner().unwrap() {
        std::panic::resume_unwind(payload);
    }
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    Some(
        slots
            .into_iter()
            .filter_map(|s| s.into_inner().unwrap())
            .collect(),
    )
}

pub(super) fn catch<T>(f: impl FnOnce() -> T) -> Result<T, Cancelled> {
    Cancelled::catch(AssertUnwindSafe(f))
}

/// Raise `cancelled` the way salsa does, for code already inside [`catch`].
pub(super) fn unwind(cancelled: Cancelled) -> ! {
    std::panic::resume_unwind(Box::new(cancelled))
}

impl AnalysisSnapshot {
    /// The salsa database this snapshot reads.
    ///
    /// **Internal API — exposes Salsa types.** Subject to change without
    /// notice. Queries on it unwind with [`Cancelled`] rather than returning
    /// it; use [`Self::read`] to catch that.
    #[doc(hidden)]
    pub fn db(&self) -> &MirDbStorage {
        &self.db
    }

    /// Run `f` against the database, catching cancellation.
    ///
    /// **Internal API — exposes Salsa types.** Subject to change without
    /// notice.
    #[doc(hidden)]
    pub fn read<R>(&self, f: impl FnOnce(&dyn MirDatabase) -> R) -> Result<R, Cancelled> {
        catch(|| f(&self.db))
    }

    pub(crate) fn index(&self) -> &IndexState {
        &self.index
    }

    pub(crate) fn stamp(&self) -> ViewStamp {
        ViewStamp {
            generation: self.index_generation,
            retire_epoch: self.retire_epoch,
        }
    }

    pub fn php_version(&self) -> PhpVersion {
        self.php_version
    }

    pub(crate) fn analysis_cache(&self) -> Option<&AnalysisCache> {
        self.cache.as_deref()
    }

    /// See [`super::AnalysisSession::index_generation`].
    pub fn index_generation(&self) -> u64 {
        self.index_generation
    }

    /// See [`super::AnalysisSession::text_revision`].
    pub fn text_revision(&self) -> salsa::Revision {
        self.db.current_revision()
    }

    /// The combined generation the query memos key on: salsa's text revision
    /// plus the off-salsa subtype-edge epoch and retirement seq. The epoch
    /// covers what the revision can't — subtype edges and anonymous-class
    /// `impl:` postings committed *within* one revision (e.g. a subtype BFS
    /// admitting a file the reference gate skipped), which change a member
    /// query's hierarchy fan-out without any text write. The seq covers a
    /// retire whose ingest writes nothing, so a query that read the cleared
    /// postings is never memoized.
    pub(crate) fn query_cache_generation(&self) -> QueryGeneration {
        (
            self.db.current_revision(),
            self.db.subtype_edges_epoch(),
            self.index.retire_seq(),
        )
    }

    pub fn find_class_like(&self, fqcn: &str) -> Result<Option<crate::db::ClassLike>, Cancelled> {
        self.read(|db| crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, fqcn)))
    }

    /// Whether `fqcn` resolves to a class-like declared by an embedded
    /// built-in stub. A workspace class sharing a stub's name (a polyfill's
    /// `Stringable`) shadows it and answers `false`, where
    /// [`crate::stub_path_for_class`] tests the name alone.
    pub fn is_builtin_class(&self, fqcn: &str) -> Result<bool, Cancelled> {
        self.read(|db| {
            let fqcn = fqcn.trim_start_matches('\\');
            crate::db::class_like_decl_file(db, crate::db::Fqcn::from_str(db, fqcn))
                .is_some_and(|file| crate::stubs::is_stub_path(&file))
        })
    }

    pub fn find_function(&self, fqn: &str) -> Result<Option<Arc<crate::FunctionDef>>, Cancelled> {
        self.read(|db| crate::db::find_function(db, crate::db::Fqcn::from_str(db, fqn)))
    }

    /// `method` as resolved along `class`'s ancestor chain (then mixins), as
    /// `(declaring class, method)`.
    #[allow(clippy::type_complexity)]
    pub fn find_method_in_chain(
        &self,
        class: &str,
        method: &str,
    ) -> Result<Option<(Arc<str>, Arc<mir_codebase::definitions::MethodDef>)>, Cancelled> {
        self.read(|db| {
            crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, class), method)
        })
    }

    /// The interface or abstract method that `method` implements: the first
    /// ancestor of its class declaring the same-named method as abstract or
    /// as an interface member. `None` for non-methods and for methods that
    /// implement nothing.
    pub fn implemented_method(
        &self,
        method: &crate::Name,
    ) -> Result<Option<crate::Name>, Cancelled> {
        let crate::Name::Method { class, name } = method else {
            return Ok(None);
        };
        self.read(|db| {
            let here = crate::db::Fqcn::from_str(db, class.as_ref());
            crate::db::class_ancestors_by_fqcn(db, here)
                .iter()
                .skip(1)
                .find_map(|ancestor| {
                    let fqcn = crate::db::Fqcn::from_str(db, ancestor.as_ref());
                    let is_interface = matches!(
                        crate::db::find_class_like(db, fqcn)?,
                        crate::db::ClassLike::Interface(_)
                    );
                    let m = crate::db::find_method_in_class(db, fqcn, name)?;
                    (is_interface || m.is_abstract)
                        .then(|| crate::Name::method(ancestor.clone(), name))
                })
        })
    }

    /// Declaration location of `symbol`. Symbols the index lacks load on
    /// demand; no input is written.
    pub fn definition_of_cached(
        &self,
        symbol: &crate::Name,
    ) -> Result<Result<mir_types::Location, crate::SymbolLookupError>, Cancelled> {
        catch(|| self.definition_of_unguarded(symbol))
    }

    fn definition_of_unguarded(
        &self,
        symbol: &crate::Name,
    ) -> Result<mir_types::Location, crate::SymbolLookupError> {
        let db = &self.db;
        match symbol {
            crate::Name::Class(fqcn) => {
                let here = crate::db::Fqcn::from_str(db, fqcn.as_ref());
                let class = crate::db::find_class_like(db, here)
                    .ok_or(crate::SymbolLookupError::NotFound)?;
                class
                    .location()
                    .cloned()
                    .ok_or(crate::SymbolLookupError::NoSourceLocation)
            }
            crate::Name::Function(fqn) => {
                let here = crate::db::Fqcn::from_str(db, fqn.as_ref());
                let f =
                    crate::db::find_function(db, here).ok_or(crate::SymbolLookupError::NotFound)?;
                f.location
                    .clone()
                    .ok_or(crate::SymbolLookupError::NoSourceLocation)
            }
            crate::Name::Method { .. }
            | crate::Name::Property { .. }
            | crate::Name::ClassConstant { .. } => {
                crate::db::member_location(db, symbol).ok_or(crate::SymbolLookupError::NotFound)
            }
            crate::Name::GlobalConstant(fqn) => self
                .global_constant_location(fqn)
                .ok_or(crate::SymbolLookupError::NoSourceLocation),
        }
    }

    /// Which of `files` currently mention `class_name` as a whole identifier
    /// (case-insensitive) — the same persistent, incrementally-maintained
    /// mechanism [`Self::indexed_references_to`]'s own gate uses (see
    /// `db::class_mention_index`), exposed so a host needn't re-implement a
    /// from-scratch text scan for its own narrowing. A file already scanned
    /// against a universe that included `class_name` answers via an O(log n)
    /// lookup; only a never-scanned or since-edited file pays a scan, and
    /// that scan is recorded for every other name in the universe too.
    pub fn files_mentioning_class(
        &self,
        files: &[Arc<str>],
        class_name: &str,
    ) -> Result<Vec<Arc<str>>, Cancelled> {
        self.files_mentioning_any(files, &[class_name])
    }

    /// Which of `files` currently mention ANY of `needles` as a whole
    /// identifier (case-insensitive). Every needle is admitted into the
    /// shared universe verbatim (no short-name stripping) before querying,
    /// so the answer is never conservative on account of an unknown needle.
    pub fn files_mentioning_any(
        &self,
        files: &[Arc<str>],
        needles: &[&str],
    ) -> Result<Vec<Arc<str>>, Cancelled> {
        catch(|| self.mentioning_any_unguarded(files, needles))
    }

    fn mentioning_any_unguarded(&self, files: &[Arc<str>], needles: &[&str]) -> Vec<Arc<str>> {
        use rayon::prelude::*;

        if needles.is_empty() {
            return files.to_vec();
        }
        let db = self.db.clone();
        db.add_literal_mention_names(needles.iter().copied());
        // Admission just grew the universe, so these only fail defensively.
        let queries: Vec<_> = needles
            .iter()
            .filter_map(|n| db.prepare_class_mention_query(n))
            .collect();
        if queries.is_empty() {
            return files.to_vec();
        }
        let Some(scanner) = db.class_mention_scanner() else {
            return files.to_vec();
        };

        files
            .par_iter()
            .map_with(db, |db, f| -> Option<Arc<str>> {
                let sf = db.lookup_source_file(f.as_ref())?;
                let text = sf.contents(&*db as &dyn MirDatabase).clone();
                for q in &queries {
                    match db.class_mention_answer(f.as_ref(), q, &text) {
                        Some(true) => return Some(f.clone()),
                        Some(false) => continue,
                        None => {
                            let names = scanner.scan(&text.text());
                            let hit = queries.iter().any(|q2| names.contains(q2));
                            db.set_file_class_mentions(f, &text, scanner.epoch(), names);
                            return hit.then(|| f.clone());
                        }
                    }
                }
                None
            })
            .flatten()
            .collect()
    }

    /// Inverted-index find-references: posting-list lookup plus an on-demand
    /// freshness/completeness pass over `files` (the host's candidate scope
    /// — passing the whole workspace is fine; see the gate in
    /// `stale_reference_candidates_unguarded`).
    ///
    /// A candidate whose postings were committed from its current text (Arc
    /// identity) is answered from the index with no salsa work. Stale or
    /// never-committed candidates are analyzed via the memoized
    /// `analyze_file` query and committed, so each file pays that cost once
    /// per text change — after a background warm sweep the steady state is a
    /// pure lookup, O(results) instead of O(candidates). Hosts need no text
    /// prefilter of their own, and must not use one: a host-side filter
    /// cannot know the gate's matching semantics.
    ///
    /// Results are filtered to `files`. With `include_declaration`, the
    /// symbol's declaration name span is appended when it lies inside the
    /// scope.
    ///
    /// Returned ranges use mir's native coordinates: 1-based lines and
    /// 0-based Unicode code-point columns (UTF-32/LSP `positionEncoding`
    /// `"utf-32"`).
    ///
    /// Stale candidates are analyzed against whatever the owner has loaded.
    /// Classes load on demand, but Composer `autoload.files` functions only
    /// load in the owner's warm-up: a candidate analyzed before it records
    /// unresolved names and is re-verified after the owner's next load bumps
    /// the generation. Run [`super::AnalysisSession::prepare_references_query`]
    /// before taking the snapshot to warm the stale candidates first.
    ///
    /// Memoized per `(symbol, files, include_declaration, includes,
    /// query generation)` — see `RefQueryCacheKey` — so a repeat query
    /// against unchanged state (a code-lens refresh) is one hashmap lookup
    /// instead of an O(candidates) freshness scan.
    ///
    /// Once `cancel` fires, even inside one file's analysis, it returns `Err(Cancelled::Local)` uncached.
    pub fn indexed_references_to(
        &self,
        symbol: &crate::Name,
        files: &[Arc<str>],
        include_declaration: bool,
        includes: crate::ReferenceIncludes,
        cancel: &crate::IndexCancel,
    ) -> Result<Vec<(Arc<str>, crate::Range)>, Cancelled> {
        let key = self.reference_query_key(symbol, files, include_declaration, includes);
        if let Some(hit) = self.index.ref_queries.get(&key) {
            return Ok(hit);
        }
        let stale = catch(|| self.stale_reference_candidates_unguarded(symbol, files))?;
        if !stale.is_empty() {
            self.commit_reference_candidates(&stale, cancel)?;
        }
        let out = catch(|| self.read_references(symbol, files, include_declaration, includes))?;
        self.ensure_no_retire_since(key.generation)?;
        self.memoize_references(key, &out);
        Ok(out)
    }

    /// `Err` when the owner retired a file since `generation`: postings read
    /// in between may lack that file, and its replacing write is under way.
    pub(super) fn ensure_no_retire_since(
        &self,
        generation: QueryGeneration,
    ) -> Result<(), Cancelled> {
        if self.index.retire_seq() == generation.2 {
            Ok(())
        } else {
            Err(Cancelled::PendingWrite)
        }
    }

    /// `use` import items (`use Foo\Bar;`, `use function ...;`,
    /// `use const ...;`) for `symbol` — [`Self::indexed_references_to`] with
    /// [`crate::ReferenceIncludes::UseImports`].
    pub fn indexed_use_import_locations(
        &self,
        symbol: &crate::Name,
        files: &[Arc<str>],
        cancel: &crate::IndexCancel,
    ) -> Result<Vec<(Arc<str>, crate::Range)>, Cancelled> {
        self.indexed_references_to(
            symbol,
            files,
            false,
            crate::ReferenceIncludes::UseImports,
            cancel,
        )
    }

    pub(super) fn reference_query_key(
        &self,
        symbol: &crate::Name,
        files: &[Arc<str>],
        include_declaration: bool,
        includes: crate::ReferenceIncludes,
    ) -> RefQueryCacheKey {
        RefQueryCacheKey {
            symbol: symbol.codebase_key(),
            include_declaration,
            includes,
            generation: self.query_cache_generation(),
            files_hash: hash_files(files),
        }
    }

    /// Cache `out` unless the generation moved while computing it (an edit,
    /// or a defs commit growing the subtype index — possibly this query's
    /// own): such a key can never be looked up again, and the next identical
    /// query recomputes once against settled state and caches then.
    pub(super) fn memoize_references(
        &self,
        key: RefQueryCacheKey,
        out: &[(Arc<str>, crate::Range)],
    ) {
        let generation = self.query_cache_generation();
        if generation == key.generation {
            self.index.ref_queries.insert(generation, key, out);
        }
    }

    /// The candidates in `files` that [`Self::indexed_references_to`] would
    /// analyze and commit: those whose postings are not exact for their
    /// current text. Empty means the owner-side prelude
    /// ([`super::AnalysisSession::prepare_references_query`]) has nothing to
    /// warm, so a host can check this off its lock and skip taking it; when
    /// not empty it passes this list to the prelude, so the O(candidates)
    /// scan never runs under the lock.
    pub fn stale_reference_candidates(
        &self,
        symbol: &crate::Name,
        files: &[Arc<str>],
    ) -> Result<Vec<Arc<str>>, Cancelled> {
        catch(|| self.stale_reference_candidates_unguarded(symbol, files))
    }

    /// Freshness pass: candidates whose postings are not exact for their
    /// current text. Files not registered as `SourceFile` inputs are
    /// skipped. Never-committed files — no commit mark, hence no postings at
    /// all (every mark drop accompanies a posting clear) — are further gated
    /// on their text mentioning the symbol's name: such a file can neither
    /// hold stale postings nor produce new ones, so a cold query on a common
    /// name skips the bulk of the workspace instead of analyzing it. A
    /// LIVE-analyzed file stale only by generation gets the same gate.
    /// Everything else — a genuinely edited file, or a commit seeded by an
    /// unverified disk-cache replay — re-analyzes unconditionally. Same
    /// discipline as [`Self::commit_defs_for_matching`] on the defs index.
    ///
    /// The whole gate answers from the persistent mention index: every
    /// needle is admitted, so a recorded mention set answers with lookups
    /// and only a never-scanned or since-edited file pays one scan against
    /// the whole universe, recorded for every later consumer. A recorded
    /// word set answers even a needle new to the universe; only a new
    /// non-word needle (raw token, non-ASCII name) forces a rescan.
    ///
    /// Intentionally serial: each request already runs on its caller
    /// thread, and putting every concurrent request back onto the shared
    /// rayon pool lets an index batch monopolize the workers.
    pub(super) fn stale_reference_candidates_unguarded(
        &self,
        symbol: &crate::Name,
        files: &[Arc<str>],
    ) -> Vec<Arc<str>> {
        let db = &self.db;
        let gate = self.reference_gate(symbol);
        let has_needles = !gate.idents.is_empty() || !gate.raw.is_empty();
        let (mention_queries, mention_scanner) = if has_needles {
            db.add_literal_mention_names(gate.idents.iter().map(|s| s.as_str()));
            db.add_raw_mention_needles(gate.raw.iter().map(|s| s.as_str()));
            let queries: Vec<_> = gate
                .idents
                .iter()
                .chain(gate.raw.iter())
                .filter_map(|s| db.prepare_class_mention_query(s))
                .collect();
            (queries, db.class_mention_scanner())
        } else {
            (Vec::new(), None)
        };
        // Admission guarantees a query per needle and a non-empty universe;
        // anything else is defensive — the gate then admits every candidate
        // (analyze rather than skip, the conservative direction).
        let gate_complete = mention_queries.len() == gate.idents.len() + gate.raw.len()
            && mention_scanner.is_some();
        let current_gen = self.index_generation;
        let mut stale = Vec::new();
        let mut scanned: Vec<MentionScanRecord> = Vec::new();
        for f in files {
            let Some(sf) = db.lookup_source_file(f.as_ref()) else {
                continue;
            };
            let text = sf.contents(db as &dyn MirDatabase);
            match self.index.ref_freshness(sf, text, current_gen) {
                RefFreshness::Fresh => continue,
                RefFreshness::Stale => {
                    stale.push(f.clone());
                    continue;
                }
                RefFreshness::StaleByGenerationOnly | RefFreshness::Uncommitted => {}
            }
            if has_needles && gate_complete {
                // Any needle answering `true` admits the file; an
                // unanswerable one forces the single recorded scan, which
                // settles every needle at once.
                let mut answer = Some(false);
                for q in &mention_queries {
                    match db.class_mention_answer(f.as_ref(), q, text) {
                        Some(true) => {
                            answer = Some(true);
                            break;
                        }
                        Some(false) => {}
                        None => answer = None,
                    }
                }
                match answer {
                    Some(true) => {}
                    Some(false) => continue,
                    None => {
                        let scanner = mention_scanner
                            .as_ref()
                            .expect("gate_complete implies a scanner");
                        let names = scanner.scan(&text.text());
                        let hit = mention_queries.iter().any(|q| names.contains(q));
                        scanned.push((f.clone(), text.clone(), names));
                        if hit {
                            stale.push(f.clone());
                        }
                        continue;
                    }
                }
            }
            stale.push(f.clone());
        }
        // Recorded regardless of how the query proceeds: each is a complete,
        // current mention set for its file.
        if let Some(scanner) = &mention_scanner {
            for (file, text, names) in scanned {
                db.set_file_class_mentions(&file, &text, scanner.epoch(), names);
            }
        }
        stale
    }

    /// Analyze `stale` and commit their postings and class edges. Serial: a
    /// request runs on its caller's thread, and concurrent requests fanning
    /// out workers would starve one another and the background warm sweep.
    pub(super) fn commit_reference_candidates(
        &self,
        stale: &[Arc<str>],
        cancel: &crate::IndexCancel,
    ) -> Result<(), Cancelled> {
        match self.warm_pass(stale, cancel, false, false)? {
            Some(_) => Ok(()),
            None => Err(Cancelled::Local),
        }
    }

    /// Bring the reference postings, class edges and mention scans of
    /// `files` up to date in the index shared with the owner, so later
    /// queries find them fresh. `Ok(false)` when `cancel` stopped the pass
    /// first.
    ///
    /// Files whose postings are already fresh for their current text, such
    /// as unchanged disk-cache replays, are not analyzed again; an edit
    /// demotes the files that depend on it, so they are. Use
    /// [`Self::reanalyze_files`] for diagnostics.
    ///
    /// A commit with unresolved names stays tied to this snapshot's
    /// [`Self::index_generation`], so the next workspace change re-opens it.
    pub fn warm_files(
        &self,
        files: &[Arc<str>],
        cancel: &crate::IndexCancel,
    ) -> Result<bool, Cancelled> {
        Ok(self.warm_pass(files, cancel, true, true)?.is_some())
    }

    /// The read half of [`super::AnalysisSession::reanalyze_files_cancellable`]:
    /// analyze `files`, commit their reference postings and class edges, and
    /// return each file's diagnostics (`symbols` are empty). Files without
    /// registered text are absent. `Ok(None)` when `cancel` stopped the pass
    /// first, with nothing committed.
    ///
    /// Run the owner-side prelude first: `prepare_for_query(None)`, then
    /// `prepare_files_for_analysis` over `files`, a map lookup for files
    /// ingested with `ingest_file_prepared`.
    #[allow(clippy::type_complexity)]
    pub fn reanalyze_files(
        &self,
        files: &[Arc<str>],
        cancel: &crate::IndexCancel,
    ) -> Result<Option<Vec<(Arc<str>, crate::FileAnalysis)>>, Cancelled> {
        Ok(self.warm_pass(files, cancel, true, false)?.map(|analyzed| {
            analyzed
                .into_iter()
                .map(|a| {
                    (
                        a.file,
                        crate::FileAnalysis::new(a.out.issues.to_vec(), Vec::new()),
                    )
                })
                .collect()
        }))
    }

    pub(super) fn warm_pass(
        &self,
        files: &[Arc<str>],
        cancel: &crate::IndexCancel,
        parallel: bool,
        skip_fresh: bool,
    ) -> Result<Option<Vec<AnalyzedFile>>, Cancelled> {
        let staged = match self.stage_warm(files, cancel, parallel, skip_fresh) {
            Err(Cancelled::Local) if cancel.is_cancelled() => return Ok(None),
            staged => staged?,
        };
        let Some(mut pass) = staged else {
            return Ok(None);
        };
        self.commit_warm(&mut pass)?;
        Ok(Some(pass.analyzed))
    }

    /// Freezes the workspace index on a pass-scoped clone (borrow-only
    /// symbol lookups + pass-shared subtype cache). On-demand loads leave the
    /// index untouched and an owner write cancels the pass, so the frozen
    /// view can't go stale. Same discipline as the batch body pass.
    fn stage_warm(
        &self,
        files: &[Arc<str>],
        cancel: &crate::IndexCancel,
        parallel: bool,
        skip_fresh: bool,
    ) -> Result<Option<WarmPass>, Cancelled> {
        catch(|| {
            let mut db = self.db.clone();
            db.freeze_workspace_index();
            let mention_scanner = db.class_mention_scanner_reusing_cached();
            let cache = self.cache.as_deref();
            let index = &self.index;
            let scanner = mention_scanner.as_deref();
            // Without a cache no dependency edges exist to demote a skipped file.
            let fresh_at = (skip_fresh && cache.is_some()).then_some(self.index_generation);
            let stage = |db: &MirDbStorage, path: &Arc<str>| {
                index.stage_warm_file(db, cache, scanner, path, fresh_at)
            };
            let staged = stage_in_parallel(&db, files, cancel, parallel, stage)?;
            let mut analyzed = Vec::with_capacity(staged.len());
            let mut fresh = Vec::new();
            for file in staged {
                match file {
                    StagedFile::Analyzed(a) => analyzed.push(a),
                    StagedFile::Fresh(f) => fresh.push(f),
                }
            }
            Some(WarmPass {
                mention_scanner,
                analyzed,
                fresh,
            })
        })
    }

    /// Marks record the exact text Arc each file was analyzed against, so an
    /// owner text write racing the pass leaves the file stale, never fresh.
    fn commit_warm(&self, pass: &mut WarmPass) -> Result<(), Cancelled> {
        let scanner = pass.mention_scanner.as_deref();
        let fresh = self
            .index
            .commit_fresh(&self.db, scanner, &mut pass.fresh, self.stamp());
        let analyzed = self.index.commit_analyzed(
            &self.db,
            self.cache.as_deref(),
            scanner,
            &mut pass.analyzed,
            self.stamp(),
        );
        fresh.and(analyzed)
    }

    /// Posting lookup for `symbol`, filtered to the candidate scope.
    ///
    /// Member symbols resolve against the queried class plus its hierarchy
    /// (mir records member refs under the *declaring* class, so a query on
    /// an interface method must include implementor keys and vice versa).
    /// Name-only fallback postings — receivers whose type couldn't be
    /// resolved — are consulted only when the typed keys produce nothing:
    /// exact results when resolution succeeds, by-name matches when nothing
    /// resolves. `__construct` stays exact: `new Sub()` invokes
    /// `Sub::__construct` even when only a parent declares one, so hierarchy
    /// fan-out would wrongly return subtype instantiation sites for a parent
    /// query.
    pub(super) fn read_references(
        &self,
        symbol: &crate::Name,
        files: &[Arc<str>],
        include_declaration: bool,
        includes: crate::ReferenceIncludes,
    ) -> Vec<(Arc<str>, crate::Range)> {
        let key = symbol.codebase_key();
        let hierarchy: Vec<String> = match symbol {
            crate::Name::Method { class, name } => {
                if class.is_empty() {
                    Vec::new()
                } else if name.as_ref() == "__construct" {
                    vec![class.trim_start_matches('\\').to_string()]
                } else {
                    self.member_hierarchy_classes(class.as_ref())
                }
            }
            crate::Name::Property { class, .. } | crate::Name::ClassConstant { class, .. } => {
                if class.is_empty() {
                    Vec::new()
                } else {
                    self.member_hierarchy_classes(class.as_ref())
                }
            }
            _ => Vec::new(),
        };
        let scope: HashSet<&str> = files.iter().map(|f| f.as_ref()).collect();
        let read_symbol_key = |symbol_key: &str| -> Vec<(Arc<str>, crate::Range)> {
            self.db
                .reference_locations(symbol_key)
                .into_iter()
                .filter(|(file, ..)| scope.contains(file.as_ref()))
                .map(|(file, line, col_start, col_end)| {
                    (file, span_range(line, col_start as u32, col_end as u32))
                })
                .collect()
        };
        let mut scratch_key = String::new();
        let mut read_composed_key = |prefix: &str, middle: &str, separator: &str, suffix: &str| {
            scratch_key.clear();
            scratch_key.reserve(prefix.len() + middle.len() + separator.len() + suffix.len());
            scratch_key.push_str(prefix);
            scratch_key.push_str(middle);
            scratch_key.push_str(separator);
            scratch_key.push_str(suffix);
            read_symbol_key(&scratch_key)
        };
        let mut out: Vec<(Arc<str>, crate::Range)> = Vec::new();
        if !matches!(includes, crate::ReferenceIncludes::UseImports) {
            let member_prefix = match symbol {
                crate::Name::Method { name, .. } => Some(("meth:", name)),
                crate::Name::Property { name, .. } => Some(("prop:", name)),
                crate::Name::ClassConstant { name, .. } => Some(("cnst:", name)),
                _ => None,
            };
            match member_prefix {
                Some((prefix, name)) => {
                    for class in &hierarchy {
                        out.extend(read_composed_key(prefix, class, "::", name));
                    }
                }
                None => out.extend(read_symbol_key(key.as_str())),
            }
        }
        if !matches!(includes, crate::ReferenceIncludes::Plain) {
            out.extend(read_composed_key("use:", key.as_str(), "", ""));
        }
        if matches!(includes, crate::ReferenceIncludes::Plain) && out.is_empty() {
            match symbol {
                crate::Name::Method { name, .. } => {
                    out = read_composed_key("methname:", name.as_ref(), "", "");
                }
                crate::Name::Property { name, .. } => {
                    out = read_composed_key("propname:", name.as_ref(), "", "");
                }
                _ => {}
            }
        }
        out.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.start.line.cmp(&b.1.start.line))
                .then(a.1.start.column.cmp(&b.1.start.column))
        });
        out.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);

        if include_declaration {
            let decls: Vec<(Arc<str>, crate::Range)> = match symbol {
                crate::Name::Method { class, name }
                | crate::Name::Property { class, name }
                | crate::Name::ClassConstant { class, name } => {
                    if class.is_empty() {
                        // Unknown owner: declarations by name, recorded as
                        // `methdecl:`/`propdecl:`/`cnstdecl:` postings during
                        // class/trait/interface/enum analysis.
                        let prefix = match symbol {
                            crate::Name::Method { .. } => "methdecl:",
                            crate::Name::Property { .. } => "propdecl:",
                            _ => "cnstdecl:",
                        };
                        read_composed_key(prefix, name.as_ref(), "", "")
                    } else {
                        self.member_decl_sites(&hierarchy, symbol)
                    }
                }
                _ => self.declaration_name_range(symbol).into_iter().collect(),
            };
            for (file, range) in decls {
                if scope.contains(file.as_ref())
                    && !out.iter().any(|(f, r)| *f == file && *r == range)
                {
                    out.push((file, range));
                }
            }
        }
        out
    }

    /// The queried class plus every class its members' references could be
    /// keyed under: resolved ancestors (a call on a subtype instance records
    /// the declaring ancestor) and transitive subtypes including trait users
    /// (a call on a subtype that overrides records the subtype). Display-form
    /// FQCNs, deduplicated case-insensitively.
    fn member_hierarchy_classes(&self, class_fqn: &str) -> Vec<String> {
        let target = class_fqn.trim_start_matches('\\');
        let mut out = vec![target.to_string()];
        let db = &self.db;
        let here = crate::db::Fqcn::from_str(db, target);
        // Ancestors include the class itself first.
        let ancestors = crate::db::class_ancestors_by_fqcn(db, here)
            .iter()
            .skip(1)
            .map(|a| a.trim_start_matches('\\').to_string())
            .collect::<Vec<_>>();
        out.extend(ancestors);
        out.extend(
            db.subtype_sites_of(target, true, false)
                .into_iter()
                .map(|s| s.fqcn.trim_start_matches('\\').to_string()),
        );
        let mut seen: HashSet<String> = HashSet::default();
        out.retain(|c| seen.insert(c.to_ascii_lowercase()));
        out
    }

    /// Own-member declaration sites for `symbol` across `classes`: each class
    /// that itself declares the member (not inherited) contributes its name
    /// token. Kind-specific lookups — a class often declares a property and a
    /// method with the same short name, and `member_location` can't tell them
    /// apart.
    fn member_decl_sites(
        &self,
        classes: &[String],
        symbol: &crate::Name,
    ) -> Vec<(Arc<str>, crate::Range)> {
        let mut out: Vec<(Arc<str>, crate::Range)> = Vec::new();
        let db = &self.db;
        for class in classes {
            let here = crate::db::Fqcn::from_str(db, class);
            let (loc, needle) = match symbol {
                crate::Name::Method { name, .. } => {
                    let Some(m) = crate::db::find_method_in_class(db, here, name) else {
                        continue;
                    };
                    (m.location.clone(), name.to_string())
                }
                crate::Name::Property { name, .. } => {
                    let Some(p) = crate::db::find_property_in_class(db, here, name) else {
                        continue;
                    };
                    (p.location.clone(), name.to_string())
                }
                crate::Name::ClassConstant { name, .. } => {
                    let Some(c) = crate::db::find_class_constant_in_class(db, here, name) else {
                        continue;
                    };
                    (c.location.clone(), name.to_string())
                }
                _ => continue,
            };
            let Some(loc) = loc else { continue };
            let range = self.refine_location_to_name(&loc, &needle);
            out.push((loc.file.clone(), range));
        }
        out
    }

    /// The symbol's declaration site, narrowed to the declared name's own
    /// token — the lock-free read half of
    /// [`crate::AnalysisSession::declaration_name_range`]. Symbols the index lacks
    /// load on demand; no input is written.
    pub fn declaration_name_range_cached(
        &self,
        symbol: &crate::Name,
    ) -> Result<Option<(Arc<str>, crate::Range)>, Cancelled> {
        catch(|| self.declaration_name_range(symbol))
    }

    /// The symbol's declaration site among already-loaded state, narrowed
    /// from the collector's whole-declaration span to the declared name's
    /// own token (matching the span shape of recorded references).
    pub(super) fn declaration_name_range(
        &self,
        symbol: &crate::Name,
    ) -> Option<(Arc<str>, crate::Range)> {
        if let crate::Name::GlobalConstant(fqn) = symbol {
            return self.global_constant_decl_range(fqn);
        }
        let loc = self.definition_of_unguarded(symbol).ok()?;
        let declared_method_name: Arc<str>;
        let short = match symbol {
            crate::Name::Class(f) | crate::Name::Function(f) | crate::Name::GlobalConstant(f) => {
                crate::db::subtype_index::short_name_of(f)
            }
            crate::Name::Method { class, name } => {
                declared_method_name = crate::db::trait_alias_original_name(&self.db, class, name)
                    .unwrap_or_else(|| name.clone());
                declared_method_name.as_ref()
            }
            crate::Name::Property { name, .. } | crate::Name::ClassConstant { name, .. } => {
                name.as_ref()
            }
        };
        // Property declarations carry a `$` sigil in source, but reference
        // ranges cover the bare name; the word-boundary search below lands on
        // the name right after the sigil.
        let range = self.refine_location_to_name(&loc, short);
        Some((loc.file.clone(), range))
    }

    /// Narrow a whole-declaration [`mir_types::Location`] to the first
    /// word-boundary occurrence of `needle` inside its line span. Falls back
    /// to the location's own coordinates when the text is unavailable or the
    /// name doesn't appear (e.g. stub-only declarations).
    fn refine_location_to_name(&self, loc: &mir_types::Location, needle: &str) -> crate::Range {
        let fallback = span_range(loc.line, loc.col_start as u32, loc.col_end as u32);
        let Some(text) = self
            .db
            .lookup_source_file(loc.file.as_ref())
            .map(|sf| sf.text(&self.db as &dyn MirDatabase).clone())
        else {
            return fallback;
        };
        let needle_chars = needle.chars().count() as u32;
        let first_line = loc.line.saturating_sub(1) as usize;
        // Exact-case first: PHP property/constant names are case-sensitive
        // and an early case-insensitive hit can land on an unrelated token
        // (a type hint sharing the name). Case-insensitive second, for
        // method/class needles that arrive lowercase-normalized.
        for case_insensitive in [false, true] {
            for (idx, line_text) in text.lines().enumerate().skip(first_line) {
                let line_no = idx as u32 + 1;
                if line_no > loc.line_end {
                    break;
                }
                let min_col = if line_no == loc.line {
                    loc.col_start as usize
                } else {
                    0
                };
                if let Some(col) = identifier_char_col(line_text, needle, min_col, case_insensitive)
                {
                    return span_range(line_no, col, col + needle_chars);
                }
            }
        }
        fallback
    }

    /// Declaring line of a global constant. Constant slices carry no stored
    /// location, so this finds the declaring file via the workspace constants
    /// index and locates the `const NAME` / `define('NAME'` line textually.
    fn global_constant_decl_site(&self, fqn: &str) -> Option<ConstantDeclSite> {
        let short = crate::db::subtype_index::short_name_of(fqn);
        let db = &self.db;
        let index = crate::db::workspace_index(db);
        let loc = index.constant_loc(mir_types::Name::from(fqn.trim_start_matches('\\')))?;
        let file = loc.file().path(db).clone();
        let sf = db.lookup_source_file(file.as_ref())?;
        let text = &sf.text(db as &dyn MirDatabase);
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            let is_decl_line = trimmed.starts_with("const ")
                || trimmed.contains("define(")
                || trimmed.contains("define (");
            if !is_decl_line {
                continue;
            }
            if let Some(name_col) = identifier_char_col(line, short, 0, false) {
                let stmt_end = match line.find(';') {
                    Some(byte) => line[..=byte].chars().count(),
                    None => line.chars().count(),
                };
                return Some(ConstantDeclSite {
                    file,
                    line: idx as u32 + 1,
                    stmt_col: (line.chars().count() - trimmed.chars().count()) as u32,
                    stmt_end: stmt_end as u32,
                    name_col,
                    name_len: short.chars().count() as u32,
                });
            }
        }
        None
    }

    fn global_constant_decl_range(&self, fqn: &str) -> Option<(Arc<str>, crate::Range)> {
        let site = self.global_constant_decl_site(fqn)?;
        let range = span_range(site.line, site.name_col, site.name_col + site.name_len);
        Some((site.file, range))
    }

    /// Whole-statement location of a user global constant's declaration.
    fn global_constant_location(&self, fqn: &str) -> Option<mir_types::Location> {
        let site = self.global_constant_decl_site(fqn)?;
        Some(mir_types::Location {
            file: site.file,
            line: site.line,
            line_end: site.line,
            col_start: site.stmt_col as u16,
            col_end: site.stmt_end as u16,
        })
    }

    /// Files declaring transitive subclasses of `class_fqn` anywhere in the
    /// workspace, excluding `class_fqn`'s own declaring file — the caller
    /// adds it. Subclasses are matched by resolved FQCN, so `extends \Ns\Base`
    /// and aliased `use` forms are all found. `include_trait_users` also
    /// counts files whose classes `use` the trait `class_fqn`.
    pub fn subtype_files(
        &self,
        class_fqn: &str,
        include_trait_users: bool,
    ) -> Result<Vec<Arc<str>>, Cancelled> {
        let files = self.db.source_file_paths();
        let mut out: Vec<Arc<str>> = self
            .indexed_subtype_classes(class_fqn, &files, include_trait_users)?
            .into_iter()
            .map(|s| s.file)
            .collect();
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Transitive subtypes of `class_fqn` (classes/interfaces/enums whose
    /// resolved ancestor chain reaches it), answered from the maintained
    /// subtype edge index.
    ///
    /// `files` is the host's candidate scope for the on-demand completeness
    /// pass: per BFS round, not-yet-committed files whose text mentions a
    /// frontier short name get their definitions committed, so results are
    /// complete even before a background sweep has covered the workspace.
    /// That short-name gate is only candidate discovery; subtype identity is
    /// resolved from the edge index by exact canonical FQCN. Committed files
    /// answer from the index with no parsing at all.
    ///
    /// `include_trait_users` also counts `use Trait;` composition as a
    /// subtype edge (visibility-scoping semantics); leave it off for
    /// goto-implementation semantics (extends/implements only).
    ///
    /// Memoized per `(class_fqn, include_trait_users, files, query
    /// generation)`, same rationale as [`Self::indexed_references_to`].
    pub fn indexed_subtype_classes(
        &self,
        class_fqn: &str,
        files: &[Arc<str>],
        include_trait_users: bool,
    ) -> Result<Vec<SubtypeClassSite>, Cancelled> {
        self.subtype_classes_memoized(class_fqn, files, include_trait_users, false)
    }

    /// Like [`Self::indexed_subtype_classes`], restricted to subtypes that
    /// name `class_fqn` directly in `extends`/`implements` (or `use` when
    /// `include_trait_users`), resolved by canonical FQCN.
    pub fn indexed_direct_subtype_classes(
        &self,
        class_fqn: &str,
        files: &[Arc<str>],
        include_trait_users: bool,
    ) -> Result<Vec<SubtypeClassSite>, Cancelled> {
        self.subtype_classes_memoized(class_fqn, files, include_trait_users, true)
    }

    fn subtype_classes_memoized(
        &self,
        class_fqn: &str,
        files: &[Arc<str>],
        include_trait_users: bool,
        direct_only: bool,
    ) -> Result<Vec<SubtypeClassSite>, Cancelled> {
        catch(|| {
            let key = SubtypeQueryCacheKey {
                class_fqn: class_fqn.trim_start_matches('\\').to_ascii_lowercase(),
                include_trait_users,
                direct_only,
                generation: self.query_cache_generation(),
                files_hash: hash_files(files),
            };
            if let Some(hit) = self.index.subtype_queries.get(&key) {
                return hit;
            }
            let out =
                self.subtype_classes_uncached(class_fqn, files, include_trait_users, direct_only);
            if let Err(cancelled) = self.ensure_no_retire_since(key.generation) {
                unwind(cancelled);
            }
            // See `memoize_references` for why a moved generation skips.
            let generation = self.query_cache_generation();
            if generation == key.generation {
                self.index.subtype_queries.insert(generation, key, &out);
            }
            out
        })
    }

    fn subtype_classes_uncached(
        &self,
        class_fqn: &str,
        files: &[Arc<str>],
        include_trait_users: bool,
        direct_only: bool,
    ) -> Vec<SubtypeClassSite> {
        let db = &self.db;
        let mut scanned: HashSet<String> = HashSet::default();
        let mut pending: Vec<String> = vec![class_fqn.trim_start_matches('\\').to_string()];
        let mut sites: Vec<crate::db::SubtypeSite> = Vec::new();
        while !pending.is_empty() {
            // Short names only discover stale/uncommitted files worth
            // collecting; the result itself comes from the edge index.
            let needles: Vec<String> = pending
                .drain(..)
                .filter(|f| scanned.insert(f.clone()))
                .map(|f| crate::db::subtype_index::short_name_of(&f).to_string())
                .collect();
            if !needles.is_empty() {
                self.commit_defs_for_matching(files, &needles);
            }
            sites = db.subtype_sites_of(class_fqn, include_trait_users, direct_only);
            if direct_only {
                break;
            }
            pending = sites
                .iter()
                .map(|s| s.fqcn.trim_start_matches('\\').to_string())
                .filter(|f| !scanned.contains(f))
                .collect();
        }
        let mut out: Vec<SubtypeClassSite> = sites
            .into_iter()
            .filter_map(|s| {
                let loc = s.location.as_ref()?;
                let short = crate::db::subtype_index::short_name_of(&s.fqcn).to_string();
                let range = self.refine_location_to_name(loc, &short);
                Some(SubtypeClassSite {
                    fqcn: s.fqcn,
                    kind: s.kind,
                    is_abstract: s.is_abstract,
                    file: s.file,
                    range,
                })
            })
            .collect();
        // Anonymous classes never reach the definition collector; their
        // `new class implements X {}` sites are recorded under the resolved
        // canonical parent FQCN during body analysis.
        let root_lc = class_fqn.trim_start_matches('\\').to_ascii_lowercase();
        let scope: HashSet<&str> = files.iter().map(|f| f.as_ref()).collect();
        for (file, line, cs, ce) in db.reference_locations(&format!("impl:{root_lc}")) {
            if !scope.contains(file.as_ref()) {
                continue;
            }
            let range = span_range(line, cs as u32, ce as u32);
            if out.iter().any(|s| s.file == file && s.range == range) {
                continue;
            }
            out.push(SubtypeClassSite {
                fqcn: Arc::from("class@anonymous"),
                kind: crate::db::ClassLikeKind::Class,
                is_abstract: false,
                file,
                range,
            });
        }
        out
    }

    /// Concrete implementations of `class_fqn::method` across its transitive
    /// subtypes: the same-named non-abstract method available to each subtype
    /// (its own declaration, or one inherited/composed from a parent, trait,
    /// or mixin), as `(subtype fqcn, file, name range)`. Subtypes resolving to
    /// the same declaring location collapse to a single entry.
    #[allow(clippy::type_complexity)]
    pub fn indexed_method_implementations(
        &self,
        class_fqn: &str,
        method: &str,
        files: &[Arc<str>],
    ) -> Result<Vec<(Arc<str>, Arc<str>, crate::Range)>, Cancelled> {
        let subs = self.indexed_subtype_classes(class_fqn, files, false)?;
        catch(|| {
            let db = &self.db;
            let mut out: Vec<(Arc<str>, Arc<str>, crate::Range)> = Vec::new();
            for sub in &subs {
                let here = crate::db::Fqcn::from_str(db, sub.fqcn.as_ref());
                let Some((_, m)) = crate::db::find_method_in_chain(db, here, method) else {
                    continue;
                };
                if m.is_abstract {
                    continue;
                }
                let Some(loc) = m.location.as_ref() else {
                    continue;
                };
                let range = self.refine_location_to_name(loc, method);
                out.push((sub.fqcn.clone(), loc.file.clone(), range));
            }
            out.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.start.line.cmp(&b.2.start.line)));
            out.dedup_by(|a, b| a.1 == b.1 && a.2 == b.2);
            out
        })
    }

    /// Commit definitions (class edges + freshness) for every file in `files`
    /// that is stale (committed against older text) or that has never been
    /// committed and mentions one of `shorts` as a whole identifier.
    ///
    /// The textual gate answers from the shared per-file mention cache — the
    /// same one [`Self::indexed_references_to`]'s gate populates — so a file
    /// scanned by either consumer answers the other with a set lookup. A file
    /// the cache can't answer for is scanned once against the whole name
    /// universe and recorded.
    ///
    /// Unwinds with [`Cancelled`] when a file was retired after this
    /// snapshot, once every other file is committed.
    fn commit_defs_for_matching(&self, files: &[Arc<str>], shorts: &[String]) {
        use rayon::prelude::*;

        // Admit the frontier names before preparing, so every needle gets a
        // real query (a declared class's short name is already in the
        // universe from indexing — admission then changes nothing).
        self.db
            .add_literal_mention_names(shorts.iter().map(|s| s.as_str()));
        let queries: Vec<_> = shorts
            .iter()
            .filter_map(|s| self.db.prepare_class_mention_query(s))
            .collect();
        let mention_scanner = self.db.class_mention_scanner();
        // Admission guarantees a query per needle and a non-empty universe;
        // anything else is defensive — the gate then admits every candidate
        // (recommit rather than skip, the conservative direction).
        let use_mentions = queries.len() == shorts.len() && mention_scanner.is_some();
        type Work = (
            Arc<str>,
            crate::db::SourceText,
            Vec<crate::db::SubtypeEntry>,
        );
        let index = &*self.index;
        let results: Vec<(Option<Work>, Option<MentionScanRecord>)> = files
            .par_iter()
            .map_with(self.db.clone(), |db, path| {
                let Some(sf) = db.lookup_source_file(path.as_ref()) else {
                    return (None, None);
                };
                let text = sf.contents(&*db as &dyn MirDatabase).clone();
                let freshness = index.defs_freshness(sf, &text);
                if freshness == DefsFreshness::Fresh {
                    return (None, None);
                }
                // Never-committed files must mention a frontier name; stale
                // (previously committed) files recommit unconditionally —
                // their classes may have re-parented.
                let mut scan_rec: Option<MentionScanRecord> = None;
                if use_mentions && freshness == DefsFreshness::Uncommitted {
                    let mut answer = Some(false);
                    for q in &queries {
                        match db.class_mention_answer(path.as_ref(), q, &text) {
                            Some(true) => {
                                answer = Some(true);
                                break;
                            }
                            Some(false) => {}
                            None => answer = None,
                        }
                    }
                    let hit = match answer {
                        Some(hit) => hit,
                        None => {
                            // Uncoverable entry: one scan answers every
                            // query and is recorded below.
                            let scanner = mention_scanner.as_ref().unwrap();
                            let names = scanner.scan(&text.text());
                            let hit = queries.iter().any(|q| names.contains(q));
                            scan_rec = Some((path.clone(), text.clone(), names));
                            hit
                        }
                    };
                    if !hit {
                        return (None, scan_rec);
                    }
                }
                let defs = crate::db::collect_file_definitions(&*db as &dyn MirDatabase, sf);
                let entries = crate::db::subtype_index::entries_from_slice(&defs.slice);
                (Some((path.clone(), text, entries)), scan_rec)
            })
            .collect();
        // Record the fallback scans regardless of hit/miss: each is a
        // complete, current mention set for its file, so the next round's
        // (and the references gate's) checks become set lookups.
        let mut refused = Ok(());
        for (work, scan_rec) in results {
            if let (Some(scanner), Some((file, text, names))) = (&mention_scanner, scan_rec) {
                self.db
                    .set_file_class_mentions(&file, &text, scanner.epoch(), names);
            }
            if let Some((file, text, entries)) = work {
                if let Err(cancelled) = self.index.commit_class_edges(
                    &self.db,
                    &file,
                    &text,
                    entries,
                    self.retire_epoch,
                ) {
                    refused = Err(cancelled);
                }
            }
        }
        if let Err(cancelled) = refused {
            unwind(cancelled);
        }
    }

    /// Class-level issues (inheritance violations, abstract-method gaps,
    /// override incompatibilities) for `files`.
    ///
    /// These checks are cross-file by nature and are not emitted by
    /// [`Self::analyze`]. Circular-inheritance checks always run against the
    /// full workspace graph regardless of the `files` filter — a cycle is a
    /// workspace-wide problem.
    pub fn class_issues(&self, files: &[Arc<str>]) -> Result<Vec<crate::Issue>, Cancelled> {
        catch(|| {
            let db = &self.db;
            let file_set: HashSet<Arc<str>> = files.iter().cloned().collect();
            let file_data: Vec<(Arc<str>, Arc<str>)> = files
                .iter()
                .filter_map(|f| {
                    let sf = db.lookup_source_file(f)?;
                    Some((f.clone(), sf.text(db as &dyn MirDatabase).clone()))
                })
                .collect();
            crate::class::ClassAnalyzer::with_files(db, file_set, &file_data).analyze_all()
        })
    }

    /// Collector-phase issues (e.g. `BackedEnumCaseTypeMismatch`,
    /// `InvalidReadonlyPropertyDeclaration`, `InvalidDocblock`, and raw parse
    /// errors) for `files`.
    ///
    /// These are found while building a file's declaration slice, before body
    /// analysis or cross-file class checks run — neither [`Self::analyze`]
    /// nor [`Self::class_issues`] reports them, so a caller merging just those
    /// two sources silently drops every collector-time diagnostic.
    pub fn collector_issues(&self, files: &[Arc<str>]) -> Result<Vec<crate::Issue>, Cancelled> {
        catch(|| {
            files
                .iter()
                .filter_map(|f| self.db.lookup_source_file(f))
                .flat_map(|sf| {
                    crate::db::collect_file_definitions(&self.db, sf)
                        .issues
                        .as_ref()
                        .clone()
                })
                .collect()
        })
    }

    /// Admission predicate for [`Self::stale_reference_candidates_unguarded`]; see
    /// [`ReferenceGate`] and `reference_gate_needles`.
    ///
    /// Instance/static methods other than `__construct`/`__invoke` on a
    /// resolvable owner gate on the member name alone: every call site
    /// spells it (`->name(`, `::name(`), while the owner's short name would
    /// admit every file mentioning the class for any reason.
    /// `__construct` gates on the owner's short name plus the raw call tokens
    /// `->__construct` / `::__construct`. `__invoke` keeps the general
    /// owner/name gate because `$obj()` call sites do not spell `__invoke`.
    pub(super) fn reference_gate(&self, symbol: &crate::Name) -> ReferenceGate {
        ReferenceGate::for_symbol(&self.db, symbol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::{fresh_session, TestSession};
    use crate::{AnalysisSession, IndexCancel, Name, ReferenceIncludes};
    use salsa::Database as _;

    const BASE: &str =
        "<?php\nclass Base { public function run(): void {} public function stop(): void {} }\n";
    const CALLS_RUN: &str = "<?php\nfunction go(Base $b): void { $b->run(); }\n";
    const CALLS_STOP: &str = "<?php\nfunction go(Base $b): void { $b->stop(); }\n";

    /// Pins the warm pass's commit landing after an owner text write has
    /// started but before it applies: the commit must not leave the file
    /// fresh for the incoming text.
    #[test]
    fn warm_commit_racing_a_text_write_leaves_the_file_stale() {
        let (mut session, files) = prepared_workspace(CALLS_RUN);
        let snap = session.snapshot();
        let mut pass = snap
            .stage_warm(&files[1..], &IndexCancel::new(), false, false)
            .unwrap()
            .unwrap();

        let caller = files[1].clone();
        let writer = std::thread::spawn(move || {
            session.upsert_source_file(caller, Arc::from(CALLS_STOP), salsa::Durability::LOW);
            session
        });
        await_pending_write(&snap);
        snap.commit_warm(&mut pass).unwrap();
        drop(snap);
        let mut session = writer.join().unwrap();

        assert_eq!(callers_of(&mut session, &files, "stop"), [files[1].clone()]);
        assert!(callers_of(&mut session, &files, "run").is_empty());
    }

    fn many_callers_workspace(count: usize) -> (TestSession, Vec<Arc<str>>) {
        let mut session = fresh_session(PhpVersion::LATEST);
        session.ingest_file(Arc::from("base.php"), Arc::from(BASE));
        let callers: Vec<Arc<str>> = (0..count)
            .map(|i| Arc::from(format!("caller{i}.php")))
            .collect();
        for caller in &callers {
            session.ingest_file(caller.clone(), Arc::from(CALLS_RUN));
        }
        session.prepare_for_query(None);
        (session, callers)
    }

    #[test]
    fn parallel_warm_keeps_file_order_and_commits_every_file() {
        let (mut session, callers) = many_callers_workspace(24);
        let snap = session.snapshot();
        let analyzed = snap
            .reanalyze_files(&callers, &IndexCancel::new())
            .unwrap()
            .unwrap();
        drop(snap);

        let order: Vec<_> = analyzed.into_iter().map(|(file, _)| file).collect();
        assert_eq!(order, callers);
        let mut found = callers_of(&mut session, &callers, "run");
        found.sort();
        let mut expected = callers.clone();
        expected.sort();
        assert_eq!(found, expected);
    }

    #[test]
    fn worker_cancellation_stops_the_pass_and_reaches_the_caller() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let files: Vec<Arc<str>> = (0..4000).map(|i| Arc::from(format!("f{i}.php"))).collect();
        let started = AtomicUsize::new(0);
        let db = MirDbStorage::default();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            stage_in_parallel::<()>(&db, &files, &IndexCancel::new(), true, |_, _| {
                if started.fetch_add(1, Ordering::Relaxed) == 2 {
                    std::panic::resume_unwind(Box::new(Cancelled::PendingWrite));
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
                None
            })
        }));

        let Err(payload) = outcome else {
            panic!("cancellation must reach the caller");
        };
        assert!(payload.is::<Cancelled>());
        assert!(started.load(Ordering::Relaxed) < files.len());
    }

    #[test]
    fn worker_panic_skips_only_its_file() {
        for parallel in [true, false] {
            let files: Vec<Arc<str>> = (0..64).map(|i| Arc::from(format!("f{i}.php"))).collect();
            let db = MirDbStorage::default();
            let staged =
                stage_in_parallel(&db, &files, &IndexCancel::new(), parallel, |_, path| {
                    if path.as_ref() == "f7.php" {
                        std::panic::resume_unwind(Box::new("worker boom"));
                    }
                    Some(path.clone())
                })
                .expect("a panic doesn't cancel the pass");
            assert_eq!(staged.len(), files.len() - 1);
            assert!(!staged.iter().any(|p| p.as_ref() == "f7.php"));
        }
    }

    #[test]
    fn serial_mode_never_spawns_workers() {
        let files: Vec<Arc<str>> = (0..16).map(|i| Arc::from(format!("f{i}.php"))).collect();
        let caller = std::thread::current().id();
        let db = MirDbStorage::default();
        let staged = stage_in_parallel::<()>(&db, &files, &IndexCancel::new(), false, |_, _| {
            assert_eq!(std::thread::current().id(), caller);
            None
        });
        assert!(staged.is_some());
    }

    #[test]
    fn parallel_warm_stops_when_cancelled() {
        let (session, callers) = many_callers_workspace(24);
        let cancel = IndexCancel::new();
        cancel.cancel();
        let snap = session.snapshot();
        assert!(!snap.warm_files(&callers, &cancel).unwrap());
    }

    #[test]
    fn warm_commit_after_an_ingest_retired_the_file_is_refused() {
        let (session, files) = prepared_workspace(CALLS_RUN);
        let snap = session.snapshot();
        let mut pass = snap
            .stage_warm(&files[1..], &IndexCancel::new(), false, false)
            .unwrap()
            .unwrap();

        let caller = files[1].clone();
        let writer = std::thread::spawn(move || {
            let mut session = session;
            session.ingest_file(caller, Arc::from(CALLS_STOP));
            session
        });
        await_pending_write(&snap);
        assert!(snap.commit_warm(&mut pass).is_err());
        drop(snap);
        let mut session = writer.join().unwrap();

        assert!(callers_of(&mut session, &files, "run").is_empty());
        assert_eq!(callers_of(&mut session, &files, "stop"), [files[1].clone()]);
    }

    #[test]
    fn commits_after_invalidate_file_retired_the_file_are_refused() {
        const CHILD_CALLS_RUN: &str =
            "<?php\nclass Child extends Base {}\nfunction go(Base $b): void { $b->run(); }\n";
        let (session, files) = prepared_workspace(CHILD_CALLS_RUN);
        let snap = session.snapshot();
        let mut pass = snap
            .stage_warm(&files[1..], &IndexCancel::new(), false, false)
            .unwrap()
            .unwrap();
        let parsed = php_rs_parser::parse(CHILD_CALLS_RUN);

        let caller = files[1].clone();
        let writer = std::thread::spawn(move || {
            let mut session = session;
            session.invalidate_file(&caller);
            session
        });
        await_pending_write(&snap);
        assert!(snap.commit_warm(&mut pass).is_err());
        assert!(snap
            .analyze(
                files[1].clone(),
                CHILD_CALLS_RUN,
                &parsed.program,
                &parsed.source_map
            )
            .is_err());
        drop(snap);
        let mut session = writer.join().unwrap();

        assert!(callers_of(&mut session, &files, "run").is_empty());
        assert!(session
            .indexed_subtype_classes("Base", &files, false)
            .is_empty());
    }

    #[test]
    fn cancelled_reference_commit_reports_cancellation() {
        let (mut session, files) = prepared_workspace(CALLS_RUN);
        let snap = session.snapshot();
        let stale = snap.stale_reference_candidates_unguarded(&Name::method("Base", "run"), &files);
        assert!(stale.contains(&files[1]));

        let caller = files[1].clone();
        let writer = std::thread::spawn(move || {
            session.upsert_source_file(caller, Arc::from(CALLS_STOP), salsa::Durability::LOW);
            session
        });
        await_pending_write(&snap);
        assert!(snap
            .commit_reference_candidates(&stale, &IndexCancel::new())
            .is_err());
        drop(snap);
        writer.join().unwrap();
    }

    /// Top-level code only: ingesting it defines no symbols, so the ingest
    /// itself writes nothing to salsa.
    const ROUTES_CALLS_RUN: &str = "<?php\n(new Base())->run();\n";

    /// A workspace whose `routes.php` is registered and committed by a
    /// references query but was never passed through `ingest_file` — the
    /// state of a file an editor opens after the initial scan.
    fn registered_routes_workspace() -> (TestSession, Vec<Arc<str>>) {
        let mut session = fresh_session(PhpVersion::LATEST);
        let files: Vec<Arc<str>> = vec![Arc::from("base.php"), Arc::from("routes.php")];
        session.ingest_file(files[0].clone(), Arc::from(BASE));
        session.upsert_source_file(
            files[1].clone(),
            Arc::from(ROUTES_CALLS_RUN),
            salsa::Durability::LOW,
        );
        session.prepare_for_query(None);
        assert_eq!(callers_of(&mut session, &files, "run"), [files[1].clone()]);
        (session, files)
    }

    /// Opening the file lands between a query's freshness pass and its
    /// posting read. Nothing cancels the query, so it must still see the
    /// file's postings — and must not memoize a result without them.
    #[test]
    fn ingest_of_unchanged_text_mid_query_keeps_references() {
        let (mut session, files) = registered_routes_workspace();
        let symbol = Name::method("Base", "run");
        let revision = session.text_revision();

        let snap = session.snapshot();
        let key = snap.reference_query_key(&symbol, &files, false, ReferenceIncludes::Plain);
        assert!(snap
            .stale_reference_candidates_unguarded(&symbol, &files)
            .is_empty());
        session.ingest_file(files[1].clone(), Arc::from(ROUTES_CALLS_RUN));
        let out = snap.read_references(&symbol, &files, false, ReferenceIncludes::Plain);
        assert!(snap.ensure_no_retire_since(key.generation).is_ok());
        snap.memoize_references(key, &out);
        drop(snap);

        assert_eq!(session.text_revision(), revision, "ingest wrote salsa");
        assert_eq!(
            out.into_iter().map(|(file, _)| file).collect::<Vec<_>>(),
            [files[1].clone()]
        );
        assert_eq!(callers_of(&mut session, &files, "run"), [files[1].clone()]);
    }

    /// Any retire without a salsa write (e.g. `re_analyze_file` on unchanged
    /// text, between its clear and re-record) must cancel a query that read
    /// the cleared postings and keep its result out of the memo.
    #[test]
    fn query_spanning_a_retirement_is_cancelled_and_not_memoized() {
        let (mut session, files) = registered_routes_workspace();
        let symbol = Name::method("Base", "run");

        let snap = session.snapshot();
        let key = snap.reference_query_key(&symbol, &files, false, ReferenceIncludes::Plain);
        assert!(snap
            .stale_reference_candidates_unguarded(&symbol, &files)
            .is_empty());
        session
            .index
            .retire_references(&session.db.salsa, files[1].as_ref());
        let out = snap.read_references(&symbol, &files, false, ReferenceIncludes::Plain);
        assert!(out.is_empty());
        assert!(snap.ensure_no_retire_since(key.generation).is_err());
        snap.memoize_references(key, &out);
        drop(snap);

        let hits = session.ref_query_cache_hits();
        assert_eq!(callers_of(&mut session, &files, "run"), [files[1].clone()]);
        assert_eq!(session.ref_query_cache_hits(), hits);
    }

    /// The cache-hit fast path replaces postings without a salsa write, so
    /// it must retire like the analysis path: a query spanning it cancels.
    #[test]
    fn re_analyze_file_cache_hit_cancels_spanning_queries() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = AnalysisSession::new(PhpVersion::LATEST).with_cache_dir(dir.path());
        let files: Vec<Arc<str>> = vec![Arc::from("base.php"), Arc::from("caller.php")];
        let opts = crate::BatchOptions::new();
        session.ingest_file(files[0].clone(), Arc::from(BASE));
        session.re_analyze_file(&files[1], CALLS_RUN, &opts);
        session.prepare_for_query(None);
        assert_eq!(callers_of(&mut session, &files, "run"), [files[1].clone()]);

        let symbol = Name::method("Base", "run");
        let snap = session.snapshot();
        let key = snap.reference_query_key(&symbol, &files, false, ReferenceIncludes::Plain);
        let revision = session.text_revision();
        session.re_analyze_file(&files[1], CALLS_RUN, &opts);
        assert_eq!(session.text_revision(), revision, "took the analysis path");
        assert!(snap.ensure_no_retire_since(key.generation).is_err());
        drop(snap);

        assert_eq!(callers_of(&mut session, &files, "run"), [files[1].clone()]);
    }

    fn prepared_workspace(caller_text: &str) -> (TestSession, Vec<Arc<str>>) {
        let mut session = fresh_session(PhpVersion::LATEST);
        let files: Vec<Arc<str>> = vec![Arc::from("base.php"), Arc::from("caller.php")];
        session.ingest_file(files[0].clone(), Arc::from(BASE));
        session.ingest_file(files[1].clone(), Arc::from(caller_text));
        session.prepare_for_query(Some(&files[1]));
        (session, files)
    }

    /// Spins until an owner write has tripped cancellation; the writer then
    /// waits for `snap` to drop before applying.
    fn await_pending_write(snap: &AnalysisSnapshot) {
        while catch(|| snap.db.unwind_if_revision_cancelled()).is_ok() {
            std::thread::yield_now();
        }
    }

    fn callers_of(
        session: &mut AnalysisSession,
        files: &[Arc<str>],
        method: &str,
    ) -> Vec<Arc<str>> {
        session
            .indexed_references_to(
                &Name::method("Base", method),
                files,
                false,
                ReferenceIncludes::Plain,
                &|| false,
            )
            .unwrap()
            .into_iter()
            .map(|(file, _)| file)
            .collect()
    }

    /// Everything a whole-file analysis leaves behind that a later one could
    /// observe: loaded dependencies, the warm-up skip mark, and the result.
    #[derive(Debug, PartialEq)]
    struct AnalysisOutcome {
        issues: Vec<String>,
        symbols: usize,
        vendor_class_loaded: bool,
        vendor_function_loaded: bool,
        eager_files_drained: bool,
        stubs_loaded: usize,
        prepared: bool,
        prepare_generation: u64,
        references: Vec<String>,
    }

    const DEPENDENT: &str = "<?php\nnamespace App;\nfunction go(\\Vendor\\Base $b): void { vendor_helper('x'); new \\ArrayObject(); }\n";

    fn composer_project(root: &std::path::Path) -> AnalysisSession {
        let vendor = root.join("vendor");
        std::fs::create_dir_all(vendor.join("composer")).unwrap();
        std::fs::create_dir_all(vendor.join("helpers")).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(
            vendor.join("composer/autoload_files.php"),
            "<?php\n$vendorDir = dirname(__DIR__);\n$baseDir = dirname($vendorDir);\nreturn array(\n    'abc123' => $vendorDir . '/helpers/functions.php',\n);\n",
        )
        .unwrap();
        for empty in ["psr4", "classmap", "namespaces"] {
            std::fs::write(
                vendor.join(format!("composer/autoload_{empty}.php")),
                "<?php\nreturn [];\n",
            )
            .unwrap();
        }
        std::fs::write(
            vendor.join("helpers/functions.php"),
            "<?php\nfunction vendor_helper(string $s): string { return $s; }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("lib/Base.php"),
            "<?php\nnamespace Vendor;\nclass Base {}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("composer.json"),
            r#"{"autoload":{"psr-4":{"App\\":"src/","Vendor\\":"lib/"}}}"#,
        )
        .unwrap();
        let psr4 = crate::composer::Psr4Map::from_composer(root).unwrap();
        AnalysisSession::new(PhpVersion::LATEST).with_psr4(Arc::new(psr4))
    }

    fn outcome(
        session: &AnalysisSession,
        file: &Arc<str>,
        analysis: crate::FileAnalysis,
    ) -> AnalysisOutcome {
        let text = {
            let view = session.db_view();
            let db = view.db();
            db.lookup_source_file(file)
                .unwrap()
                .contents(db as &dyn MirDatabase)
                .clone()
        };
        AnalysisOutcome {
            issues: analysis
                .issues
                .iter()
                .map(|i| format!("{:?}", i.kind))
                .collect(),
            symbols: analysis.symbols().len(),
            vendor_class_loaded: {
                let view = session.db_view();
                let db = view.db();
                crate::db::class_like_indexed(db, crate::db::Fqcn::from_str(db, "Vendor\\Base"))
            },
            vendor_function_loaded: session.contains_function("vendor_helper"),
            eager_files_drained: session.pending_eager_function_files.is_none(),
            stubs_loaded: session.loaded_stub_count(),
            prepared: session.is_prepared_for_analysis(
                file,
                &text,
                session.prepare_generation_snapshot(),
            ),
            prepare_generation: session.prepare_generation_snapshot(),
            references: ["cls:Vendor\\Base", "fn:vendor_helper", "cls:ArrayObject"]
                .into_iter()
                .map(|key| format!("{key}={:?}", session.reference_locations(key)))
                .collect(),
        }
    }

    /// A host that ingests + `prepare_for_query(Some(file))` under its lock and
    /// then runs `AnalysisSnapshot::analyze` leaves the session as
    /// `FileAnalyzer::analyze` does, including the warm-up skip mark.
    #[test]
    fn prepare_for_query_then_snapshot_analyze_matches_file_analyzer() {
        let file: Arc<str> = Arc::from("consumer.php");
        let parsed = php_rs_parser::parse(DEPENDENT);

        let root = tempfile::tempdir().unwrap();
        let mut via_analyzer = composer_project(root.path());
        via_analyzer.ingest_file(file.clone(), Arc::from(DEPENDENT));
        let analysis = crate::FileAnalyzer::new(&mut via_analyzer).analyze(
            file.clone(),
            DEPENDENT,
            &parsed.program,
            &parsed.source_map,
        );
        let expected = outcome(&via_analyzer, &file, analysis);

        let root = tempfile::tempdir().unwrap();
        let mut via_snapshot = composer_project(root.path());
        via_snapshot.ingest_file(file.clone(), Arc::from(DEPENDENT));
        via_snapshot.prepare_for_query(Some(&file));
        let analysis = via_snapshot
            .snapshot()
            .analyze(file.clone(), DEPENDENT, &parsed.program, &parsed.source_map)
            .unwrap();
        let actual = outcome(&via_snapshot, &file, analysis);

        assert!(
            expected.prepared && expected.vendor_function_loaded,
            "{expected:#?}"
        );
        assert_eq!(actual, expected);
    }

    /// `FileAnalyzer::analyze` warms up from the AST it is handed, so it works
    /// on a file never ingested; `prepare_for_query` finds no input to warm
    /// from, so the host must ingest before the snapshot analysis.
    #[test]
    fn prepare_for_query_warms_nothing_for_a_file_that_was_never_ingested() {
        let file: Arc<str> = Arc::from("consumer.php");
        let parsed = php_rs_parser::parse(DEPENDENT);
        let unresolved = |analysis: &crate::FileAnalysis| {
            analysis
                .issues
                .iter()
                .any(|i| matches!(i.kind, crate::IssueKind::UndefinedFunction { .. }))
        };

        let root = tempfile::tempdir().unwrap();
        let mut via_analyzer = composer_project(root.path());
        let analysis = crate::FileAnalyzer::new(&mut via_analyzer).analyze(
            file.clone(),
            DEPENDENT,
            &parsed.program,
            &parsed.source_map,
        );
        assert!(!unresolved(&analysis), "{:?}", analysis.issues);

        let root = tempfile::tempdir().unwrap();
        let mut via_snapshot = composer_project(root.path());
        via_snapshot.prepare_for_query(Some(&file));
        let analysis = via_snapshot
            .snapshot()
            .analyze(file, DEPENDENT, &parsed.program, &parsed.source_map)
            .unwrap();
        assert!(unresolved(&analysis), "{:?}", analysis.issues);
    }
}
