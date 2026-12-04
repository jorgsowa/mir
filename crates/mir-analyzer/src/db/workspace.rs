//! Pull-path workspace enumeration.
//!
//! A single `WorkspaceRevision` salsa input holds a monotonic counter
//! bumped whenever a file is added or removed (`upsert_source_file` /
//! `remove_source_file`). Edits to existing files don't bump the
//! revision; they invalidate `collect_file_definitions` directly.
//!
//! Tracked aggregators (`workspace_classes`, `workspace_functions`)
//! read `WorkspaceRevision::revision` to anchor on the set of files,
//! then enumerate via the off-salsa `source_files` registry and demand
//! `collect_file_definitions` / `collect_file_declarations` per file.

use std::ops::Range;
use std::sync::Arc;
use std::{fmt, fmt::Formatter};

use mir_types::Name;
use rustc_hash::FxHashMap;

use crate::db::{collect_file_definitions, MirDatabase, SourceFile};

#[salsa::input]
pub struct WorkspaceRevision {
    pub revision: u64,
}

#[salsa::tracked]
pub fn workspace_classes(db: &dyn MirDatabase) -> Arc<[Name]> {
    let _ = db.workspace_revision().revision(db);

    let files = db.all_source_files();
    let mut out: Vec<Name> = Vec::new();
    for file in files.iter() {
        let decls = collect_file_declarations(db, *file);
        out.extend(decls.class_like().map(|decl| decl.name));
    }
    Arc::from(out)
}

#[salsa::tracked]
pub fn workspace_functions(db: &dyn MirDatabase) -> Arc<[Name]> {
    let _ = db.workspace_revision().revision(db);

    let files = db.all_source_files();
    let mut out: Vec<Name> = Vec::new();
    for file in files.iter() {
        let decls = collect_file_declarations(db, *file);
        out.extend(decls.functions().map(|decl| decl.name));
    }
    Arc::from(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FileDecl {
    pub name: Name,
    key: Name,
    pub loc: SymbolLoc,
}

impl fmt::Debug for FileDecl {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileDecl")
            .field("name", &self.name.as_str())
            .field("loc", &self.loc)
            .finish()
    }
}

impl FileDecl {
    pub fn lookup_key(self) -> Name {
        self.key
    }
}

#[derive(Clone)]
pub struct FileDeclarations {
    file: SourceFile,
    rows: Arc<[FileDeclRow]>,
    class_like: Range<usize>,
    functions: Range<usize>,
    constants: Range<usize>,
}

impl fmt::Debug for FileDeclarations {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileDeclarations")
            .field("class_like", &self.class_like().collect::<Vec<_>>())
            .field("functions", &self.functions().collect::<Vec<_>>())
            .field("constants", &self.constants().collect::<Vec<_>>())
            .finish()
    }
}

impl FileDeclarations {
    pub fn class_like(&self) -> impl ExactSizeIterator<Item = FileDecl> + '_ {
        self.rows[self.class_like.clone()]
            .iter()
            .map(|row| row.materialize(self.file))
    }

    pub fn functions(&self) -> impl ExactSizeIterator<Item = FileDecl> + '_ {
        self.rows[self.functions.clone()]
            .iter()
            .map(|row| row.materialize(self.file))
    }

    pub fn constants(&self) -> impl ExactSizeIterator<Item = FileDecl> + '_ {
        self.rows[self.constants.clone()]
            .iter()
            .map(|row| row.materialize(self.file))
    }

    pub fn class_like_at(&self, idx: usize) -> Option<FileDecl> {
        self.rows
            .get(self.class_like.start + idx)
            .map(|row| row.materialize(self.file))
            .filter(|_| idx < self.class_like.len())
    }
}

// Rows carry the symbol kind and slot the workspace index stores, so a kind
// change (`class Foo` -> `interface Foo`) must not compare equal.
impl PartialEq for FileDeclarations {
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file
            && self.class_like == other.class_like
            && self.functions == other.functions
            && self.constants == other.constants
            && self.rows == other.rows
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileDeclRow {
    name: Name,
    key: Name,
    packed_loc: PackedSymbolLoc,
}

impl FileDeclRow {
    fn materialize(self, file: SourceFile) -> FileDecl {
        FileDecl {
            name: self.name,
            key: self.key,
            loc: self.packed_loc.materialize(file),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PackedSymbolLoc(u32);

impl PackedSymbolLoc {
    const CLASS: u32 = 0;
    const INTERFACE: u32 = 1;
    const TRAIT: u32 = 2;
    const ENUM: u32 = 3;
    const FUNCTION: u32 = 4;
    const CONSTANT: u32 = 5;

    fn from_symbol_loc(loc: SymbolLoc) -> Self {
        let (kind, idx) = match loc {
            SymbolLoc::Class { idx, .. } => (Self::CLASS, idx as u32),
            SymbolLoc::Interface { idx, .. } => (Self::INTERFACE, idx as u32),
            SymbolLoc::Trait { idx, .. } => (Self::TRAIT, idx as u32),
            SymbolLoc::Enum { idx, .. } => (Self::ENUM, idx as u32),
            SymbolLoc::Function { idx, .. } => (Self::FUNCTION, idx as u32),
            SymbolLoc::Constant { idx, .. } => (Self::CONSTANT, idx as u32),
        };
        Self((idx << 3) | kind)
    }

    fn materialize(self, file: SourceFile) -> SymbolLoc {
        let idx = (self.0 >> 3) as usize;
        match self.0 & 0b111 {
            Self::CLASS => SymbolLoc::Class { file, idx },
            Self::INTERFACE => SymbolLoc::Interface { file, idx },
            Self::TRAIT => SymbolLoc::Trait { file, idx },
            Self::ENUM => SymbolLoc::Enum { file, idx },
            Self::FUNCTION => SymbolLoc::Function { file, idx },
            Self::CONSTANT => SymbolLoc::Constant { file, idx },
            _ => unreachable!("packed symbol kind must stay within 3 bits"),
        }
    }
}

struct FileDeclarationProjection {
    rows: Vec<FileDeclRow>,
    class_like: Range<usize>,
    functions: Range<usize>,
    constants: Range<usize>,
}

#[salsa::tracked]
pub fn collect_file_declarations(db: &dyn MirDatabase, file: SourceFile) -> FileDeclarations {
    let defs = collect_file_definitions(db, file);
    decls_from_slice(&defs.slice, file)
}

pub fn decls_from_slice(
    slice: &mir_codebase::definitions::StubSlice,
    file: SourceFile,
) -> FileDeclarations {
    let projection = declaration_projection_from_slice(slice, file);
    FileDeclarations {
        file,
        rows: Arc::from(projection.rows),
        class_like: projection.class_like,
        functions: projection.functions,
        constants: projection.constants,
    }
}

fn declaration_projection_from_slice(
    slice: &mir_codebase::definitions::StubSlice,
    file: SourceFile,
) -> FileDeclarationProjection {
    let mut rows = Vec::new();

    let class_like_start = rows.len();
    for (idx, c) in slice.classes.iter().enumerate() {
        rows.push(FileDeclRow {
            name: Name::new(c.fqcn.as_ref()),
            key: Name::new(c.fqcn.as_ref()).ascii_lowercase(),
            packed_loc: PackedSymbolLoc::from_symbol_loc(SymbolLoc::Class { file, idx }),
        });
    }
    for (idx, i) in slice.interfaces.iter().enumerate() {
        rows.push(FileDeclRow {
            name: Name::new(i.fqcn.as_ref()),
            key: Name::new(i.fqcn.as_ref()).ascii_lowercase(),
            packed_loc: PackedSymbolLoc::from_symbol_loc(SymbolLoc::Interface { file, idx }),
        });
    }
    for (idx, t) in slice.traits.iter().enumerate() {
        rows.push(FileDeclRow {
            name: Name::new(t.fqcn.as_ref()),
            key: Name::new(t.fqcn.as_ref()).ascii_lowercase(),
            packed_loc: PackedSymbolLoc::from_symbol_loc(SymbolLoc::Trait { file, idx }),
        });
    }
    for (idx, e) in slice.enums.iter().enumerate() {
        rows.push(FileDeclRow {
            name: Name::new(e.fqcn.as_ref()),
            key: Name::new(e.fqcn.as_ref()).ascii_lowercase(),
            packed_loc: PackedSymbolLoc::from_symbol_loc(SymbolLoc::Enum { file, idx }),
        });
    }
    let class_like = class_like_start..rows.len();

    let function_start = rows.len();
    for (idx, f) in slice.functions.iter().enumerate() {
        rows.push(FileDeclRow {
            name: Name::new(f.fqn.as_ref()),
            key: Name::new(f.fqn.as_ref()).ascii_lowercase(),
            packed_loc: PackedSymbolLoc::from_symbol_loc(SymbolLoc::Function { file, idx }),
        });
    }
    let functions = function_start..rows.len();

    let constant_start = rows.len();
    for (idx, (name, _)) in slice.constants.iter().enumerate() {
        rows.push(FileDeclRow {
            name: Name::new(name.as_ref()),
            key: Name::new(name.as_ref()),
            packed_loc: PackedSymbolLoc::from_symbol_loc(SymbolLoc::Constant { file, idx }),
        });
    }
    let constants = constant_start..rows.len();

    FileDeclarationProjection {
        rows,
        class_like,
        functions,
        constants,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SymbolLoc {
    Class { file: SourceFile, idx: usize },
    Interface { file: SourceFile, idx: usize },
    Trait { file: SourceFile, idx: usize },
    Enum { file: SourceFile, idx: usize },
    Function { file: SourceFile, idx: usize },
    Constant { file: SourceFile, idx: usize },
}

impl fmt::Debug for SymbolLoc {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            SymbolLoc::Class { idx, .. } => f.debug_tuple("Class").field(idx).finish(),
            SymbolLoc::Interface { idx, .. } => f.debug_tuple("Interface").field(idx).finish(),
            SymbolLoc::Trait { idx, .. } => f.debug_tuple("Trait").field(idx).finish(),
            SymbolLoc::Enum { idx, .. } => f.debug_tuple("Enum").field(idx).finish(),
            SymbolLoc::Function { idx, .. } => f.debug_tuple("Function").field(idx).finish(),
            SymbolLoc::Constant { idx, .. } => f.debug_tuple("Constant").field(idx).finish(),
        }
    }
}

impl SymbolLoc {
    pub fn file(&self) -> SourceFile {
        match self {
            SymbolLoc::Class { file, .. }
            | SymbolLoc::Interface { file, .. }
            | SymbolLoc::Trait { file, .. }
            | SymbolLoc::Enum { file, .. }
            | SymbolLoc::Function { file, .. }
            | SymbolLoc::Constant { file, .. } => *file,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum SymbolTier {
    NativeStub = 0,
    UserFile = 1,
    UserStub = 2,
}

#[salsa::input]
pub struct WorkspaceSymbolIndexSingleton {
    pub index: WorkspaceSymbolIndex,
    pub revision: u64,
}

#[derive(Clone, Default)]
pub struct WorkspaceSymbolIndex {
    class_like: Arc<FxHashMap<Name, SymbolLoc>>,
    functions: Arc<FxHashMap<Name, SymbolLoc>>,
    constants: Arc<FxHashMap<Name, SymbolLoc>>,
    class_like_collisions: Arc<FxHashMap<Name, Box<[SymbolLoc]>>>,
    function_collisions: Arc<FxHashMap<Name, Box<[SymbolLoc]>>>,
    constant_collisions: Arc<FxHashMap<Name, Box<[SymbolLoc]>>>,
}

impl WorkspaceSymbolIndex {
    pub fn class_like_loc(&self, key: Name) -> Option<SymbolLoc> {
        self.class_like.get(&key).copied()
    }

    pub fn function_loc(&self, key: Name) -> Option<SymbolLoc> {
        self.functions.get(&key).copied()
    }

    pub fn constant_loc(&self, key: Name) -> Option<SymbolLoc> {
        self.constants.get(&key).copied()
    }

    pub(crate) fn class_like_map(&self) -> &FxHashMap<Name, SymbolLoc> {
        &self.class_like
    }

    pub(crate) fn function_map(&self) -> &FxHashMap<Name, SymbolLoc> {
        &self.functions
    }

    pub(crate) fn constant_map(&self) -> &FxHashMap<Name, SymbolLoc> {
        &self.constants
    }

    pub(crate) fn class_like_collisions(&self) -> &FxHashMap<Name, Box<[SymbolLoc]>> {
        &self.class_like_collisions
    }

    pub(crate) fn function_collisions(&self) -> &FxHashMap<Name, Box<[SymbolLoc]>> {
        &self.function_collisions
    }

    pub(crate) fn constant_collisions(&self) -> &FxHashMap<Name, Box<[SymbolLoc]>> {
        &self.constant_collisions
    }
}

impl WorkspaceSymbolIndex {
    pub(crate) fn same_contents(&self, other: &Self) -> bool {
        fn same<V: PartialEq>(a: &Arc<FxHashMap<Name, V>>, b: &Arc<FxHashMap<Name, V>>) -> bool {
            Arc::ptr_eq(a, b) || **a == **b
        }
        same(&self.class_like, &other.class_like)
            && same(&self.functions, &other.functions)
            && same(&self.constants, &other.constants)
            && same(&self.class_like_collisions, &other.class_like_collisions)
            && same(&self.function_collisions, &other.function_collisions)
            && same(&self.constant_collisions, &other.constant_collisions)
    }
}

// Pointer equality on purpose: the fallback walk `workspace_symbol_index` must not backdate,
// or memos computed before the singleton existed would never switch over to it.
impl PartialEq for WorkspaceSymbolIndex {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.class_like, &other.class_like)
            && Arc::ptr_eq(&self.functions, &other.functions)
            && Arc::ptr_eq(&self.constants, &other.constants)
            && Arc::ptr_eq(&self.class_like_collisions, &other.class_like_collisions)
            && Arc::ptr_eq(&self.function_collisions, &other.function_collisions)
            && Arc::ptr_eq(&self.constant_collisions, &other.constant_collisions)
    }
}

pub fn build_workspace_symbol_index(
    class_like: FxHashMap<Name, SymbolLoc>,
    functions: FxHashMap<Name, SymbolLoc>,
    constants: FxHashMap<Name, SymbolLoc>,
    class_like_collisions: FxHashMap<Name, Vec<SymbolLoc>>,
    function_collisions: FxHashMap<Name, Vec<SymbolLoc>>,
    constant_collisions: FxHashMap<Name, Vec<SymbolLoc>>,
) -> WorkspaceSymbolIndex {
    fn freeze(map: FxHashMap<Name, Vec<SymbolLoc>>) -> Arc<FxHashMap<Name, Box<[SymbolLoc]>>> {
        Arc::new(
            map.into_iter()
                .filter_map(|(key, locs)| {
                    (locs.len() > 1).then_some((key, locs.into_boxed_slice()))
                })
                .collect(),
        )
    }

    WorkspaceSymbolIndex {
        class_like: Arc::new(class_like),
        functions: Arc::new(functions),
        constants: Arc::new(constants),
        class_like_collisions: freeze(class_like_collisions),
        function_collisions: freeze(function_collisions),
        constant_collisions: freeze(constant_collisions),
    }
}

pub fn workspace_index(db: &dyn MirDatabase) -> &WorkspaceSymbolIndex {
    if let Some(s) = db.workspace_symbol_index_singleton() {
        s.index(db)
    } else {
        workspace_symbol_index(db)
    }
}

#[salsa::tracked]
pub fn workspace_symbol_index(db: &dyn MirDatabase) -> WorkspaceSymbolIndex {
    let _ = db.workspace_revision().revision(db);
    db.note_workspace_index_walk();

    let files = db.all_source_files();
    let mut class_like: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
    let mut functions: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
    let mut constants: FxHashMap<Name, SymbolLoc> = FxHashMap::default();
    let mut class_like_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
    let mut function_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();
    let mut constant_collisions: FxHashMap<Name, Vec<SymbolLoc>> = FxHashMap::default();

    let user_stub_set: std::collections::HashSet<_> =
        db.user_stub_source_files().into_iter().collect();
    let (native_stubs, user_files): (Vec<SourceFile>, Vec<SourceFile>) = files
        .into_iter()
        .partition(|f| f.path(db).starts_with("stubs/"));

    for file in &native_stubs {
        let decls = collect_file_declarations(db, *file);
        for decl in decls.class_like() {
            insert_symbol(
                &mut class_like,
                &mut class_like_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
        for decl in decls.functions() {
            insert_symbol(
                &mut functions,
                &mut function_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
        for decl in decls.constants() {
            insert_symbol(
                &mut constants,
                &mut constant_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
    }

    for file in &user_files {
        if user_stub_set.contains(file) {
            continue;
        }
        let decls = collect_file_declarations(db, *file);
        for decl in decls.class_like() {
            insert_symbol(
                &mut class_like,
                &mut class_like_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
        for decl in decls.functions() {
            insert_symbol(
                &mut functions,
                &mut function_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
        for decl in decls.constants() {
            insert_symbol(
                &mut constants,
                &mut constant_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
    }

    for file in &user_stub_set {
        let decls = collect_file_declarations(db, *file);
        for decl in decls.class_like() {
            insert_symbol(
                &mut class_like,
                &mut class_like_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
        for decl in decls.functions() {
            insert_symbol(
                &mut functions,
                &mut function_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
        for decl in decls.constants() {
            insert_symbol(
                &mut constants,
                &mut constant_collisions,
                decl.lookup_key(),
                decl.loc,
                db,
                &user_stub_set,
            );
        }
    }

    build_workspace_symbol_index(
        class_like,
        functions,
        constants,
        class_like_collisions,
        function_collisions,
        constant_collisions,
    )
}

fn choose_winner(
    key: Name,
    locs: &[SymbolLoc],
    db: &dyn MirDatabase,
    user_stubs: &std::collections::HashSet<SourceFile>,
) -> Option<SymbolLoc> {
    // Within a tier the winner must not depend on registration order: prefer
    // the file an autoloader maps the name to, then the greatest path, which
    // picks a polyfill's newest-PHP variant (`bootstrap80.php` over `bootstrap.php`).
    let mut best: Option<(SymbolTier, bool, Arc<str>, SymbolLoc)> = None;
    for loc in locs.iter().copied() {
        let tier = symbol_tier(loc, db, user_stubs);
        let path: Arc<str> = loc.file().path(db).as_ref().into();
        let autoloadable = path_matches_name(&path, key.as_str());
        let replace = match &best {
            None => true,
            Some((best_tier, ..)) if tier != *best_tier => tier > *best_tier,
            Some((SymbolTier::NativeStub, ..)) => false,
            Some((_, best_autoloadable, best_path, _)) => {
                (autoloadable, &path) > (*best_autoloadable, best_path)
            }
        };
        if replace {
            best = Some((tier, autoloadable, path, loc));
        }
    }
    best.map(|(.., loc)| loc)
}

/// Whether `path` ends in the PSR-4 location of `name` (`App\Foo` → `App/Foo.php`).
fn path_matches_name(path: &str, name: &str) -> bool {
    let relative = name.trim_start_matches('\\');
    let Some(stem) = path.strip_suffix(".php") else {
        return false;
    };
    let Some(start) = stem.len().checked_sub(relative.len()) else {
        return false;
    };
    let (head, tail) = stem.as_bytes().split_at(start);
    tail.iter().zip(relative.bytes()).all(|(&p, n)| {
        if n == b'\\' {
            std::path::is_separator(char::from(p))
        } else {
            p.eq_ignore_ascii_case(&n)
        }
    }) && head
        .last()
        .is_none_or(|&b| std::path::is_separator(char::from(b)))
}

fn symbol_tier(
    loc: SymbolLoc,
    db: &dyn MirDatabase,
    user_stubs: &std::collections::HashSet<SourceFile>,
) -> SymbolTier {
    if user_stubs.contains(&loc.file()) {
        SymbolTier::UserStub
    } else if loc.file().path(db).starts_with("stubs/") {
        SymbolTier::NativeStub
    } else {
        SymbolTier::UserFile
    }
}

pub(crate) fn insert_symbol(
    winners: &mut FxHashMap<Name, SymbolLoc>,
    collisions: &mut FxHashMap<Name, Vec<SymbolLoc>>,
    key: Name,
    loc: SymbolLoc,
    db: &dyn MirDatabase,
    user_stubs: &std::collections::HashSet<SourceFile>,
) {
    if let Some(bucket) = collisions.get_mut(&key) {
        if !bucket.contains(&loc) {
            bucket.push(loc);
        }
        if let Some(winner) = choose_winner(key, bucket, db, user_stubs) {
            winners.insert(key, winner);
        }
        return;
    }

    match winners.get(&key).copied() {
        None => {
            winners.insert(key, loc);
        }
        Some(existing) if existing == loc => {}
        Some(existing) => {
            let bucket = collisions.entry(key).or_insert_with(|| vec![existing]);
            if !bucket.contains(&loc) {
                bucket.push(loc);
            }
            if let Some(winner) = choose_winner(key, bucket, db, user_stubs) {
                winners.insert(key, winner);
            }
        }
    }
}

pub(crate) fn remove_symbol(
    winners: &mut FxHashMap<Name, SymbolLoc>,
    collisions: &mut FxHashMap<Name, Vec<SymbolLoc>>,
    key: Name,
    loc: SymbolLoc,
    db: &dyn MirDatabase,
    user_stubs: &std::collections::HashSet<SourceFile>,
) {
    if let Some(bucket) = collisions.get_mut(&key) {
        bucket.retain(|candidate| *candidate != loc);
        match bucket.len() {
            0 => {
                collisions.remove(&key);
                winners.remove(&key);
            }
            1 => {
                let winner = bucket[0];
                collisions.remove(&key);
                winners.insert(key, winner);
            }
            _ => {
                if let Some(winner) = choose_winner(key, bucket, db, user_stubs) {
                    winners.insert(key, winner);
                }
            }
        }
        return;
    }

    if winners.get(&key).copied() == Some(loc) {
        winners.remove(&key);
    }
}

#[derive(Clone, Default, Debug)]
pub struct GlobalVarMap(pub Arc<FxHashMap<Arc<str>, mir_types::Type>>);

impl PartialEq for GlobalVarMap {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[salsa::tracked]
pub fn workspace_global_vars(db: &dyn MirDatabase) -> GlobalVarMap {
    let _ = db.workspace_revision().revision(db);

    let files = db.all_source_files();
    // `None` once two declarations disagree: no one type holds in every function importing it.
    let mut out: FxHashMap<Arc<str>, Option<mir_types::Type>> = FxHashMap::default();
    for file in files.iter() {
        let defs = collect_file_definitions(db, *file);
        for (name, ty) in &defs.slice.global_vars {
            let gname: Arc<str> = Arc::from(name.strip_prefix('$').unwrap_or(name.as_ref()));
            match out.entry(gname) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(Some(ty.clone()));
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    if entry.get().as_ref().is_some_and(|held| held != ty) {
                        entry.insert(None);
                    }
                }
            }
        }
    }
    let written = workspace_written_globals(db);
    for (name, ty) in written.0.iter() {
        out.entry(name.clone()).or_insert_with(|| Some(ty.clone()));
    }
    GlobalVarMap(Arc::new(
        out.into_iter()
            .filter_map(|(name, ty)| Some((name, ty?)))
            .collect(),
    ))
}

/// Globals every write in the program sets to a `new` object of one class: that class, or
/// `null` before the code writing it runs.
#[salsa::tracked]
pub fn workspace_written_globals(db: &dyn MirDatabase) -> GlobalVarMap {
    let _ = db.workspace_revision().revision(db);
    let mut written: FxHashMap<Arc<str>, Option<mir_types::Type>> = FxHashMap::default();
    for file in db.all_source_files().iter() {
        let defs = collect_file_definitions(db, *file);
        for (name, ty) in &defs.slice.global_writes {
            match written.entry(name.clone()) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(ty.clone());
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    if entry.get() != ty {
                        entry.insert(None);
                    }
                }
            }
        }
    }
    GlobalVarMap(Arc::new(
        written
            .into_iter()
            .filter_map(|(name, ty)| {
                let mut ty = ty?;
                ty.add_type(mir_types::Atomic::TNull);
                Some((name, ty))
            })
            .collect(),
    ))
}

#[cfg(test)]
mod builder_equivalence_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn tracked_walk_matches_imperative_rebuild() {
        let mut db = crate::db::MirDbStorage::default();
        let native =
            "<?php\nclass Dup {}\nclass StubOnly {}\nfunction dup_fn() {}\nconst DUP = 1;\n";
        let native2 = "<?php\nclass Dup {}\n";
        let user1 =
            "<?php\nclass Dup {}\nclass UserOnly {}\nfunction dup_fn() {}\nconst DUP = 2;\n";
        let user2 = "<?php\nnamespace App;\nclass Dup {}\n";
        let ustub = "<?php\nclass Dup {}\nfunction dup_fn() {}\n";
        db.upsert_source_file_with_durability(
            Arc::from("stubs/std.php"),
            Arc::from(native),
            salsa::Durability::HIGH,
        );
        db.upsert_source_file_with_durability(
            Arc::from("stubs/extra.php"),
            Arc::from(native2),
            salsa::Durability::HIGH,
        );
        db.upsert_source_file_with_durability(
            Arc::from("user1.php"),
            Arc::from(user1),
            salsa::Durability::LOW,
        );
        db.upsert_source_file_with_durability(
            Arc::from("app.php"),
            Arc::from(user2),
            salsa::Durability::LOW,
        );
        db.upsert_source_file_with_durability(
            Arc::from("mystub.php"),
            Arc::from(ustub),
            salsa::Durability::LOW,
        );
        db.register_user_stub_path(Arc::from("mystub.php"));

        let tracked = workspace_symbol_index(&db).clone();
        db.rebuild_workspace_symbol_index();
        let rebuilt = workspace_index(&db).clone();

        fn collision_map(
            db: &crate::db::MirDbStorage,
            map: &FxHashMap<Name, Box<[SymbolLoc]>>,
        ) -> FxHashMap<Name, Vec<(String, &'static str, usize)>> {
            map.iter()
                .map(|(key, locs)| {
                    let mut rows: Vec<_> = locs
                        .iter()
                        .map(|loc| {
                            let (kind, idx) = match loc {
                                SymbolLoc::Class { idx, .. } => ("class", *idx),
                                SymbolLoc::Interface { idx, .. } => ("interface", *idx),
                                SymbolLoc::Trait { idx, .. } => ("trait", *idx),
                                SymbolLoc::Enum { idx, .. } => ("enum", *idx),
                                SymbolLoc::Function { idx, .. } => ("function", *idx),
                                SymbolLoc::Constant { idx, .. } => ("constant", *idx),
                            };
                            (loc.file().path(db).to_string(), kind, idx)
                        })
                        .collect();
                    rows.sort();
                    (*key, rows)
                })
                .collect()
        }
        assert_eq!(tracked.class_like_map(), rebuilt.class_like_map());
        assert_eq!(tracked.function_map(), rebuilt.function_map());
        assert_eq!(tracked.constant_map(), rebuilt.constant_map());
        assert_eq!(
            collision_map(&db, tracked.class_like_collisions()),
            collision_map(&db, rebuilt.class_like_collisions())
        );
        assert_eq!(
            collision_map(&db, tracked.function_collisions()),
            collision_map(&db, rebuilt.function_collisions())
        );
        assert_eq!(
            collision_map(&db, tracked.constant_collisions()),
            collision_map(&db, rebuilt.constant_collisions())
        );

        let dup = tracked.class_like_loc(Name::new("dup")).unwrap();
        assert_eq!(dup.file().path(&db).as_ref(), "mystub.php");
        let dup_fn = tracked.function_loc(Name::new("dup_fn")).unwrap();
        assert_eq!(dup_fn.file().path(&db).as_ref(), "mystub.php");
        let dup_const = tracked.constant_loc(Name::new("DUP")).unwrap();
        assert_eq!(dup_const.file().path(&db).as_ref(), "user1.php");
    }
}

#[cfg(test)]
mod decl_projection_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn decls_from_slice_matches_tracked_projection() {
        let mut db = crate::db::MirDbStorage::default();
        let text = "<?php\nnamespace App;\n\
            const TOP = 1;\n\
            interface I {}\n\
            trait T {}\n\
            enum E { case A; }\n\
            abstract class C implements I { use T; }\n\
            class D extends C {}\n\
            function f(): void {}\n\
            function g(int $x): int { return $x; }\n";
        let sf = db.upsert_source_file_with_durability(
            Arc::from("proj.php"),
            Arc::from(text),
            salsa::Durability::LOW,
        );

        let tracked = collect_file_declarations(&db, sf);
        let slice = collect_file_definitions(&db, sf).slice.clone();
        let projected = decls_from_slice(&slice, sf);

        let pairs = [
            (
                tracked.class_like().collect::<Vec<_>>(),
                projected.class_like().collect::<Vec<_>>(),
            ),
            (
                tracked.functions().collect::<Vec<_>>(),
                projected.functions().collect::<Vec<_>>(),
            ),
            (
                tracked.constants().collect::<Vec<_>>(),
                projected.constants().collect::<Vec<_>>(),
            ),
        ];
        for (t, p) in pairs {
            assert_eq!(t, p);
        }
        assert_eq!(tracked.class_like().count(), 5, "I, T, E, C, D expected");
    }

    #[test]
    fn file_declarations_differ_on_kind_slot_or_casing() {
        let mut db = crate::db::MirDbStorage::default();
        let file = db.upsert_source_file_with_durability(
            Arc::from("a.php"),
            Arc::from("<?php\n"),
            salsa::Durability::LOW,
        );
        let decls = |name: &str, loc: SymbolLoc| FileDeclarations {
            file,
            rows: Arc::from(
                vec![FileDeclRow {
                    name: Name::new(name),
                    key: Name::new(name).ascii_lowercase(),
                    packed_loc: PackedSymbolLoc::from_symbol_loc(loc),
                }]
                .into_boxed_slice(),
            ),
            class_like: 0..1,
            functions: 1..1,
            constants: 1..1,
        };
        let class = decls("App\\Thing", SymbolLoc::Class { file, idx: 0 });

        assert_eq!(
            class,
            decls("App\\Thing", SymbolLoc::Class { file, idx: 0 })
        );
        assert_ne!(
            class,
            decls("App\\Thing", SymbolLoc::Interface { file, idx: 0 })
        );
        assert_ne!(
            class,
            decls("App\\Thing", SymbolLoc::Class { file, idx: 1 })
        );
        assert_ne!(
            class,
            decls("App\\THING", SymbolLoc::Class { file, idx: 0 })
        );
    }
}

#[cfg(test)]
mod tests {
    use super::path_matches_name;
    use std::path::MAIN_SEPARATOR_STR as SEP;

    #[test]
    fn path_matches_name_uses_platform_separator() {
        let path = ["", "proj", "src", "App", "Client.php"].join(SEP);
        assert!(path_matches_name(&path, "App\\Client"));
        assert!(path_matches_name(&path, "\\app\\client"));
        assert!(path_matches_name("App/Client.php", "App\\Client"));
        assert!(!path_matches_name(&path, "Client\\App"));
        assert!(!path_matches_name(
            &["src", "MyApp", "Client.php"].join(SEP),
            "App\\Client"
        ));
        assert!(!path_matches_name(
            &["src", "AppClient.php"].join(SEP),
            "App\\Client"
        ));
        assert!(!path_matches_name("Client.php", "App\\Client"));
    }
}
