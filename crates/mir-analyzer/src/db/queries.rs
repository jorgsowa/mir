use std::sync::Arc;

use mir_codebase::definitions::TemplateParam;
use mir_issues::Issue;
use mir_types::{Location, Name, Type};
use rustc_hash::{FxHashMap, FxHashSet};

use super::*;
use crate::db::SourceFile;

/// Snapshot of a class's discriminator + abstractness.
#[derive(Debug, Clone, Copy)]
pub struct ClassKind {
    pub is_interface: bool,
    pub is_trait: bool,
    pub is_enum: bool,
    pub is_abstract: bool,
}

pub fn class_kind(db: &dyn MirDatabase, fqcn: &str) -> Option<ClassKind> {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    let class = crate::db::find_class_like_ref(db, here)?;
    Some(ClassKind {
        is_interface: matches!(class, ClassLikeRef::Interface(_)),
        is_trait: matches!(class, ClassLikeRef::Trait(_)),
        is_enum: matches!(class, ClassLikeRef::Enum(_)),
        is_abstract: match class {
            ClassLikeRef::Class(c) => c.is_abstract,
            ClassLikeRef::Interface(_) => true,
            ClassLikeRef::Trait(_) | ClassLikeRef::Enum(_) => false,
        },
    })
}

pub fn is_interface(db: &dyn MirDatabase, fqcn: &str) -> bool {
    class_kind(db, fqcn).is_some_and(|k| k.is_interface)
}

pub fn class_exists(db: &dyn MirDatabase, fqcn: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    crate::db::find_class_like_ref(db, here).is_some()
}

/// True when `fqcn` is a `final` class (or an enum, which is implicitly
/// final) — i.e. provably has no subclasses. Unknown classes are not final.
pub fn is_final(db: &dyn MirDatabase, fqcn: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    crate::db::find_class_like(db, here).is_some_and(|c| c.is_final())
}

pub fn function_exists(db: &dyn MirDatabase, fqn: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, fqn);
    crate::db::find_function(db, here).is_some()
}

pub fn constant_exists(db: &dyn MirDatabase, fqn: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, fqn);
    crate::db::find_global_constant(db, here).is_some()
}

/// Resolve a type atom's already-inferred `fqcn` (`TNamedObject`/`TSelf`/
/// `TStaticObject`/`TParent`/an intersection member) to a canonical class
/// name for member (method/property) dispatch. Such a name is normally
/// already canonical by construction — re-running `resolve_name`'s
/// raw-source-text rules on it would wrongly re-prepend the current file's
/// namespace onto an already-resolved GLOBAL (backslash-less) class name,
/// since `resolve_name` can't tell "already resolved" apart from "bare
/// unqualified source text". Trust the literal name first when it already
/// names a real class; only fall back to `resolve_name` when it doesn't
/// (e.g. a raw class-string still needing namespace-relative resolution).
pub fn resolve_receiver_fqcn(db: &dyn MirDatabase, file: &str, fqcn: &str) -> String {
    if class_exists(db, fqcn) {
        return fqcn.to_string();
    }
    resolve_name(db, file, fqcn)
}

/// Like [`resolve_name`], but for a **docblock**-derived class name: a bare
/// real global builtin (`Closure`, `Throwable`, …) is left unqualified
/// instead of being prepended with the current namespace, matching how
/// Psalm/PHPStan lenently resolve these in docblocks even with no explicit
/// `use` import — see `is_global_builtin_docblock_class`.
/// An explicit `use` import for the same bare name still wins, same
/// priority order `resolve_name` itself uses internally.
pub fn resolve_docblock_type_name(db: &dyn MirDatabase, file: &str, name: &str) -> String {
    // `Enum::Case`: only the class part is a name to resolve.
    if let Some((class, member)) = name.split_once("::") {
        return format!("{}::{member}", resolve_docblock_type_name(db, file, class));
    }
    if !name.contains('\\') && !name.starts_with('\\') {
        let imports = db.file_class_imports(file);
        let has_explicit_import = imports.get(&Name::new(name)).is_some()
            || imports
                .iter()
                .any(|(alias, _)| alias.as_str().eq_ignore_ascii_case(name));
        if !has_explicit_import && crate::util::is_global_builtin_docblock_class(name) {
            return name.to_string();
        }
    }
    resolve_name(db, file, name)
}

pub fn resolve_name(db: &dyn MirDatabase, file: &str, name: &str) -> String {
    match resolve_name_deferred(db, file, name) {
        NameResolution::Resolved(fqcn) => {
            match crate::frameworks::laravel::resolve_alias(db, &fqcn) {
                Some(target) => target.to_string(),
                None => fqcn,
            }
        }
        NameResolution::KnownOrPrefixed(name) => {
            if class_exists(db, &name) {
                name
            } else {
                prefix_file_namespace(db, file, &name)
            }
        }
    }
}

/// [`resolve_name`] without its one lookup that depends on which classes exist.
pub(crate) enum NameResolution {
    Resolved(String),
    /// A qualified name with no matching import: itself if that class exists, else
    /// prefixed with the file's namespace.
    KnownOrPrefixed(String),
}

pub(crate) fn resolve_name_deferred(
    db: &dyn MirDatabase,
    file: &str,
    name: &str,
) -> NameResolution {
    use NameResolution::Resolved;
    if name.starts_with('\\') {
        return Resolved(name.trim_start_matches('\\').to_string());
    }

    if let Some(kw) = ["self", "static", "parent"]
        .into_iter()
        .find(|kw| name.eq_ignore_ascii_case(kw))
    {
        return Resolved(kw.to_string());
    }

    const RELATIVE: &str = "namespace\\";
    if name
        .get(..RELATIVE.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(RELATIVE))
    {
        return Resolved(prefix_file_namespace(db, file, &name[RELATIVE.len()..]));
    }

    if let Some((first, rest)) = name.split_once('\\') {
        if let Some(imported) = import_qualified_name(db, file, first, rest) {
            return Resolved(imported);
        }
        // A name already stored as a FQCN (e.g. in a TNamedObject) must not get the
        // namespace prepended again; otherwise PHP prepends the current namespace.
        return NameResolution::KnownOrPrefixed(name.to_string());
    }

    let imports = db.file_class_imports(file);
    if let Some(fqcn) = imports.get(&Name::new(name)) {
        return Resolved(fqcn.as_str().to_string());
    }
    // Case-insensitive fallback: PHP class names are case-insensitive for
    // resolution. Iterate as a last resort; the exact-case hit above
    // catches the common path.
    if let Some((_, fqcn)) = imports
        .iter()
        .find(|(alias, _)| alias.as_str().eq_ignore_ascii_case(name))
    {
        return Resolved(fqcn.as_str().to_string());
    }
    Resolved(prefix_file_namespace(db, file, name))
}

/// A qualified name whose first segment is a class import of `file`; PHP matches it case-insensitively.
fn import_qualified_name(
    db: &dyn MirDatabase,
    file: &str,
    first: &str,
    rest: &str,
) -> Option<String> {
    let imports = db.file_class_imports(file);
    let base = imports.get(&Name::new(first)).or_else(|| {
        imports
            .iter()
            .find(|(alias, _)| alias.as_str().eq_ignore_ascii_case(first))
            .map(|(_, base)| base)
    })?;
    Some(format!("{}\\{rest}", base.as_str()))
}

/// A qualified name as written in source, which PHP never treats as already fully qualified.
pub(crate) fn resolve_qualified_name(
    db: &dyn MirDatabase,
    file: &str,
    first: &str,
    rest: &str,
) -> String {
    import_qualified_name(db, file, first, rest).unwrap_or_else(|| match db.file_namespace(file) {
        Some(ns) => format!("{ns}\\{first}\\{rest}"),
        None => format!("{first}\\{rest}"),
    })
}

/// `name` qualified with the namespace of `file`; unchanged in the global namespace.
pub(crate) fn prefix_file_namespace(db: &dyn MirDatabase, file: &str, name: &str) -> String {
    match db.file_namespace(file) {
        Some(ns) => format!("{ns}\\{name}"),
        None => name.to_string(),
    }
}

/// The `@template` params `fqcn` itself declares in its own docblock — empty
/// (or `None`) if it declares none, even when an ancestor further up the
/// chain does. Only the handful of callers that specifically care about
/// *this type's own declaration* (e.g. comparing a subclass's declared arity
/// against an ancestor's) should reach for this; almost everyone else wants
/// [`class_template_params`], which resolves the inherited case too.
pub fn declared_template_params(db: &dyn MirDatabase, fqcn: &str) -> Option<Arc<[TemplateParam]>> {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    let class = crate::db::find_class_like_ref(db, here)?;
    Some(Arc::from(class.template_params()))
}

/// The `@template` params that parameterize `fqcn` — its own, or if it
/// declares none, the nearest ancestor's found by walking up its native
/// `extends` chain. A plain subclass that doesn't redeclare `@template`
/// (`class IntBox extends Box {}`) is still implicitly parameterized the
/// same way its generic ancestor is — PHP/Psalm don't require re-declaring
/// an un-narrowed inherited template. This is what almost every caller wants
/// ("does this receiver have template slots to bind" — constructor-arg
/// inference on `new`, building bindings for a method call); reach for
/// [`declared_template_params`] instead only when own-declaration-only is
/// specifically the question being asked.
pub fn class_template_params(db: &dyn MirDatabase, fqcn: &str) -> Option<Arc<[TemplateParam]>> {
    if !crate::db::ancestry_declares_templates(db, crate::db::Fqcn::from_str(db, fqcn)) {
        return None;
    }
    let mut visited: FxHashSet<Arc<str>> = FxHashSet::default();
    // A worklist, not a linear `current = parent` chain: a bare interface
    // (`interface DogContainer extends AnimalContainer {}`) may extend
    // several bases at once, and PHP/Psalm don't require it to redeclare an
    // un-narrowed inherited `@template` — same reasoning `declared_template_params`'s
    // doc comment gives for the class case (see `inherited_template_bindings`
    // for the analogous worklist over interfaces' multi-base `extends`).
    let mut worklist: Vec<Arc<str>> = vec![Arc::from(fqcn)];
    while let Some(current) = worklist.pop() {
        if !visited.insert(current.clone()) {
            continue;
        }
        if let Some(tps) = declared_template_params(db, current.as_ref()) {
            if !tps.is_empty() {
                return Some(tps);
            }
        }
        let here = crate::db::Fqcn::from_str(db, current.as_ref());
        match crate::db::find_class_like(db, here) {
            Some(crate::db::ClassLike::Class(cls)) => {
                if let Some(parent) = cls.parent.clone() {
                    worklist.push(parent);
                }
            }
            Some(crate::db::ClassLike::Interface(iface)) => {
                worklist.extend(iface.extends.iter().cloned());
            }
            _ => {}
        }
    }
    None
}

/// Whether `fqcn` (or any ancestor up its native `extends` chain) is
/// `@psalm-immutable`; a trait counts only by its own tag. A subclass that
/// doesn't redeclare the tag is just as immutable as its ancestor — PHP/Psalm don't require re-annotating an
/// inherited class-level contract, the same reasoning `class_template_params`
/// already documents for `@template`. Previously this was read straight off
/// `ClassDef::is_immutable` (own declaration only) at both call sites, so a
/// subclass of an immutable class allowed an external write to an inherited
/// property that the ancestor-typed receiver would have correctly rejected.
pub fn class_is_immutable(db: &dyn MirDatabase, fqcn: &str) -> bool {
    let mut visited: FxHashSet<Arc<str>> = FxHashSet::default();
    let mut current: Option<Arc<str>> = Some(Arc::from(fqcn));
    while let Some(fqcn) = current {
        if !visited.insert(fqcn.clone()) {
            break;
        }
        let here = crate::db::Fqcn::from_str(db, fqcn.as_ref());
        match crate::db::find_class_like(db, here) {
            Some(crate::db::ClassLike::Class(cls)) => {
                if cls.is_immutable {
                    return true;
                }
                current = cls.parent.clone();
            }
            Some(crate::db::ClassLike::Trait(tr)) => return tr.is_immutable,
            _ => break,
        }
    }
    false
}

/// Whether instances of `fqcn` can't be mutated from outside their own methods:
/// native readonly, enum, or `@psalm-immutable`.
pub fn object_type_is_immutable(db: &dyn MirDatabase, fqcn: &str) -> bool {
    owner_type_is_mutation_free_by_construction(db, fqcn) || class_is_immutable(db, fqcn)
}

/// Whether instance method `method_name` declared on `owner_fqcn` is checked as
/// mutation-free because its class is `@psalm-immutable` (constructors excluded).
pub fn method_is_immutable_class_member(
    db: &dyn MirDatabase,
    owner_fqcn: &str,
    method_name: &str,
) -> bool {
    !method_name.eq_ignore_ascii_case("__construct") && class_is_immutable(db, owner_fqcn)
}

/// Whether `fqcn` (or any ancestor up its native `extends` chain) is a PHP 8.2+
/// native `readonly` class. Native readonlyness enforces at the language level
/// that no property may be reassigned after construction, so every non-constructor
/// instance method of such an owner is mutation-free by construction — even when it
/// lacks an explicit `@psalm-mutation-free`. Mirrors `class_is_immutable`'s ancestor
/// walk: a child class inherits readonly-ness from its base.
/// Public predicate: true when `fqcn` is a native-readonly class or a PHP enum, and thus every
/// non-constructor method on it is mutation-free by construction. See the private helper below.
pub fn owner_type_is_mutation_free_by_construction(db: &dyn MirDatabase, fqcn: &str) -> bool {
    matches!(
        owner_mutation_free_by_construction_kind(db, fqcn),
        Some(OwnerMutationFreeKind::NativeReadonly | OwnerMutationFreeKind::Enum)
    )
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum OwnerMutationFreeKind {
    /// Native `readonly` class — property reassignment forbidden after construction.
    NativeReadonly,
    /// PHP enum — no mutable instance properties exist by definition (enums cannot
    /// declare non-promoted/instance state), so methods are mutation-free by construction.
    Enum,
}

/// Whether `fqcn` is an owner type whose every non-constructor method is
/// mutation-free *by construction*: either a native `readonly` class or a PHP enum.
///
/// Both kinds forbid mutating instance state after the constructor runs, so even without
/// an explicit `@psalm-mutation-free`, calling such methods from immutable/pure contexts
/// cannot introduce impurity. Mirrors `class_is_immutable`'s ancestor walk for classes:
/// a non-readonly child of a readonly base is still readonly (the language rule applies),
/// but enums are resolved as their own kind.
fn owner_mutation_free_by_construction_kind(
    db: &dyn MirDatabase,
    fqcn: &str,
) -> Option<OwnerMutationFreeKind> {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    match crate::db::find_class_like(db, here)? {
        ClassLike::Enum(_) => Some(OwnerMutationFreeKind::Enum),
        // Interfaces and traits declare no instance property storage of their own.
        ClassLike::Interface(_) | ClassLike::Trait(_) => None,
        // A readonly class is mutation-free by construction; a non-readonly class may
        // still be so if it (or any base along its native `extends` spine) eventually
        // derives from a native readonly base.
        ClassLike::Class(mut cls) => {
            let mut visited: FxHashSet<Arc<str>> = FxHashSet::default();
            loop {
                if cls.is_readonly {
                    return Some(OwnerMutationFreeKind::NativeReadonly);
                }
                let Some(parent_fqcn) = cls.parent.clone() else {
                    break;
                };
                if !visited.insert(parent_fqcn.clone()) {
                    break;
                }
                let here = crate::db::Fqcn::from_str(db, parent_fqcn.as_ref());
                match crate::db::find_class_like(db, here) {
                    Some(ClassLike::Class(pcls)) => cls = pcls,
                    _ => return None,
                }
            }
            None
        }
    }
}

pub fn inherited_template_bindings(
    db: &dyn MirDatabase,
    fqcn: &str,
    own_bindings: &FxHashMap<Name, Type>,
) -> FxHashMap<Name, Type> {
    if !crate::db::ancestry_declares_templates(db, crate::db::Fqcn::from_str(db, fqcn)) {
        return FxHashMap::default();
    }
    let mut bindings: FxHashMap<Name, Type> = FxHashMap::default();
    let mut substitution: FxHashMap<Name, Type> = own_bindings.clone();
    let mut visited: FxHashSet<Arc<str>> = FxHashSet::default();
    // A worklist, not a linear `current = parent` chain: an interface's
    // native `extends A, B` clause may name several bases at once, and each
    // of THOSE may further extend other generic interfaces — walking only
    // the class/parent spine would drop any template parameterization
    // declared past the first interface hop.
    let mut worklist: Vec<Arc<str>> = vec![Arc::from(fqcn)];

    let apply_type_args = |iface: &Arc<str>,
                           args: &[Type],
                           bindings: &mut FxHashMap<Name, Type>,
                           substitution: &mut FxHashMap<Name, Type>| {
        let Some(iface_tps) = class_template_params(db, iface.as_ref()) else {
            return;
        };
        for (tp, ty) in iface_tps.iter().zip(args.iter()) {
            let resolved_ty = ty.substitute_templates(substitution);
            substitution
                .entry(tp.name)
                .or_insert_with(|| resolved_ty.clone());
            bindings.entry(tp.name).or_insert(resolved_ty);
        }
    };

    while let Some(current) = worklist.pop() {
        if !visited.insert(current.clone()) {
            continue;
        }
        let Some(class) =
            crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, current.as_ref()))
        else {
            continue;
        };

        for (iface, args) in class.implements_type_args() {
            apply_type_args(iface, args, &mut bindings, &mut substitution);
        }
        for (iface, args) in class.interface_extends_type_args() {
            apply_type_args(iface, args, &mut bindings, &mut substitution);
        }
        if let Some(parent) = class.parent() {
            let extends_type_args = class.extends_type_args();
            if !extends_type_args.is_empty() {
                apply_type_args(parent, extends_type_args, &mut bindings, &mut substitution);
            }
        }

        // A used trait's own `@template` params are bound from an explicit
        // `@use TraitName<T>` type-argument list when the using class/trait
        // supplies one, substituting any of ITS OWN templates already bound
        // above/by the caller (`@use Collection<self>`-style forwarding);
        // otherwise (or for an arg position past the supplied list) they
        // fall back to `mixed` — the same fallback un-bound templates get
        // elsewhere — rather than staying absent: an absent entry would let
        // the RECEIVER's own same-named template letter silently leak into
        // the trait's property/method types wherever this function's result
        // is merged with a caller's own bindings via `entry().or_insert()`.
        for trait_fqcn in class.class_traits() {
            if let Some(trait_tps) = declared_template_params(db, trait_fqcn.as_ref()) {
                let explicit_args = class
                    .trait_use_type_args()
                    .iter()
                    .find(|(t, _)| t == trait_fqcn)
                    .map(|(_, args)| args.as_slice());
                for (i, tp) in trait_tps.iter().enumerate() {
                    let resolved = explicit_args
                        .and_then(|args| args.get(i))
                        .map(|ty| ty.substitute_templates(&substitution))
                        .unwrap_or_else(Type::mixed);
                    substitution
                        .entry(tp.name)
                        .or_insert_with(|| resolved.clone());
                    bindings.entry(tp.name).or_insert(resolved);
                }
            }
        }

        // Keep walking every ancestor edge — typed or not — so a base
        // interface/class/trait that itself parameterizes (or uses) a
        // further generic ancestor still gets picked up even when the edge
        // leading to it carried no type args of its own.
        worklist.extend(class.interfaces().iter().cloned());
        worklist.extend(class.extends().iter().cloned());
        worklist.extend(class.class_traits().iter().cloned());
        if let Some(parent) = class.parent() {
            worklist.push(parent.clone());
        }
    }
    bindings
}

/// Bindings for `target`'s own templates as seen from `fqcn`, following only the
/// ancestor path that reaches `target`. Unlike `inherited_template_bindings`, two
/// unrelated ancestors that both name a template `T` can't clobber each other.
/// `None` when no typed path (or only a bare edge) leads to `target`.
pub fn template_bindings_for_ancestor(
    db: &dyn MirDatabase,
    fqcn: &str,
    own_bindings: &FxHashMap<Name, Type>,
    target: &str,
) -> Option<FxHashMap<Name, Type>> {
    ancestor_path_bindings(db, fqcn, own_bindings, target, false)
}

/// Rebinds `scope`'s own templates in `bindings` along the path from `fqcn` to
/// `scope`, so a same-named template of an unrelated ancestor can't shadow them.
/// A path made only of bare edges leaves `scope`'s templates unbound.
pub fn rebind_scope_templates(
    db: &dyn MirDatabase,
    fqcn: &str,
    own_bindings: &FxHashMap<Name, Type>,
    scope: &str,
    bindings: &mut FxHashMap<Name, Type>,
) {
    if !crate::db::ancestry_declares_templates(db, crate::db::Fqcn::from_str(db, fqcn)) {
        return;
    }
    if let Some(scoped) = template_bindings_for_ancestor(db, fqcn, own_bindings, scope) {
        bindings.extend(scoped);
    } else if let Some(scoped) = ancestor_path_bindings(db, fqcn, own_bindings, scope, true) {
        for tp in class_template_params(db, scope)
            .iter()
            .flat_map(|tps| tps.iter())
        {
            bindings.remove(&tp.name);
        }
        bindings.extend(scoped);
    }
}

fn ancestor_path_bindings(
    db: &dyn MirDatabase,
    fqcn: &str,
    own_bindings: &FxHashMap<Name, Type>,
    target: &str,
    allow_bare: bool,
) -> Option<FxHashMap<Name, Type>> {
    fn walk(
        db: &dyn MirDatabase,
        current: &str,
        substitution: &FxHashMap<Name, Type>,
        target: &str,
        allow_bare: bool,
        path: &mut Vec<Arc<str>>,
    ) -> Option<FxHashMap<Name, Type>> {
        let class = crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, current))?;
        let mut edges = class
            .implements_type_args()
            .iter()
            .chain(class.interface_extends_type_args())
            .map(|(iface, args)| (iface.clone(), args.as_slice()))
            .chain(
                class
                    .parent()
                    .filter(|_| !class.extends_type_args().is_empty())
                    .map(|p| (p.clone(), class.extends_type_args())),
            )
            .collect::<Vec<_>>();
        if allow_bare {
            let bare = class
                .interfaces()
                .iter()
                .chain(class.extends())
                .chain(class.parent())
                .filter(|next| !edges.iter().any(|(typed, _)| typed == *next))
                .map(|next| (next.clone(), &[][..]))
                .collect::<Vec<_>>();
            edges.extend(bare);
        }
        for (next, args) in edges {
            if path.contains(&next) {
                continue;
            }
            let next_subst: FxHashMap<Name, Type> = class_template_params(db, next.as_ref())
                .map(|tps| {
                    if args.is_empty() {
                        // Bare edge: templates inherited through a pass-through class keep their binding by name.
                        tps.iter()
                            .filter_map(|tp| Some((tp.name, substitution.get(&tp.name)?.clone())))
                            .collect()
                    } else {
                        tps.iter()
                            .zip(args)
                            .map(|(tp, ty)| (tp.name, ty.substitute_templates(substitution)))
                            .collect()
                    }
                })
                .unwrap_or_default();
            if next.as_ref() == target {
                return Some(next_subst);
            }
            path.push(next.clone());
            let found = walk(db, &next, &next_subst, target, allow_bare, path);
            path.pop();
            if found.is_some() {
                return found;
            }
        }
        None
    }
    walk(
        db,
        fqcn,
        own_bindings,
        target,
        allow_bare,
        &mut vec![Arc::from(fqcn)],
    )
}

pub fn has_unknown_ancestor(db: &dyn MirDatabase, fqcn: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    if crate::db::find_class_like(db, here).is_none() {
        return false;
    }
    crate::db::class_ancestors_by_fqcn(db, here)
        .iter()
        .skip(1) // self
        .any(|ancestor| !class_exists(db, ancestor))
}

/// Instances accept undeclared properties: `stdClass` and `#[AllowDynamicProperties]` classes.
pub fn allows_dynamic_properties(db: &dyn MirDatabase, fqcn: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    crate::db::class_ancestors_by_fqcn(db, here)
        .iter()
        .any(|ancestor| {
            ancestor.eq_ignore_ascii_case("stdClass")
                || ancestor.eq_ignore_ascii_case("__PHP_Incomplete_Class")
                || matches!(
                    crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, ancestor)),
                    Some(crate::db::ClassLike::Class(c)) if c.allows_dynamic_properties
                )
        })
}

/// Declaration site of the class member `symbol` names; the lookup is kind-specific
/// because a class may declare a method and a property with the same name.
pub fn member_location(db: &dyn MirDatabase, symbol: &crate::Name) -> Option<Location> {
    match symbol {
        // Precedence-aware so trait aliases and `insteadof` winners resolve.
        crate::Name::Method { class, name } => {
            let here = crate::db::Fqcn::from_str(db, class);
            crate::db::find_method_respecting_precedence(db, here, name)?
                .1
                .location
                .clone()
        }
        crate::Name::Property { class, name } => {
            let here = crate::db::Fqcn::from_str(db, class);
            crate::db::find_property_in_chain(db, here, name)?
                .1
                .location
        }
        crate::Name::ClassConstant { class, name } => {
            let here = crate::db::Fqcn::from_str(db, class);
            crate::db::find_class_constant_in_chain(db, here, name)?
                .1
                .location
        }
        _ => None,
    }
}

/// The trait method's own (lowercased) name when `name` is a `use T { orig as name; }` alias.
pub fn trait_alias_original_name(
    db: &dyn MirDatabase,
    class: &str,
    name: &str,
) -> Option<Arc<str>> {
    let lower = name.to_ascii_lowercase();
    let mut current: Arc<str> = class.into();
    let mut visited = std::collections::HashSet::<Arc<str>>::new();
    while visited.insert(current.clone()) {
        let here = crate::db::Fqcn::from_str(db, &current);
        if crate::db::find_method_in_class(db, here, &lower).is_some() {
            return None;
        }
        let crate::db::ClassLike::Class(cls) = crate::db::find_class_like(db, here)? else {
            return None;
        };
        if let Some((_, orig, _, _)) = cls.trait_aliases.get(lower.as_str()) {
            return Some(orig.clone());
        }
        current = cls.parent.clone()?;
    }
    None
}

pub fn class_constant_exists_in_chain(db: &dyn MirDatabase, fqcn: &str, const_name: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, fqcn);
    crate::db::find_class_constant_in_chain(db, here, const_name).is_some()
}

/// Subtype check: does `child` extend or implement `ancestor`?
///
/// Run on every assignment / arg / return / throw-catch type-compatibility
/// check — by far the hottest consumer of FQCN interning (`ustr::Ustr::from`
/// takes a global lock). The same `(child, ancestor)` pairs recur constantly,
/// so when a **pass-scoped** subtype cache is present (set on the batch body
/// pass via `freeze_workspace_index`) we hash the raw `&str` pair and return
/// **before** any interning. The cache is sound for the same reason the frozen
/// index is: the class graph is immutable for the duration of the pass, so a
/// memoized answer can't go stale. On the canonical / open-file db the cache is
/// absent (`None`) and every call recomputes — correct under mid-analysis
/// mutation, just not accelerated.
///
/// **Case semantics**: class names compare case-insensitively (PHP semantics;
/// `class Base` / `class base` are the same class). The byte-exact comparisons
/// below are kept as a zero-cost fast path; the `eq_ignore_ascii_case` fallback
/// matches the ASCII-fold case of the workspace symbol index
/// (`find_class_like`), which is the existing resolution standard. Case-variant
/// spellings produce distinct subtype-cache entries (distinct hashes) but the
/// same answer, so the cache stays sound.
pub fn extends_or_implements(db: &dyn MirDatabase, child: &str, ancestor: &str) -> bool {
    if child == ancestor || child.eq_ignore_ascii_case(ancestor) {
        return true;
    }
    let Some(cache) = db.subtype_cache() else {
        return extends_or_implements_uncached(db, child, ancestor);
    };
    use std::hash::{Hash, Hasher};
    let mut h1 = rustc_hash::FxHasher::default();
    child.hash(&mut h1);
    let mut h2 = rustc_hash::FxHasher::default();
    ancestor.hash(&mut h2);
    let key = (h1.finish(), h2.finish());
    // Collision-safe: the stored strings are verified against the lookup pair,
    // so a hash collision degrades to a recompute, never a wrong answer.
    if let Some(entry) = cache.get(&key) {
        if entry.0.as_ref() == child && entry.1.as_ref() == ancestor {
            return entry.2;
        }
    }
    let result = extends_or_implements_uncached(db, child, ancestor);
    // `or_insert_with` so a colliding entry (different pair, same hash) is left
    // intact — that pair just won't be cached.
    cache
        .entry(key)
        .or_insert_with(|| (Box::from(child), Box::from(ancestor), result));
    result
}

/// Every workspace class (not interface, trait or enum) that extends or
/// implements `ancestor`, in workspace order.
#[salsa::tracked]
pub fn classes_implementing<'db>(db: &'db dyn MirDatabase, ancestor: Fqcn<'db>) -> Arc<[Name]> {
    let ancestor = ancestor.name(db);
    let key = effective_ancestor(db, ancestor.as_str()).to_ascii_lowercase();
    class_implementors(db)
        .get(key.as_str())
        .map_or_else(|| Arc::from([]), |classes| Arc::from(classes.as_slice()))
}

/// Workspace classes keyed by the lowercased name of themselves and of each
/// ancestor, so [`classes_implementing`] costs one workspace scan in total.
/// Uses the uncached ancestor walk: this memo outlives the pass-scoped
/// subtype cache and must record its dependencies.
#[salsa::tracked]
fn class_implementors(db: &dyn MirDatabase) -> Arc<FxHashMap<Box<str>, Vec<Name>>> {
    let mut index: FxHashMap<Box<str>, Vec<Name>> = FxHashMap::default();
    let mut keys: Vec<Box<str>> = Vec::new();
    for &fqcn in crate::db::workspace_classes(db).iter() {
        let here = Fqcn::from_str(db, fqcn.as_str());
        if !crate::db::find_class_like_ref(db, here).is_some_and(ClassLikeRef::is_class) {
            continue;
        }
        keys.clear();
        keys.push(fqcn.as_str().to_ascii_lowercase().into());
        keys.extend(
            crate::db::class_ancestors_by_fqcn(db, here)
                .iter()
                .map(|p| p.to_ascii_lowercase().into()),
        );
        keys.sort_unstable();
        keys.dedup();
        for key in keys.drain(..) {
            index.entry(key).or_default().push(fqcn);
        }
    }
    Arc::new(index)
}

/// `ancestor`, or its short name when it is namespace-qualified but unknown.
/// This recovers global stub classes (DOMNode, etc.) that were incorrectly
/// namespace-qualified when referenced from namespaced files without a
/// leading backslash.
fn effective_ancestor<'a>(db: &dyn MirDatabase, ancestor: &'a str) -> &'a str {
    if ancestor.contains('\\') {
        let fqcn = crate::db::Fqcn::from_str(db, ancestor);
        if crate::db::find_class_like_ref(db, fqcn).is_none() {
            return ancestor.rsplit('\\').next().unwrap_or(ancestor);
        }
    }
    ancestor
}

fn extends_or_implements_uncached(db: &dyn MirDatabase, child: &str, ancestor: &str) -> bool {
    let here = crate::db::Fqcn::from_str(db, child);
    let Some(class) = crate::db::find_class_like(db, here) else {
        return false;
    };

    let eff = effective_ancestor(db, ancestor);

    if child == eff || child.eq_ignore_ascii_case(eff) {
        return true;
    }

    if class.is_enum() {
        if class
            .interfaces()
            .iter()
            .any(|i| i.as_ref() == eff || i.as_ref().eq_ignore_ascii_case(eff))
        {
            return true;
        }
        if eff.eq_ignore_ascii_case("UnitEnum") || eff.eq_ignore_ascii_case("\\UnitEnum") {
            return true;
        }
        if (eff.eq_ignore_ascii_case("BackedEnum") || eff.eq_ignore_ascii_case("\\BackedEnum"))
            && class.is_backed_enum()
        {
            return true;
        }
        return false;
    }
    crate::db::class_ancestors_by_fqcn(db, here)
        .iter()
        .any(|p| p.as_ref() == eff || p.as_ref().eq_ignore_ascii_case(eff))
}

// parse_file tracked query (S0 — owned parse, salsa-memoized)

/// Newtype so `Arc<GuardedParse>` can be a salsa tracked-query return type.
///
/// Equality is pointer identity — salsa uses it to decide whether
/// downstream queries need re-running after a re-parse.
#[derive(Clone)]
pub struct TrackedParseResult(pub Arc<crate::recursion::GuardedParse>);

impl std::fmt::Debug for TrackedParseResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("TrackedParseResult").finish()
    }
}

impl PartialEq for TrackedParseResult {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for TrackedParseResult {}

/// Parse `file`'s source text into a fully-owned, lifetime-free
/// [`crate::recursion::ParsedSource`] and memoize it in Salsa.
///
/// Salsa invalidates this memo whenever `file.text(db)` changes.  All
/// downstream queries that need the AST or source-map should call this
/// instead of calling `php_rs_parser::parse` directly, so they get the
/// cached result for free on every incremental edit that doesn't touch
/// this file.
///
/// `lru = 256` caps the number of owned ASTs held in memory. Beyond that
/// cap, the least-recently-used parse is evicted; if a later query re-asks,
/// salsa re-parses on demand. For CLI cold-start the visit pattern is
/// "parse once, never re-ask," so eviction is effectively free; for LSP
/// the working set is small. Without the cap, parsing 12k files would
/// pin ~1–4 GB of owned AST for the whole session.
///
/// A cold reference pass re-asks past this cap (Phase 1 warm-up parses,
/// Phase 2 `analyze_file` re-parses whatever was evicted), but the re-parse
/// runs inside the rayon-parallel Phase 2: measured on the Laravel fixture
/// (11.6k registered files, `Illuminate\Support\Str` cold query and cold
/// CLI batch), `lru = 65536` moved neither wall time (within noise) nor
/// peak RSS. Keep the small cap — it bounds steady-state memory for free.
#[salsa::tracked(lru = 256)]
pub fn parse_file(db: &dyn MirDatabase, file: SourceFile) -> TrackedParseResult {
    let text = &file.text(db);
    let version = db_php_version(db);
    if let Some(parsed) = db.batch_parse(file.path(db), text, version) {
        return TrackedParseResult(parsed);
    }
    TrackedParseResult(Arc::new(crate::recursion::parse_for_file(
        file.path(db),
        text.as_ref(),
        version,
    )))
}

// collect_file_definitions tracked query (S1)

/// Uncached version of collect_file_definitions for bulk operations like vendor
/// collection, where we don't need Salsa to cache the intermediate StubSlice
/// results. This avoids holding `Arc<StubSlice>` in Salsa's query cache after
/// ingestion.
pub fn collect_file_definitions_uncached(
    db: &dyn MirDatabase,
    file: SourceFile,
) -> FileDefinitions {
    let path = file.path(db);
    let text = &file.text(db);

    let php_version = db_php_version(db);

    // Content hash needed for both in-process and disk cache lookups.
    let content_hash = crate::stub_cache::hash_source(text);

    // Fast path 1: in-process parse cache (populated by collect_and_ingest_file).
    // Avoids re-parsing files that were already processed in the same session.
    // Safe inside a tracked query: content-addressed by source hash, not mutated.
    // Definition locations embed the collecting file's path, so only a
    // same-path entry is reusable.
    if let Some(cached) = db
        .parse_cache()
        .get(&content_hash, php_version.cache_byte())
        .filter(|cached| cached.slice.file.as_deref() == Some(path))
    {
        crate::metrics::record_stub_cache_hit();
        return FileDefinitions {
            slice: cached.slice,
            issues: cached.issues,
        };
    }

    // Fast path 2: disk cache hit avoids arena alloc + parse + collection walk.
    // Safe inside a tracked query because the cache is content-addressed.
    let disk_cache_state = db.stub_cache().map(|cache| {
        let php_v = php_version.cache_byte();
        (cache, php_v)
    });
    if let Some((cache, php_v)) = &disk_cache_state {
        if let Some((mut slice, issues)) = cache.get(path, &content_hash, *php_v) {
            crate::stub_cache::prepare_for_ingest(&mut slice);
            crate::metrics::record_stub_cache_hit();
            return FileDefinitions {
                slice: Arc::new(slice),
                issues: Arc::new(issues),
            };
        }
        crate::metrics::record_stub_cache_miss();
    }

    let parsed = crate::recursion::parse_for_file(path, text, php_version);

    let skip_cache = crate::parser::parse_errors_block_cache(&parsed.errors);

    let mut all_issues: Vec<Issue> =
        crate::parser::parse_error_issues(path, text, &parsed, php_version);

    let collector = crate::collector::DefinitionCollector::new_for_slice(
        path.clone(),
        text,
        &parsed.source_map,
    );
    // `@since`/`@removed` name PHP versions only in stubs; in vendor and project
    // code they are the library's own versions.
    let collector = if crate::stubs::is_stub_path(path) || db.is_user_stub_source_file(file) {
        collector.with_php_version(php_version)
    } else {
        collector.with_target_version(php_version)
    };
    let (mut slice, collector_issues) = collector.collect_slice(&parsed.program);
    all_issues.extend(collector_issues);
    mir_codebase::definitions::deduplicate_params_in_slice(&mut slice);

    let slice_arc = Arc::new(slice);
    let issues_arc = Arc::new(all_issues);

    // Write back to both caches as long as the AST parsed cleanly.
    //
    // Collector-emitted diagnostics (malformed docblocks, unknown @psalm
    // annotations, etc.) are warnings on a fully-parsed AST — the slice is
    // complete and valid. Excluding those files from the cache forces a
    // re-parse on every subsequent session for any vendor file with so much
    // as a docblock warning. Only hard parse errors (incomplete AST) block
    // caching.
    if !skip_cache {
        // In-process cache: prevents re-parsing in the same session, and
        // preserves these exact issues for a later hit.
        db.parse_cache().insert(
            content_hash,
            php_version.cache_byte(),
            Arc::clone(&slice_arc),
            Arc::clone(&issues_arc),
        );
        // Disk cache: prevents re-parsing in future sessions.
        if let Some((cache, php_v)) = &disk_cache_state {
            cache.put(path, &content_hash, *php_v, &slice_arc, &issues_arc);
        }
    }

    FileDefinitions {
        slice: slice_arc,
        issues: issues_arc,
    }
}

/// `lru = 65536` caps the number of `FileDefinitions` results held in Salsa's
/// memo table. Without an LRU, every vendor class file ever loaded in a
/// long-running LSP session retains its `Arc<StubSlice>` in the memo
/// indefinitely, even after the file is evicted from the session via
/// `invalidate_file`.
///
/// The cap must comfortably exceed the workspace's file count, not just the
/// simultaneous active-file count: the first subtype/defs index build and
/// the ancestor resolution behind it walk EVERY registered file through
/// this query, and a cap below the workspace size makes each walk
/// re-execute the evicted majority — at `lru = 4096`, a cold reference
/// query on a 15K-file workspace re-collected (and re-parsed past
/// `parse_file`'s own LRU) every file ~3×.
/// 65536 covers the LSP consumer's 50K-file scan ceiling with headroom
/// while still bounding transiently-loaded vendor slices in pathological
/// sessions.
#[salsa::tracked(lru = 65536)]
pub fn collect_file_definitions(db: &dyn MirDatabase, file: SourceFile) -> FileDefinitions {
    collect_file_definitions_uncached(db, file)
}

/// The names a file's code resolves against.
#[derive(Debug, Clone, PartialEq)]
pub struct FileNameScope {
    pub namespace: Option<Arc<str>>,
    pub namespace_blocks: Arc<[mir_codebase::NamespaceBlock]>,
    pub class_imports: Arc<FxHashMap<Name, Name>>,
    pub function_imports: Arc<FxHashMap<Name, Name>>,
    pub const_imports: Arc<FxHashMap<Name, Name>>,
}

/// No `lru`: read on every name resolution, and an LRU-tracked fetch takes a
/// global lock that `collect_file_definitions` would make every worker contend on.
#[salsa::tracked]
pub fn file_name_scope(db: &dyn MirDatabase, file: SourceFile) -> Arc<FileNameScope> {
    let slice = &collect_file_definitions(db, file).slice;
    Arc::new(FileNameScope {
        namespace: slice.namespace.clone(),
        namespace_blocks: Arc::clone(&slice.namespace_blocks),
        class_imports: Arc::clone(&slice.class_imports),
        function_imports: Arc::clone(&slice.function_imports),
        const_imports: Arc::clone(&slice.const_imports),
    })
}

// File-level inferred-type Salsa query

type MethodInferMap = FxHashMap<(Arc<str>, Arc<str>), Arc<Type>>;
// Property names are case-sensitive in PHP (unlike method names), so unlike
// `MethodInferMap` this is keyed by the name as written, not lowercased.
type PropertyInferMap = FxHashMap<(Arc<str>, Arc<str>), Arc<Type>>;

#[derive(Clone, Debug)]
pub struct InferredFileTypes {
    pub functions: Arc<FxHashMap<Arc<str>, Arc<Type>>>,
    pub methods: Arc<MethodInferMap>,
    pub properties: Arc<PropertyInferMap>,
}

impl InferredFileTypes {
    pub fn empty() -> Self {
        Self {
            functions: Arc::new(FxHashMap::default()),
            methods: Arc::new(MethodInferMap::default()),
            properties: Arc::new(PropertyInferMap::default()),
        }
    }
}

impl PartialEq for InferredFileTypes {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.functions, &other.functions)
            && Arc::ptr_eq(&self.methods, &other.methods)
            && Arc::ptr_eq(&self.properties, &other.properties)
        {
            return true;
        }
        if self.functions.len() != other.functions.len()
            || self.methods.len() != other.methods.len()
            || self.properties.len() != other.properties.len()
        {
            return false;
        }
        for (k, v) in self.functions.iter() {
            if other.functions.get(k).is_none_or(|ov| *ov != *v) {
                return false;
            }
        }
        for (k, v) in self.methods.iter() {
            if other.methods.get(k).is_none_or(|ov| *ov != *v) {
                return false;
            }
        }
        for (k, v) in self.properties.iter() {
            if other.properties.get(k).is_none_or(|ov| *ov != *v) {
                return false;
            }
        }
        true
    }
}

fn infer_file_return_types_initial(
    _db: &dyn MirDatabase,
    _id: salsa::Id,
    _file: SourceFile,
) -> InferredFileTypes {
    InferredFileTypes::empty()
}

fn infer_file_return_types_cycle(
    _db: &dyn MirDatabase,
    cycle: &salsa::Cycle,
    last: &InferredFileTypes,
    value: InferredFileTypes,
    _file: SourceFile,
) -> InferredFileTypes {
    if !crate::db::inferred_types::should_widen(cycle) {
        return value;
    }
    InferredFileTypes {
        functions: Arc::new(widen_unstable_map(&last.functions, &value.functions)),
        methods: Arc::new(widen_unstable_map(&last.methods, &value.methods)),
        properties: Arc::new(widen_unstable_map(&last.properties, &value.properties)),
    }
}

fn widen_unstable_map<K: Eq + std::hash::Hash + Clone>(
    last: &FxHashMap<K, Arc<Type>>,
    value: &FxHashMap<K, Arc<Type>>,
) -> FxHashMap<K, Arc<Type>> {
    value
        .iter()
        .map(|(k, ty)| {
            let ty = if last.get(k) == Some(ty) {
                ty.clone()
            } else {
                mir_codebase::definitions::wrap_var_type(Type::mixed())
            };
            (k.clone(), ty)
        })
        .collect()
}

/// Memoized parse of the configured PHP version string.
///
/// Reads the `AnalyzeFileInput.php_version` salsa input so that salsa tracks
/// the dependency correctly; `from_str` is called at most once per version
/// change instead of once per file.
#[salsa::tracked(returns(copy))]
pub fn db_php_version(db: &dyn MirDatabase) -> crate::php_version::PhpVersion {
    use std::str::FromStr as _;
    crate::php_version::PhpVersion::from_str(db.analyze_config().php_version(db).as_ref())
        .unwrap_or(crate::php_version::PhpVersion::LATEST)
}

/// Shared setup for file-scoped Salsa analysis queries.
///
/// Several tracked queries open-code the same sequence:
///
/// - load `file.path(db)` / `file.text(db)`
/// - load `parse_file(db, file)`
/// - compute the configured PHP version
/// - gate on hard parse errors
///
/// Centralizing that setup keeps the query family behavior aligned and makes
/// future parse/version changes land in one place.
pub struct PreparedAnalysisFile<'a> {
    pub path: &'a Arc<str>,
    pub text: Arc<str>,
    pub parsed: &'a TrackedParseResult,
    pub php_version: crate::php_version::PhpVersion,
    pub has_hard_parse_errors: bool,
}

impl PreparedAnalysisFile<'_> {
    pub fn parse_result(&self) -> &crate::recursion::ParsedSource {
        &self.parsed.0
    }
}

pub fn prepare_analysis_file(db: &dyn MirDatabase, file: SourceFile) -> PreparedAnalysisFile<'_> {
    let path = file.path(db);
    let text = file.text(db);
    let parsed = parse_file(db, file);
    PreparedAnalysisFile {
        path,
        text,
        has_hard_parse_errors: crate::parser::blocks_body_analysis(&parsed.0.errors),
        parsed,
        php_version: db_php_version(db),
    }
}

#[salsa::tracked(cycle_fn = infer_file_return_types_cycle, cycle_initial = infer_file_return_types_initial)]
pub fn infer_file_return_types(db: &dyn MirDatabase, file: SourceFile) -> InferredFileTypes {
    let prepared = prepare_analysis_file(db, file);

    if prepared.has_hard_parse_errors {
        return InferredFileTypes::empty();
    }

    let mut functions: FxHashMap<Arc<str>, Arc<Type>> = FxHashMap::default();
    let mut methods: FxHashMap<(Arc<str>, Arc<str>), Arc<Type>> = FxHashMap::default();
    let mut properties: FxHashMap<(Arc<str>, Arc<str>), Arc<Type>> = FxHashMap::default();

    for key in crate::db::file_scopes(db, file).iter() {
        let inferred = crate::db::infer_scope(db, file, key.clone())
            .inferred_types
            .clone();
        for (fqn, ty) in inferred.functions.iter() {
            functions.insert(
                fqn.clone(),
                mir_codebase::definitions::wrap_var_type(ty.clone()),
            );
        }
        for (fqcn, name, ty) in inferred.methods.iter() {
            let name_lower: Arc<str> = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                Arc::from(crate::util::php_ident_lowercase(name))
            } else {
                name.clone()
            };
            methods.insert(
                (fqcn.clone(), name_lower),
                mir_codebase::definitions::wrap_var_type(ty.clone()),
            );
        }
        for (fqcn, name, ty) in inferred.properties.iter() {
            properties
                .entry((fqcn.clone(), name.clone()))
                .and_modify(|existing: &mut Arc<Type>| {
                    let mut merged = (**existing).clone();
                    merged.merge_with(ty);
                    *existing = mir_codebase::definitions::wrap_var_type(merged);
                })
                .or_insert_with(|| mir_codebase::definitions::wrap_var_type(ty.clone()));
        }
    }

    InferredFileTypes {
        functions: Arc::new(functions),
        methods: Arc::new(methods),
        properties: Arc::new(properties),
    }
}

pub fn is_unchecked_exception(db: &dyn MirDatabase, fqcn: &str) -> bool {
    extends_or_implements(db, fqcn, "RuntimeException")
        || extends_or_implements(db, fqcn, "LogicException")
        // Thrown only when the system has no randomness source.
        || extends_or_implements(db, fqcn, "Random\\RandomException")
}
