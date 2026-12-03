/// Analysis dataflow and lexical scope state — carries type state through statement/expression analysis.
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

use mir_types::{Atomic, Name, Type};

use crate::taint::Taint;

/// FQCNs known to exist in the current branch due to a `class_exists()` /
/// `interface_exists()` / `trait_exists()` guard.  Not Arc-wrapped — it is
/// small and branch-local (cleared at merge unless one branch diverges).
type ClassExistsGuards = FxHashSet<Arc<str>>;

/// A dead write: `(variable, line, col_start, line_end, col_end)`.
type DeadWrite = (Name, u32, u16, u32, u16);
/// Dead writes in the order they were found, each once.
pub type DeadWrites = indexmap::IndexSet<DeadWrite, rustc_hash::FxBuildHasher>;
/// `(line, col_start, line_end, col_end)` of a write.
pub type WriteLoc = (u32, u16, u32, u16);

/// `dst ∪= src`, cloning a shared `dst` only when `src` adds something.
fn union_into<T: Copy + Eq + std::hash::Hash>(
    dst: &mut Arc<FxHashSet<T>>,
    src: &Arc<FxHashSet<T>>,
) {
    if Arc::ptr_eq(dst, src) {
        return;
    }
    for item in src.iter() {
        if !dst.contains(item) {
            Arc::make_mut(dst).insert(*item);
        }
    }
}

/// Append `src` dead writes onto `dst`, skipping entries already present.
///
/// Both branch contexts descend from `pre`, so they share its dead writes as a
/// prefix; only the rest of `src` is looked up, and a shared `dst` is cloned
/// only when `src` adds something.
fn extend_dead_writes_dedup(dst: &mut Arc<DeadWrites>, src: &Arc<DeadWrites>) {
    if Arc::ptr_eq(dst, src) || src.is_empty() {
        return;
    }
    let shared = dst
        .iter()
        .zip(src.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut added = src
        .iter()
        .skip(shared)
        .filter(|dw| !dst.contains(*dw))
        .peekable();
    if added.peek().is_none() {
        return;
    }
    let added: Vec<DeadWrite> = added.copied().collect();
    Arc::make_mut(dst).extend(added);
}

// ---------------------------------------------------------------------------
// FlowState
// ---------------------------------------------------------------------------

/// A type check on a plain variable whose result another variable holds.
#[derive(Clone, Debug)]
pub struct StoredCheck {
    subject: Name,
    captures: Option<Name>,
    pub check: Arc<php_ast::owned::Expr>,
}

impl PartialEq for StoredCheck {
    fn eq(&self, other: &Self) -> bool {
        self.subject == other.subject && self.check.span == other.check.span
    }
}

fn element_keys_name(name: &str) -> String {
    format!("{}[]", name.trim_start_matches('$'))
}

/// A condition on a plain variable that guarded definitions are keyed on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Guard {
    pub var: Name,
    pub kind: GuardKind,
    /// Recorded from a flag assignment: holds trivially wherever the flag can't satisfy `kind`.
    pub from_flag: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueOrigin {
    /// A handle `fopen()` opened on a literal file path.
    FileHandle,
    /// A `realpath()` result: canonical, with no `..` or symlink left.
    CanonicalPath,
    /// A value from a non-cryptographic random generator.
    WeakRandom,
    /// A request superglobal or a value read from one.
    RequestInput,
    /// A string checked not to start with `-`, so it can't pass a command-line option.
    NoLeadingDash,
    /// An `escapeshellarg()` result, already wrapped in its own single quotes.
    ShellEscaped,
    /// A path or name ending in the name the client gave an uploaded file.
    ClientFileName,
    /// A value built from the request's `Host` header.
    HostHeader,
    /// A client IP taken from a header the client can forge, such as `X-Forwarded-For`.
    SpoofableIp,
    /// The request's `Origin` header.
    OriginHeader,
    /// The output of a decoder such as `base64_decode()` or `gzinflate()`.
    Decoded,
    /// A value a condition proved non-empty and truthy.
    NonEmpty,
    /// An `openssl_verify()` or `openssl_x509_verify()` result: 1, 0, or -1 on error.
    VerifyResult,
    /// An `openssl_pkcs7_verify()` or `ldap_compare()` result: true, false, or -1 on error.
    VerifyResultBool,
    /// A MongoDB filter array with a `$where` clause that isn't a literal.
    NoSqlWhere,
    /// A value read from `$_COOKIE`.
    CookieInput,
    /// A `hash_hmac()` digest, possibly hex- or base64-encoded.
    MacDigest,
    /// A `DOMDocument` set to load external DTDs or substitute entities: `$doc->validateOnParse = true`.
    ExternalEntities,
    /// A socket a remote client connected to: `stream_socket_accept()`, `socket_accept()`.
    ClientConnection,
    /// A handle `fopen('php://output')` opened: what is written to it becomes the response.
    OutputStream,
    /// A `preg_quote()` result, which matches only its own text inside a pattern.
    RegexQuoted,
    /// A path checked to hold no `..`, so it can't climb out of a directory it's appended to.
    NoDotSegments,
    /// Every field the client sent: `$request->all()`, `$_POST`.
    RequestArray,
    /// HTML-escaped text that still holds raw `"` and `'`: `strip_tags()`, `ENT_NOQUOTES`.
    HtmlEscapedNoQuotes,
    /// HTML-escaped text that still holds raw `'`: `ENT_COMPAT`.
    HtmlEscapedDoubleQuotes,
    /// HTML-escaped text with both quotes encoded.
    HtmlEscaped,
}

impl ValueOrigin {
    /// Origins describing part of a value's content, which appending to it keeps.
    pub const CONTENT: OriginSet = OriginSet::EMPTY
        .with(ValueOrigin::WeakRandom)
        .with(ValueOrigin::RequestInput)
        .with(ValueOrigin::HostHeader)
        .with(ValueOrigin::SpoofableIp)
        .with(ValueOrigin::OriginHeader)
        .with(ValueOrigin::Decoded);
}

/// The [`ValueOrigin`]s one variable holds at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OriginSet(u32);

impl OriginSet {
    pub const EMPTY: OriginSet = OriginSet(0);

    pub const fn with(self, origin: ValueOrigin) -> Self {
        OriginSet(self.0 | (1 << origin as u32))
    }

    pub const fn without(self, origin: ValueOrigin) -> Self {
        OriginSet(self.0 & !(1 << origin as u32))
    }

    pub const fn contains(self, origin: ValueOrigin) -> bool {
        self.0 & (1 << origin as u32) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn union(self, other: OriginSet) -> Self {
        OriginSet(self.0 | other.0)
    }

    pub const fn intersection(self, other: OriginSet) -> Self {
        OriginSet(self.0 & other.0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GuardKind {
    /// `$v`, `!empty($v)`
    Truthy,
    /// `!$v`, `empty($v)`
    Falsy,
    /// `isset($v)`, `$v !== null`
    NotNull,
    /// `$v === 'x'`, `$v === 1`, `$v === true`
    Identical(FlagValue),
    /// `$v !== 'x'`, `$v !== 1`
    NotIdentical(FlagValue),
    /// `count($v) > n`
    CountAbove(i64),
}

/// A literal a flag variable is compared against or assigned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FlagValue {
    Str(Name),
    Int(i64),
    True,
    False,
}

impl FlagValue {
    fn values_of_type(ty: &Type) -> impl Iterator<Item = Self> + '_ {
        ty.types
            .iter()
            .filter_map(|atom| match atom {
                Atomic::TLiteralString(s) => Some(Self::Str(Name::from(s.as_ref()))),
                Atomic::TLiteralInt(n) => Some(Self::Int(*n)),
                Atomic::TTrue => Some(Self::True),
                Atomic::TFalse => Some(Self::False),
                _ => None,
            })
            .chain(
                ty.types
                    .iter()
                    .filter(|atom| matches!(atom, Atomic::TBool))
                    .flat_map(|_| [Self::True, Self::False]),
            )
    }

    fn is_truthy(self) -> bool {
        match self {
            Self::Str(s) => !matches!(s.as_ref(), "" | "0"),
            Self::Int(n) => n != 0,
            Self::True => true,
            Self::False => false,
        }
    }
}

impl Guard {
    /// Truthy implies not-null, and a non-null literal implies not-null (and truthy if it is).
    fn implied_by(self, established: Guard) -> bool {
        self.var == established.var
            && (self.kind == established.kind
                || match established.kind {
                    GuardKind::Truthy => self.kind == GuardKind::NotNull,
                    GuardKind::Identical(v) => {
                        self.kind == GuardKind::NotNull
                            || (self.kind == GuardKind::Truthy && v.is_truthy())
                            || matches!(self.kind, GuardKind::NotIdentical(other) if other != v)
                    }
                    GuardKind::CountAbove(m) => {
                        matches!(self.kind, GuardKind::CountAbove(n) if n <= m)
                    }
                    GuardKind::NotNull | GuardKind::Falsy | GuardKind::NotIdentical(_) => false,
                })
    }

    fn excludes(self, atom: &Atomic) -> bool {
        match (self.kind, atom) {
            (GuardKind::Falsy, atom) => is_always_truthy(atom),
            (GuardKind::NotIdentical(_) | GuardKind::CountAbove(_), _) => false,
            (_, Atomic::TNull) => true,
            (GuardKind::NotNull, _) => false,
            (GuardKind::Truthy, Atomic::TFalse | Atomic::TLiteralInt(0)) => true,
            (GuardKind::Truthy, Atomic::TLiteralString(s)) => matches!(s.as_ref(), "" | "0"),
            (GuardKind::Identical(v), Atomic::TFalse) => v != FlagValue::False,
            (GuardKind::Identical(v), Atomic::TTrue) => v != FlagValue::True,
            (GuardKind::Identical(v), Atomic::TLiteralInt(n)) => v != FlagValue::Int(*n),
            (GuardKind::Identical(v), Atomic::TLiteralString(s)) => {
                v != FlagValue::Str(Name::from(s.as_ref()))
            }
            _ => false,
        }
    }

    /// The guard's variable can never satisfy it in `ctx`, so any claim keyed on it holds there.
    fn vacuous_in(self, ctx: &FlowState) -> bool {
        self.from_flag
            && ctx
                .vars
                .get(&self.var)
                .is_none_or(|ty| ty.types.iter().all(|a| self.excludes(a)))
    }
}

fn is_always_truthy(atom: &Atomic) -> bool {
    match atom {
        Atomic::TTrue | Atomic::TNamedObject { .. } | Atomic::TObject => true,
        Atomic::TLiteralInt(n) => *n != 0,
        Atomic::TLiteralString(s) => !matches!(s.as_ref(), "" | "0"),
        _ => false,
    }
}

/// Constants and methods an anonymous class declares itself.
#[derive(Debug, Default)]
pub struct AnonMembers {
    /// Constant name to the type of its value.
    pub constants: FxHashMap<Name, Type>,
    /// Lowercase method name to its declared return type.
    pub methods: FxHashMap<Name, Type>,
    /// Interfaces it implements, which may declare constants.
    pub interfaces: Vec<Arc<str>>,
}

/// Label slots of one body's summary for parameters proven objects.
#[derive(Debug, Default)]
pub struct ObjectGuardSlots {
    /// Slots no label uses yet.
    pub free: Vec<usize>,
    /// `(param, slot)`, in the order the body proved them objects.
    pub assigned: Vec<(usize, usize)>,
    /// `(param, slot)` standing for the key names of a parameter's array.
    pub keys: Vec<(usize, usize)>,
    /// `(param, key, slot)` standing for the value under a literal key of a parameter's array.
    pub elements: Vec<(usize, Name, usize)>,
    /// `(param, prop, slot)` standing for a property of a parameter's object.
    pub props: Vec<(usize, Name, usize)>,
    /// `(param, key)`: elements the body reads as values, which other keys may not crowd out.
    pub reserved: Vec<(usize, Name)>,
}

/// Pending write locations of one variable. Almost always exactly one, so
/// it is kept inline: cloning a [`FlowState`] for each branch then does not
/// allocate once per pending variable.
pub type WriteLocs = smallvec::SmallVec<[(u32, u16, u32, u16); 1]>;

#[derive(Debug, Clone)]
pub struct FlowState {
    /// Types of variables at this point in execution.
    /// Arc-wrapped for COW semantics: fork() is O(1); mutations trigger a copy only on first write.
    /// Values are Arc<Type> so ptr_eq short-circuits merge_branches for unchanged vars.
    pub vars: Arc<FxHashMap<Name, Arc<Type>>>,

    /// Variables that are definitely assigned at this point.
    pub assigned_vars: Arc<FxHashSet<Name>>,

    /// Variables that *might* be assigned (e.g. only in one if branch).
    pub possibly_assigned_vars: Arc<FxHashSet<Name>>,

    /// The class in whose body we are analysing (`self`).
    pub self_fqcn: Option<Arc<str>>,

    /// The parent class (`parent`).
    pub parent_fqcn: Option<Arc<str>>,

    /// Late-static-binding class (`static`).
    pub static_fqcn: Option<Arc<str>>,

    /// Declared return type for the current function/method.
    pub fn_return_type: Option<Arc<Type>>,

    /// Declared exception types for the current function/method (@throws).
    pub fn_declared_throws: Arc<[Arc<str>]>,

    /// The current function/method declares `@throws void`.
    pub fn_throws_void: bool,

    /// False in script scope, where there is no docblock to declare `@throws` in.
    pub in_function_like: bool,

    /// Exception types caught by a `try`/`catch` currently enclosing this
    /// point — accumulates across nested try/catch (a call inside an inner
    /// try's body is covered if EITHER the inner or an outer catch would
    /// catch it, since an uncaught throw from the inner body propagates
    /// outward). Consulted alongside `fn_declared_throws` when checking
    /// `MissingThrowsDocblock`: a locally-caught exception never needs to be
    /// declared, the same way a caller re-declaring `@throws` doesn't.
    pub locally_caught_throws: Arc<[Arc<str>]>,

    /// Whether we are currently inside a loop.
    pub inside_loop: bool,

    /// Whether we are currently inside a finally block.
    pub inside_finally: bool,

    /// Whether the current function body contains a `yield` expression, making
    /// it a generator. Set via pre-scan before statement analysis begins so
    /// that early `return;` before the first yield is not misreported.
    pub is_generator: bool,

    /// Whether we are inside a constructor.
    pub inside_constructor: bool,

    /// The name of the method currently being analyzed (e.g. `"__wakeup"`).
    /// `None` for free functions and closures.
    pub current_method_name: Option<Arc<str>>,

    /// The property whose hook is being analyzed; `$this->prop` there is its backing value.
    pub hooked_property: Option<Arc<str>>,

    /// The FQN of the free function currently being analyzed, if any.
    /// `None` for methods (use `self_fqcn` + `current_method_name` instead)
    /// and for closures. Lets a callee identify "which function am I in" so
    /// it can look up its own declared parameters — e.g. to resolve an
    /// opaque `callable` parameter's return type from how *callers* invoke
    /// this function (`call::opaque_callback`).
    pub current_function_fqn: Option<Arc<str>>,

    /// Enclosing method/function inherited by closures and arrow functions,
    /// for resolving `@template` names. Separate from `current_*` so lifecycle
    /// and opaque-callback checks keep treating closures as their own scope.
    pub template_scope_method: Option<Arc<str>>,
    pub template_scope_function: Option<Arc<str>>,

    /// Whether we are inside a @pure function/method body.
    pub is_in_pure_fn: bool,

    /// Whether we are inside a non-constructor method of a `@psalm-immutable` class.
    /// Triggers `ImmutablePropertyModification` on `$this->prop = ...` assignments.
    pub is_in_immutable_method: bool,

    /// Whether we are inside a `@psalm-external-mutation-free` method.
    /// Triggers `ImpureMethodCall`/`ImpurePropertyAssignment` when mutating objects
    /// received as parameters (but allows `$this` mutations).
    pub is_in_external_mutation_free_method: bool,

    /// Whether we are inside the constructor of a `@psalm-immutable` class.
    /// Triggers `ImpurePropertyAssignment` on writes to a parameter's properties.
    pub is_in_immutable_ctor: bool,

    /// Whether we are inside a static method body.
    pub inside_static_method: bool,

    /// Whether `strict_types=1` is declared for this file.
    pub strict_types: bool,

    /// Variables that carry tainted (user-controlled) values at this point.
    /// Used by taint analysis.
    pub tainted_vars: Arc<FxHashMap<Name, Taint>>,

    /// Per-key taint of array variables whose literal-key writes are known;
    /// a variable's `tainted_vars` entry stays the union of its keys.
    pub tainted_keys: Arc<FxHashMap<Name, KeyTaint>>,

    /// Taint of the key names of an array, set by writes under a tainted key.
    pub key_names: Arc<FxHashMap<Name, Taint>>,

    /// Which arrays' key names `key_names` accounts for completely.
    pub key_tracking: Arc<KeyTracking>,

    /// Taint summaries of closures analyzed in this scope.
    pub closures: Arc<ClosureSummaries>,

    /// How source data reached each tainted variable, source first.
    pub taint_trails: Arc<FxHashMap<Name, Arc<[TrailStep]>>>,

    /// Variables known to hold one of a few literal strings or ints, or a list of only those.
    pub literal_values: Arc<FxHashMap<Name, LiteralValues>>,

    /// Whether this body is being analyzed for its taint summary, so
    /// arguments carrying only parameter labels still need callee summaries.
    pub summarizing_taint: bool,

    /// Whether this is a closure body, whose summary its enclosing body reads even outside summaries.
    pub summarizes_closure: bool,

    /// Whether reads of globals and static properties leave out what other functions write:
    /// set outside the main pass, where writers reading each other's globals would form a cycle.
    pub skips_global_writers: bool,

    /// Set while narrowing from `assert()`, whose check production builds compile out.
    pub ignore_taint_guards: bool,

    /// A `header('Location: ...')` call no `exit` has followed on some path to here.
    pub redirect_pending: Option<php_ast::Span>,

    /// A redirect sent in one branch of a condition but not the other, which flows on into
    /// the code after the condition.
    pub redirect_fallthrough: Option<php_ast::Span>,

    /// A condition has pinned `$_SERVER['HTTP_ORIGIN']` itself, as an allowlist check would.
    pub origin_checked: bool,

    /// An uploaded file's extension or content has been checked on some path to here.
    pub upload_checked: bool,
    /// The body accepted a client connection (`stream_socket_accept()`), so its socket reads are
    /// client data even when the socket passes through an array or `stream_select()`.
    pub accepts_clients: bool,
    /// The body checked `Request::getTrustedHosts()`, so the `Host` header it reads is one of
    /// the configured hosts.
    pub trusted_hosts_checked: bool,
    /// Request input keys a Laravel `validate()` call accepted, with the kinds its rules make them safe for.
    pub validated_input: Arc<Vec<(Name, Taint)>>,
    /// Keys a Laravel validator was built for, safe once it is checked (`fails()` false,
    /// `validate()`), with the kinds its rules make them safe for.
    pub pending_validation: Arc<Vec<(Name, Taint)>>,

    /// Inside a branch of a condition on a TLS verification setting, which honours an opt-out.
    pub tls_opt_out: bool,

    /// `Access-Control-Allow-Credentials: true` has been sent on some path to here.
    pub cors_credentials: bool,

    /// An `Access-Control-Allow-Origin` header reflecting the request's Origin, sent before
    /// any credentials header.
    pub cors_reflection: Option<php_ast::Span>,

    /// `(slot, name)` of each by-ref parameter whose exit taint the summary records.
    pub byref_out_slots: Arc<[(usize, Name)]>,
    /// The parameters whose labels the summary tracks, in slot order.
    pub param_slots: Arc<[Name]>,
    /// Bit per parameter slot whose argument this path proved isn't an array.
    pub non_array_params: u32,
    /// Bits per parameter slot whose argument this path proved truthy, and proved falsy.
    pub truthy_params: u32,
    pub falsy_params: u32,

    /// Label slots each variable carries as (part of) that argument's own
    /// value rather than something computed from it; see `taint::param_parts`.
    pub param_parts: Arc<FxHashMap<Name, Taint>>,
    /// Label slots of the arguments each variable holds whole and unchanged.
    pub param_wholes: Arc<FxHashMap<Name, Taint>>,

    /// Variables last assigned data no object can be part of; see `taint::value_may_hold_object`.
    pub plain_vars: Arc<FxHashSet<Name>>,

    /// Variables whose last assigned value has a known origin.
    pub value_origins: Arc<FxHashMap<Name, OriginSet>>,

    /// Variables holding a keyed signature the program made of another variable, `$mac = sign($url)`.
    pub signed_payloads: Arc<FxHashMap<Name, Name>>,

    /// Label slots standing for parameters the body proves objects, shared by
    /// every branch of the body; see `taint::seed_object_guards`.
    pub object_guard_slots: Option<Arc<std::sync::Mutex<ObjectGuardSlots>>>,

    /// Instance properties that carry tainted (user-controlled) values at
    /// this point, tracked the same way `prop_refined` tracks narrowed
    /// types. Key: `(object_var, prop_name)`. Set by a tainted property
    /// assignment (`$obj->prop = $_GET['x']`); read by `taint::expr_taint`
    /// so a later `$obj->prop` access is recognized as tainted.
    pub tainted_props: Arc<FxHashMap<(Name, Name), Taint>>,

    /// Properties whose taint `tainted_props` holds in full: written or guarded on every path since
    /// the last call that may change their object, so what other methods store doesn't apply.
    pub local_props: Arc<FxHashSet<(Name, Name)>>,

    /// Exact taint of elements `$obj->prop['key']` written since the last write to the whole
    /// property or call that may change the object. Key: `(object_var, prop_name, key)`.
    pub local_prop_keys: Arc<FxHashMap<(Name, Name, Name), Taint>>,

    /// Per-key taint of the array a property holds, since the last write to the whole property.
    /// Key: `(object_var, prop_name)`.
    pub prop_keys: Arc<FxHashMap<(Name, Name), KeyTaint>>,

    /// Variables that may hold the same object, each mapped to its group's root variable.
    pub object_aliases: Arc<FxHashMap<Name, Name>>,

    /// Variables bound to one value by `=&`, each mapped to its group's root variable.
    pub var_refs: Arc<FxHashMap<Name, Name>>,
    /// Variables bound by reference to an array element: the array and key, `None` for any one.
    pub element_refs: Arc<FxHashMap<Name, (Name, Option<Name>)>>,

    /// Static properties that carry tainted (user-controlled) values at this
    /// point. Key: `(fqcn, prop_name)`, mirroring how `prop_refined`'s static
    /// counterpart is keyed by FQCN instead of a receiver variable name (a
    /// FQCN can never collide with a real PHP variable name).
    pub tainted_static_props: Arc<FxHashMap<(Name, Name), Taint>>,

    /// Local variables ref-aliased directly to a var-receiver property
    /// (`$x =& $this->prop;`), keyed by the alias variable name, value is
    /// `(receiver_var, prop_name)`. A later PLAIN `$x = value` write mutates
    /// the aliased property through the reference — consulted by
    /// `check_property_write_purity_by_name` so that write runs the same
    /// purity/immutability gate a direct `$this->prop = value` write already
    /// does. Narrow: only this one AST-visible pattern is tracked, not
    /// general PHP reference semantics (ref params, `foreach(&$v)`, ref
    /// returns, chained aliases). Once set, an alias is never cleared within
    /// a scope — a plain reassignment of `$x` does not break the PHP
    /// reference, so every subsequent `$x = value` keeps mutating the
    /// property too.
    pub ref_aliases: FxHashMap<Name, (Name, Name)>,

    /// Variables a call can rewrite behind the analyzer's back: by-ref closure
    /// captures (value: the widest type the closure can leave) and `global`
    /// imports (value: `None`). Consulted by [`Self::invalidate_escaped_vars`].
    pub escaped_vars: Arc<FxHashMap<Name, Option<Type>>>,

    /// Variables a closure captured by value: a call may run the closure and change their objects' properties.
    pub captured_vars: Arc<FxHashSet<Name>>,

    /// Members of the anonymous class being analyzed, which the codebase doesn't hold.
    pub anon_members: Option<Arc<AnonMembers>>,

    /// Local variables directly assigned from a bare `clone $expr` expression
    /// (`$clone = clone $this;`), keyed by the variable's own name. A write
    /// through such a variable (`$clone->x = $value;`, the standard immutable
    /// "wither" idiom) is not an externally-visible mutation the way a write
    /// through a parameter or `$this` would be — the clone is a fresh,
    /// unaliased object nothing else can observe yet — so
    /// `check_property_write_purity`'s cross-class immutable-write check
    /// consults this set to exempt it. Cleared on any subsequent plain
    /// reassignment of the same variable to something that isn't itself a
    /// clone, since the new value may no longer be a fresh, unaliased object.
    pub cloned_local_vars: FxHashSet<Name>,

    /// Variables that have been read at least once in this scope.
    /// Used by UnusedParam detection.
    pub read_vars: Arc<FxHashSet<Name>>,

    /// Names of function/method parameters in this scope (stripped of `$`).
    /// Used to exclude parameters from UnusedVariable detection.
    /// Arc-shared — set once at context construction, never mutated during analysis.
    pub param_names: Arc<FxHashSet<Name>>,

    /// Names of by-reference parameters in this scope (stripped of `$`).
    /// Assigning to these is externally observable, so it counts as usage.
    /// Arc-shared — set once at context construction, never mutated during analysis.
    pub byref_param_names: Arc<FxHashSet<Name>>,

    /// Names of `static $var`-declared local variables (stripped of `$`),
    /// inserted dynamically as each declaration is analyzed (mirrors
    /// `byref_param_names`'s own dynamic insertion for `global $x;`).
    /// Consulted by `check_var_write_purity`/`assign_to_target`'s `Variable`
    /// arm so a later WRITE to the persistent cross-call state a `static`
    /// var holds can be checked under @mutation-free/@external-mutation-free
    /// — unlike the declaration site's own `is_in_pure_fn`-only check, which
    /// already covers @pure regardless of whether the var is later written.
    pub static_var_names: Arc<FxHashSet<Name>>,

    /// Each parameter's declared (docblock-merged) type, stripped of `$`.
    /// Unlike `vars`, this is never updated by narrowing — it's the original
    /// contract, used as a generalization ceiling when a narrowed array type
    /// widens back out (e.g. after a shape grows past its size cap).
    /// Arc-shared — set once at context construction, never mutated during analysis.
    pub declared_var_types: Arc<FxHashMap<Name, Type>>,

    /// Whether every execution path through this context has diverged
    /// (returned, thrown, or exited). Used to detect "all catch branches
    /// return" so that variables assigned only in the try body are
    /// considered definitely assigned after the try/catch.
    pub diverges: bool,

    /// Set once a variable-variable assignment (`${$name} = …`) whose target
    /// name cannot be resolved statically is seen on this path. Such an
    /// assignment may define arbitrarily-named variables, so subsequent reads of
    /// otherwise-unknown variables must not be reported as `UndefinedVariable`
    /// (matching Psalm). Monotonic: once set it propagates through clones/merges.
    pub has_dynamic_var_def: bool,

    /// Set once a dynamic-name `compact()` call (`compact($names)`/`compact(...$names)`)
    /// or a variable-variable write (`${$name} = …`) is seen on this path. Such code reads an arbitrarily-named set of variables,
    /// so a write anywhere in scope must not be reported as `UnusedVariable`/dead-write.
    /// Monotonic like `has_dynamic_var_def`, for the same reason.
    pub has_dynamic_var_read: bool,

    /// Set once an `extract()` call whose source array is tainted is seen on
    /// this path (`extract($_GET)`). `extract()` defines variables whose
    /// names are only known at runtime (`has_dynamic_var_def` already
    /// handles the "don't report undefined" side of that) — this is the
    /// taint counterpart: any later read of an otherwise-untracked variable
    /// must be treated as possibly tainted too, since it may be one
    /// `extract()` just defined from attacker-controlled data. Monotonic
    /// like `has_dynamic_var_def`, for the same reason.
    pub has_dynamic_tainted_var_def: bool,

    /// A `header()` call on every path here set a literal content type HTML can't run in.
    pub non_html_response: bool,

    /// Taint of a variable's elements by the class of the object each one is (`None` for a
    /// non-object, `"*"` for any), while every write to it was recorded here.
    pub class_taints: Arc<FxHashMap<Name, ClassTaints>>,

    /// WordPress block types fetched by literal name, `$block = $registry->get_registered('core/x')`.
    pub block_types: Arc<FxHashMap<Name, Arc<str>>>,

    /// Pre-converted (line, col_start, line_end, col_end) of the first assignment
    /// to each variable. Used to emit accurate locations for UnusedVariable / UnusedParam.
    pub var_locations: Arc<FxHashMap<Name, (u32, u16, u32, u16)>>,

    /// Tracks unread write locations per variable.
    /// When a variable is written, its entry is replaced. When the variable
    /// is read as an r-value, its entry is removed (the writes were consumed).
    /// Entries remaining at end-of-scope are dead (last write never read).
    /// Multiple locations arise from branch merges where different paths left
    /// different writes pending (e.g. a pre-loop write and a loop-body write):
    /// a later read consumes ALL of them, since any could be the live value.
    pub last_write_locs: Arc<FxHashMap<Name, WriteLocs>>,

    /// Dead writes collected during analysis: writes that were overwritten
    /// without being read first. Accumulated via union across branches.
    pub dead_writes: Arc<DeadWrites>,

    /// Write locations that were consumed by a read on SOME path. A write is
    /// only dead if NO path reads it, so consumption is permanent: merges
    /// union this set and filter pending/dead writes against it, and the
    /// end-of-scope report skips consumed locations. Fixes false positives
    /// like `$x = new stdClass; foreach (...) { $x = $v; } return $x === ...`
    /// where the pre-loop write is overwritten in the body but read on the
    /// loop-never-ran path.
    pub consumed_write_locs: Arc<FxHashSet<(Name, WriteLoc)>>,

    /// Variables that are foreach iteration values in this scope.
    /// Used to emit UnusedForeachValue instead of UnusedVariable for these names.
    pub foreach_value_var_names: FxHashSet<Name>,

    /// Variables bound by a by-reference foreach (`foreach ($arr as &$val)`)
    /// or a reference assignment (`$x = &$y`).
    /// Writes to these variables always have a side effect (they mutate the
    /// source array through the reference), so dead-write detection must not
    /// flag them as UnusedVariable.
    pub foreach_byref_var_names: FxHashSet<Name>,

    /// Variables bound by a catch clause (`catch (Exception $e)`).
    /// These are declared by the runtime, not by developer assignment, so an
    /// unused catch variable must not produce an UnusedVariable diagnostic.
    pub catch_var_names: FxHashSet<Name>,

    /// Names of template parameters in the current function/method.
    /// Used during type narrowing to correctly handle generic template variables.
    /// Arc-shared — set once at context construction, never mutated during analysis.
    pub template_param_names: Arc<FxHashSet<Name>>,

    /// Names of function/method parameters whose declared types were expanded
    /// from template param bounds (e.g. `@template T of Exception` + `@param T $e`).
    /// Throw analysis uses this to suppress `MissingThrowsDocblock` when a
    /// parameter of generic exception type is re-thrown — the caller owns the
    /// `@throws` declaration, not the generic helper.
    pub template_typed_params: Arc<FxHashSet<Name>>,

    /// Variables defined only under a guard condition that stay defined wherever
    /// the same condition holds again. Key: variable, value: the guard.
    pub guarded_defs: Arc<FxHashMap<Name, Vec<Guard>>>,

    /// `$is = $x instanceof C` and similar checks, keyed by `$is`, so `if ($is)` can narrow `$x`.
    pub stored_checks: Arc<FxHashMap<Name, StoredCheck>>,

    /// FQCNs proven to exist in this branch via a `class_exists()` /
    /// `interface_exists()` / `trait_exists()` guard.  Used to suppress
    /// `UndefinedClass` diagnostics inside guarded branches.
    pub class_exists_guards: ClassExistsGuards,

    /// `expr_key`s (same shape as `method_exists_guards`) of a variable/
    /// property/static-property proven to hold an existing, loaded class
    /// name via a `class_exists($x)`/`interface_exists($x)`/etc. guard —
    /// distinct from `class_exists_guards`, which only ever records a
    /// LITERAL class name argument (`class_exists(Foo::class)`), never a
    /// variable's runtime value. Used to strip a spuriously-modeled `|false`
    /// from `class_implements($x)`/`class_parents($x)`/`class_uses($x)`'s
    /// return type once the same `$x` was already proven loaded.
    pub class_exists_guarded_exprs: FxHashSet<Arc<str>>,

    /// Constant names proven to exist in this branch via a `defined('NAME')`
    /// guard. Used to suppress `UndefinedConstant` inside guarded branches.
    pub defined_guards: ClassExistsGuards,

    /// Function names proven to exist in this branch via a
    /// `function_exists('fn')` guard. Used to suppress `UndefinedFunction`
    /// inside guarded branches.
    pub function_exists_guards: ClassExistsGuards,

    /// `(expr_key, method_name)` pairs proven to exist via a `method_exists($expr, 'method')`
    /// guard. Used to suppress `UndefinedMethod` inside guarded branches.
    /// `expr_key` is a compact string like `"this->notification"` or `"foo"`.
    pub method_exists_guards: FxHashSet<(Arc<str>, Arc<str>)>,
    /// Set around the next closure literal analyzed: it is rebound, so `$this` is not the enclosing class.
    pub(crate) rebound_closure_this: bool,

    /// `(expr_key, property_name)` pairs proven to exist via a
    /// `property_exists($expr, 'prop')` or `isset($expr->prop)` guard. Used to
    /// suppress `UndefinedProperty` inside guarded branches (dynamic/BC
    /// properties not declared on the class). Same `expr_key` shape as
    /// `method_exists_guards`.
    pub property_exists_guards: FxHashSet<(Arc<str>, Arc<str>)>,

    /// `(expr_key, throwing_method_name)` pairs proven safe via a Reflection
    /// existence-guard *instance* method — `$refl->hasMethod($n)` guards a
    /// same-receiver `getMethod($n)`, `$param->isDefaultValueAvailable()`
    /// guards `getDefaultValue()`. Distinct from `method_exists_guards`
    /// (which is about the global `method_exists()`/`property_exists()`
    /// functions and suppresses `UndefinedMethod`/`UndefinedProperty`): this
    /// suppresses `MissingThrowsDocblock` on the twin call, since the guard
    /// proves it can't throw its documented `ReflectionException`.
    pub reflection_throws_guards: FxHashSet<(Arc<str>, Arc<str>)>,

    /// Extension names proven to be loaded via an `extension_loaded('name')` guard.
    /// When non-empty, `UndefinedClass` is suppressed for any class in the guarded
    /// block — the calling code explicitly verified the extension is present.
    pub extension_loaded_guards: FxHashSet<Arc<str>>,

    /// Inside a `PHP_VERSION_ID` check that only versions newer than the target pass,
    /// where built-in symbols those versions add aren't reported as undefined.
    pub newer_php_guard: bool,

    /// Narrowed/refined types for instance-property accesses tracked through
    /// the current scope.  Key: `(object_var, prop_name)` e.g. `("this", "id")`.
    /// Set by property assignments and null-guard narrowing; read by
    /// `analyze_property_access` before falling back to the declared type.
    pub prop_refined: Arc<FxHashMap<(Name, Name), Arc<Type>>>,

    /// Readonly properties (native or `@readonly`) definitely assigned at
    /// least once on every path reaching this point, keyed like
    /// `prop_refined`. Populated only for writes inside the scope PHP allows
    /// to initialize a readonly property (the declaring class's constructor,
    /// or — for native `readonly` — any method of the declaring class).
    /// Consulted before recording a further write to the same property, to
    /// catch PHP's "cannot modify readonly property once initialized" at
    /// analysis time (e.g. two assignments to the same property in one
    /// constructor). Merged by intersection across branches: a property
    /// written on only one of two branches isn't *definitely* initialized
    /// afterward, so a later write there isn't certainly a re-init.
    pub readonly_initialized: Arc<FxHashSet<(Name, Name)>>,

    /// `$this->prop = value` (plain assignment only) property names
    /// definitely written on every path reaching this point in the current
    /// constructor. Used by the constructor definite-assignment check (a
    /// native-typed, non-nullable, default-less own property must be
    /// assigned before the constructor can exit) — merged by intersection
    /// like `readonly_initialized`, for the same reason: a write on only one
    /// branch isn't certain on every path.
    pub assigned_this_props: Arc<FxHashSet<Name>>,

    /// Set once `$this` is passed to, or a call is made through, something
    /// whose body isn't analyzed here (a method/function call on or passing
    /// `$this`, a static forwarding call, a closure invocation) — such a
    /// call might initialize a property on `$this`'s behalf. Monotonic, like
    /// `has_dynamic_var_def`: once true it stays true across merges. The
    /// constructor definite-assignment check abstains entirely when this is
    /// set, rather than risk flagging a property actually initialized by a
    /// delegating helper call it can't see into.
    pub this_escaped_to_call: bool,

    /// Transient hint set by `analyze_assign` immediately before analyzing a
    /// plain (non-by-ref) assignment's RHS, naming the LHS variable, and
    /// cleared right after. Lets `analyze_closure` distinguish the
    /// self-referential idiom `$f = function () use (&$f) {...}` (where an
    /// undefined by-ref capture sharing the assignment target's name should
    /// be seeded as callable) from the equally common by-ref out-param idiom
    /// (`set_error_handler(function () use (&$error) { $error = ...; })`,
    /// no enclosing assignment at all) — the two require different seed
    /// types.
    /// The flag is false when the RHS is not the closure itself, so the
    /// variable may hold null (`$prev = set_error_handler(function () use (&$prev) {…})`).
    pub self_ref_closure_hint: Option<(Name, bool)>,
    /// Type of the variable a short-circuit RHS assigns (`A && $x = f()`), as it was
    /// before the RHS, by the RHS's span start. Holds on the path where the RHS is skipped.
    pub rhs_skipped_vars: Arc<FxHashMap<u32, (Name, Type)>>,
}

/// Pre-built superglobal initial state, shared across all FlowState instances.
///
/// PHP superglobals are always in scope. Building them fresh per scope costs
/// ~11 Arc allocations + map insertions per function/method. A static snapshot
/// lets each new scope start with a cheap Arc clone; the first local-variable
/// write triggers `Arc::make_mut`, which COW-copies at that point — identical
/// semantics, zero extra allocations on the common path.
fn superglobal_vars() -> &'static Arc<FxHashMap<Name, Arc<Type>>> {
    static VARS: std::sync::OnceLock<Arc<FxHashMap<Name, Arc<Type>>>> = std::sync::OnceLock::new();
    VARS.get_or_init(|| {
        let mixed = Arc::new(mir_types::Type::mixed());
        let mut map = FxHashMap::default();
        for sg in &[
            "_SERVER", "_GET", "_POST", "_REQUEST", "_SESSION", "_COOKIE", "_FILES", "_ENV",
            "GLOBALS", "argv", "argc",
        ] {
            map.insert(Name::from(*sg), Arc::clone(&mixed));
        }
        Arc::new(map)
    })
}

fn superglobal_assigned() -> &'static Arc<FxHashSet<Name>> {
    static ASSIGNED: std::sync::OnceLock<Arc<FxHashSet<Name>>> = std::sync::OnceLock::new();
    ASSIGNED.get_or_init(|| {
        let set: FxHashSet<Name> = [
            "_SERVER", "_GET", "_POST", "_REQUEST", "_SESSION", "_COOKIE", "_FILES", "_ENV",
            "GLOBALS", "argv", "argc",
        ]
        .iter()
        .map(|s| Name::from(*s))
        .collect();
        Arc::new(set)
    })
}

/// Temporarily overrides `self_fqcn`/`parent_fqcn`/`static_fqcn` on a
/// [`FlowState`] — e.g. so a `Closure::bind`/`bindTo` closure-literal argument
/// gets analyzed (or, for the assign-then-bind idiom, re-analyzed) against the
/// rebound scope's class instead of its lexically enclosing one. Callers must
/// pair [`Self::apply`] with [`Self::restore`] around exactly the analysis
/// call the override should affect.
pub(crate) struct ScopeOverrideGuard {
    saved_self: Option<Arc<str>>,
    saved_parent: Option<Arc<str>>,
    saved_static: Option<Arc<str>>,
}

impl ScopeOverrideGuard {
    pub(crate) fn apply(
        ctx: &mut FlowState,
        db: &dyn crate::db::MirDatabase,
        scope: &Arc<str>,
    ) -> Self {
        let parent = crate::db::find_class_like(db, crate::db::Fqcn::from_str(db, scope.as_ref()))
            .and_then(|c| c.parent().cloned());
        let saved_self = ctx.self_fqcn.replace(scope.clone());
        let saved_parent = std::mem::replace(&mut ctx.parent_fqcn, parent);
        let saved_static = ctx.static_fqcn.replace(scope.clone());
        Self {
            saved_self,
            saved_parent,
            saved_static,
        }
    }

    /// Like [`Self::apply`], but a rebind with no resolvable scope only makes `$this` an unknown object.
    pub(crate) fn apply_rebind(
        ctx: &mut FlowState,
        db: &dyn crate::db::MirDatabase,
        rebind: &crate::call::ClosureRebind,
    ) -> Self {
        match rebind {
            crate::call::ClosureRebind::Scope(scope) => Self::apply(ctx, db, scope),
            crate::call::ClosureRebind::UnknownThis => {
                ctx.rebound_closure_this = true;
                Self {
                    saved_self: ctx.self_fqcn.clone(),
                    saved_parent: ctx.parent_fqcn.clone(),
                    saved_static: ctx.static_fqcn.clone(),
                }
            }
        }
    }

    pub(crate) fn restore(self, ctx: &mut FlowState) {
        ctx.rebound_closure_this = false;
        ctx.self_fqcn = self.saved_self;
        ctx.parent_fqcn = self.saved_parent;
        ctx.static_fqcn = self.saved_static;
    }
}

impl FlowState {
    /// Hooks that rebuild an object's state in place, so writing `$this` properties is their job.
    pub(crate) fn in_state_rebuild_hook(&self) -> bool {
        self.current_method_name.as_deref().is_some_and(|m| {
            m.eq_ignore_ascii_case("__clone")
                || m.eq_ignore_ascii_case("__unserialize")
                || m.eq_ignore_ascii_case("unserialize")
        })
    }

    /// Whether `$this->prop` here is inside a hook of `owner::$prop`, so it touches the backing value.
    pub(crate) fn in_own_hook(&self, on_this: bool, owner: &str, prop: &str) -> bool {
        on_this
            && self.hooked_property.as_deref() == Some(prop)
            && self
                .self_fqcn
                .as_deref()
                .is_some_and(|fqcn| fqcn.eq_ignore_ascii_case(owner))
    }

    pub(crate) fn set_unknown_this(&mut self) {
        let this = Name::from("this");
        Arc::make_mut(&mut self.vars).insert(
            this,
            mir_codebase::definitions::wrap_var_type(Type::single(Atomic::TObject)),
        );
        Arc::make_mut(&mut self.assigned_vars).insert(this);
    }

    pub fn template_method(&self) -> Option<&Arc<str>> {
        self.current_method_name
            .as_ref()
            .or(self.template_scope_method.as_ref())
    }

    pub fn template_function(&self) -> Option<&Arc<str>> {
        self.current_function_fqn
            .as_ref()
            .or(self.template_scope_function.as_ref())
    }

    /// Lets a closure/arrow-function body resolve the enclosing `@template`s.
    pub fn inherit_template_scope(&mut self, parent: &FlowState) {
        self.template_scope_method = parent.template_method().cloned();
        self.template_scope_function = parent.template_function().cloned();
    }

    pub fn new() -> Self {
        Self {
            vars: Arc::clone(superglobal_vars()),
            assigned_vars: Arc::clone(superglobal_assigned()),
            possibly_assigned_vars: Arc::new(FxHashSet::default()),
            self_fqcn: None,
            parent_fqcn: None,
            static_fqcn: None,
            fn_return_type: None,
            fn_declared_throws: Arc::from([]),
            fn_throws_void: false,
            in_function_like: false,
            locally_caught_throws: Arc::from([]),
            inside_loop: false,
            has_dynamic_var_def: false,
            has_dynamic_var_read: false,
            has_dynamic_tainted_var_def: false,
            non_html_response: false,
            class_taints: Arc::default(),
            block_types: Arc::default(),
            inside_finally: false,
            is_generator: false,
            inside_constructor: false,
            current_method_name: None,
            hooked_property: None,
            current_function_fqn: None,
            template_scope_method: None,
            template_scope_function: None,
            is_in_pure_fn: false,
            is_in_immutable_method: false,
            is_in_external_mutation_free_method: false,
            is_in_immutable_ctor: false,
            inside_static_method: false,
            strict_types: false,
            tainted_vars: Arc::default(),
            tainted_keys: Arc::default(),
            key_names: Arc::default(),
            key_tracking: Arc::default(),
            closures: Arc::default(),
            taint_trails: Arc::default(),
            literal_values: Arc::default(),
            summarizing_taint: false,
            summarizes_closure: false,
            skips_global_writers: false,
            ignore_taint_guards: false,
            redirect_pending: None,
            redirect_fallthrough: None,
            origin_checked: false,
            upload_checked: false,
            accepts_clients: false,
            trusted_hosts_checked: false,
            validated_input: Arc::default(),
            pending_validation: Arc::default(),
            tls_opt_out: false,
            cors_credentials: false,
            cors_reflection: None,
            byref_out_slots: Arc::default(),
            param_slots: Arc::default(),
            non_array_params: 0,
            truthy_params: 0,
            falsy_params: 0,
            param_parts: Arc::default(),
            param_wholes: Arc::default(),
            plain_vars: Arc::default(),
            value_origins: Arc::default(),
            signed_payloads: Arc::default(),
            object_guard_slots: None,
            tainted_props: Arc::default(),
            local_props: Arc::default(),
            local_prop_keys: Arc::default(),
            prop_keys: Arc::default(),
            object_aliases: Arc::default(),
            var_refs: Arc::default(),
            element_refs: Arc::default(),
            tainted_static_props: Arc::default(),
            ref_aliases: FxHashMap::default(),
            escaped_vars: Arc::default(),
            captured_vars: Arc::default(),
            anon_members: None,
            cloned_local_vars: FxHashSet::default(),
            read_vars: FxHashSet::default().into(),
            param_names: Arc::new(FxHashSet::default()),
            byref_param_names: Arc::new(FxHashSet::default()),
            static_var_names: Arc::new(FxHashSet::default()),
            declared_var_types: Arc::new(FxHashMap::default()),
            diverges: false,
            var_locations: FxHashMap::default().into(),
            last_write_locs: FxHashMap::default().into(),
            dead_writes: Default::default(),
            consumed_write_locs: FxHashSet::default().into(),
            foreach_value_var_names: FxHashSet::default(),
            foreach_byref_var_names: FxHashSet::default(),
            catch_var_names: FxHashSet::default(),
            template_param_names: Arc::new(FxHashSet::default()),
            template_typed_params: Arc::new(FxHashSet::default()),
            guarded_defs: Arc::new(FxHashMap::default()),
            stored_checks: Arc::new(FxHashMap::default()),
            class_exists_guards: FxHashSet::default(),
            class_exists_guarded_exprs: FxHashSet::default(),
            defined_guards: FxHashSet::default(),
            function_exists_guards: FxHashSet::default(),
            method_exists_guards: FxHashSet::default(),
            rebound_closure_this: false,
            property_exists_guards: FxHashSet::default(),
            reflection_throws_guards: FxHashSet::default(),
            extension_loaded_guards: FxHashSet::default(),
            newer_php_guard: false,
            prop_refined: Arc::new(FxHashMap::default()),
            readonly_initialized: Arc::new(FxHashSet::default()),
            assigned_this_props: Arc::new(FxHashSet::default()),
            this_escaped_to_call: false,
            self_ref_closure_hint: None,
            rhs_skipped_vars: Arc::default(),
        }
    }

    /// Returns true if the given FQCN is suppressed by a `class_exists()` or
    /// `extension_loaded()` guard in the current branch. Use this instead of
    /// directly consulting `class_exists_guards` so that both guard kinds are
    /// respected uniformly.
    pub fn is_class_guarded(&self, fqcn: &str) -> bool {
        self.class_exists_guards.contains(fqcn)
            || !self.extension_loaded_guards.is_empty()
            || self.newer_php_guard
    }

    /// True when `method_exists()` proves `method_lc` on the receiver: keyed by its
    /// expression, or by class name (`method_exists('Foo', ..)`) for a receiver typed exactly `fqcn`.
    pub fn is_method_guarded(
        &self,
        receiver_key: Option<Arc<str>>,
        fqcn: &str,
        method_lc: &str,
    ) -> bool {
        let guarded = |key: Arc<str>| {
            self.method_exists_guards
                .contains(&(key, Arc::from(method_lc)))
        };
        self.newer_php_guard
            || receiver_key.is_some_and(guarded)
            || guarded(Arc::from(format!("cls:{fqcn}").as_str()))
    }

    /// Create a context seeded with the given parameters.
    #[allow(clippy::too_many_arguments)]
    pub fn for_function(
        params: &[mir_codebase::DeclaredParam],
        return_type: Option<Type>,
        declared_throws: Arc<[Arc<str>]>,
        self_fqcn: Option<Arc<str>>,
        parent_fqcn: Option<Arc<str>>,
        static_fqcn: Option<Arc<str>>,
        strict_types: bool,
        is_static: bool,
    ) -> Self {
        Self::for_method(
            params,
            return_type,
            declared_throws,
            self_fqcn,
            parent_fqcn,
            static_fqcn,
            strict_types,
            false,
            is_static,
        )
    }

    /// Like `for_function` but also sets `inside_constructor`.
    #[allow(clippy::too_many_arguments)]
    pub fn for_method(
        params: &[mir_codebase::DeclaredParam],
        return_type: Option<Type>,
        declared_throws: Arc<[Arc<str>]>,
        self_fqcn: Option<Arc<str>>,
        parent_fqcn: Option<Arc<str>>,
        static_fqcn: Option<Arc<str>>,
        strict_types: bool,
        inside_constructor: bool,
        is_static: bool,
    ) -> Self {
        Self::for_method_with_templates(
            params,
            return_type,
            declared_throws,
            self_fqcn,
            parent_fqcn,
            static_fqcn,
            strict_types,
            inside_constructor,
            is_static,
            None,
        )
    }

    /// Like `for_method` but also accepts template parameters.
    #[allow(clippy::too_many_arguments)]
    pub fn for_method_with_templates(
        params: &[mir_codebase::DeclaredParam],
        return_type: Option<Type>,
        declared_throws: Arc<[Arc<str>]>,
        self_fqcn: Option<Arc<str>>,
        parent_fqcn: Option<Arc<str>>,
        static_fqcn: Option<Arc<str>>,
        strict_types: bool,
        inside_constructor: bool,
        is_static: bool,
        template_params: Option<&[mir_codebase::TemplateParam]>,
    ) -> Self {
        let mut ctx = Self::new();
        ctx.fn_return_type = return_type.map(Arc::new);
        ctx.fn_declared_throws = declared_throws;
        ctx.in_function_like = true;
        ctx.self_fqcn = self_fqcn.clone();
        ctx.parent_fqcn = parent_fqcn;
        ctx.static_fqcn = static_fqcn;
        ctx.strict_types = strict_types;
        ctx.inside_constructor = inside_constructor;

        // Build local sets — wrap in Arc at the end (set-once, never mutated during analysis).
        let mut template_param_names: FxHashSet<Name> = FxHashSet::default();
        let mut template_typed_params: FxHashSet<Name> = FxHashSet::default();
        let mut param_names: FxHashSet<Name> = FxHashSet::default();
        let mut byref_param_names: FxHashSet<Name> = FxHashSet::default();
        let mut declared_var_types: FxHashMap<Name, Type> = FxHashMap::default();

        // Build a map of template names to their bounds for parameter type resolution
        let mut template_bounds_map: FxHashMap<Name, Type> = FxHashMap::default();
        if let Some(templates) = template_params {
            for tp in templates {
                let tp_sym = Name::from(tp.name.as_ref());
                template_param_names.insert(tp_sym);
                if let Some(bound) = &tp.bound {
                    template_bounds_map.insert(tp_sym, (**bound).clone());
                }
            }
        }

        for p in params {
            let mut elem_ty =
                p.ty.as_ref()
                    .map(|arc| (**arc).clone())
                    .unwrap_or_else(Type::mixed);

            // Resolve template references to their bounds
            // If the parameter type is a bare unqualified name matching a template parameter,
            // replace it with the template's bound
            let mut is_template_typed = false;
            if elem_ty.types.len() == 1 {
                match &elem_ty.types[0] {
                    mir_types::Atomic::TNamedObject { fqcn, type_params }
                        if type_params.is_empty() && !fqcn.contains('\\') =>
                    {
                        if let Some(bound) = template_bounds_map.get(fqcn) {
                            elem_ty = bound.clone();
                            is_template_typed = true;
                        }
                    }
                    mir_types::Atomic::TTemplateParam { as_type, .. } if !as_type.is_mixed() => {
                        let preserve_template = as_type.types.iter().any(|bound_atomic| {
                            matches!(
                                bound_atomic,
                                mir_types::Atomic::TArray { .. }
                                    | mir_types::Atomic::TNonEmptyArray { .. }
                                    | mir_types::Atomic::TList { .. }
                                    | mir_types::Atomic::TNonEmptyList { .. }
                                    | mir_types::Atomic::TKeyedArray { .. }
                            )
                        });
                        // Keep array-like template params intact so foreach and
                        // key-of/value-of projections can specialize them later
                        // at the call site. Non-array bounds still erase to the
                        // bound for the existing body checks.
                        if !preserve_template {
                            elem_ty = (**as_type).clone();
                        }
                        is_template_typed = true;
                    }
                    _ => {}
                }
            }

            // Variadic params like `Type ...$name` are accessed as `list<Type>` in the body.
            // If the docblock already provides a list/array collection type, don't double-wrap.
            let ty = if p.is_variadic {
                // A string-only key (`@param array<string,int> ...$maps`) means
                // each argument IS a whole string-keyed array, not a bare V —
                // same distinction `crate::generic::variadic_element_type`
                // already draws for call-site argument checking. Without this
                // guard, `$maps` itself bound to the flat aggregate type
                // instead of `list<array<string,int>>`, corrupting every
                // per-argument use (e.g. a `foreach` over `$maps`).
                let already_collection = elem_ty.types.iter().any(|a| {
                    matches!(
                        a,
                        mir_types::Atomic::TList { .. } | mir_types::Atomic::TNonEmptyList { .. }
                    ) || matches!(
                        a,
                        mir_types::Atomic::TArray { key, .. }
                            | mir_types::Atomic::TNonEmptyArray { key, .. }
                            if crate::generic::key_admits_int_variadic_index(key)
                    )
                });
                if already_collection {
                    elem_ty
                } else {
                    mir_types::Type::single(mir_types::Atomic::TList {
                        value: Box::new(elem_ty),
                    })
                }
            } else {
                elem_ty
            };
            let name = Name::from(p.name.as_ref().trim_start_matches('$'));
            declared_var_types.insert(name, ty.clone());
            Arc::make_mut(&mut ctx.vars).insert(name, mir_codebase::definitions::wrap_var_type(ty));
            Arc::make_mut(&mut ctx.assigned_vars).insert(name);
            param_names.insert(name);
            if is_template_typed {
                template_typed_params.insert(name);
            }
            if p.is_byref {
                byref_param_names.insert(name);
            }
        }

        ctx.inside_static_method = is_static;

        // Inject $this for non-static methods so that $this->method() can be
        // resolved without hitting the mixed-receiver early-return guard.
        if !is_static {
            if let Some(fqcn) = self_fqcn {
                let this_ty = mir_types::Type::single(mir_types::Atomic::TNamedObject {
                    fqcn: mir_types::Name::from(fqcn.as_ref()),
                    type_params: mir_types::union::empty_type_params(),
                });
                let this_sym = Name::from("this");
                Arc::make_mut(&mut ctx.vars)
                    .insert(this_sym, mir_codebase::definitions::wrap_var_type(this_ty));
                Arc::make_mut(&mut ctx.assigned_vars).insert(this_sym);
            }
        }

        ctx.param_names = Arc::new(param_names);
        ctx.byref_param_names = Arc::new(byref_param_names);
        ctx.declared_var_types = Arc::new(declared_var_types);
        ctx.template_param_names = Arc::new(template_param_names);
        ctx.template_typed_params = Arc::new(template_typed_params);

        ctx
    }

    /// Registers the enclosing class's `@template` names as in-scope templates.
    pub fn add_class_templates(&mut self, templates: &[mir_codebase::TemplateParam]) {
        if templates.is_empty() {
            return;
        }
        let names = Arc::make_mut(&mut self.template_param_names);
        names.extend(templates.iter().map(|tp| Name::from(tp.name.as_ref())));
    }

    /// The concrete class named by a `class-string<X>` atom; `None` when `X` is
    /// an in-scope `@template` (an unknown class, not a literal one).
    pub fn class_string_target<'a>(&self, atomic: &'a mir_types::Atomic) -> Option<&'a str> {
        match atomic {
            mir_types::Atomic::TClassString(Some(name))
                if !self.template_param_names.contains(name) =>
            {
                Some(name.as_ref())
            }
            _ => None,
        }
    }

    /// Get the type of a variable. Returns `mixed` if not found.
    pub fn get_var(&self, name: &str) -> Type {
        self.get_var_sym(Name::from(name.trim_start_matches('$')))
    }

    /// [`Self::get_var`] for an already-interned name — lets per-expression
    /// callers intern once instead of re-hashing the string per call.
    pub fn get_var_sym(&self, sym: Name) -> Type {
        self.vars
            .get(&sym)
            .map(|a| (**a).clone())
            .unwrap_or_else(Type::mixed)
    }

    /// Set the type of a variable and mark it as assigned.
    pub fn set_var(&mut self, name: &str, ty: Type) {
        let sym = Name::from(name.trim_start_matches('$'));
        if let Some(root) = self.var_refs.get(&sym).copied() {
            let peers: Vec<Name> = self
                .var_refs
                .iter()
                .filter(|(var, group)| **group == root && **var != sym)
                .map(|(var, _)| *var)
                .collect();
            for peer in peers {
                self.write_var_type(peer, ty.clone());
            }
        }
        self.write_var_type(sym, ty);
    }

    fn write_var_type(&mut self, sym: Name, ty: Type) {
        remove_entry(&mut self.block_types, &sym);
        if self.literal_values.contains_key(&sym) {
            Arc::make_mut(&mut self.literal_values).remove(&sym);
        }
        self.narrow_var(sym.as_str(), ty);
        self.unbind_closure(sym);
        self.drop_guards_on(sym);
        self.drop_element_refinements(sym.as_str(), true);
        self.drop_index_hop_receivers(sym.as_str());
    }

    /// Discards refinements keyed on a literal-index hop of `root` (`"args[1]"`, `"args[1]->p"`).
    pub(crate) fn drop_index_hop_receivers(&mut self, root: &str) {
        let stale = |obj: &Name| {
            obj.as_str()
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('['))
        };
        if self.prop_refined.keys().any(|(obj, _)| stale(obj)) {
            Arc::make_mut(&mut self.prop_refined).retain(|(obj, _), _| !stale(obj));
        }
    }

    /// Discards element refinements (`[key]` entries) read from `receiver`, or keyed by the variable `receiver`.
    pub(crate) fn drop_element_refinements(&mut self, receiver: &str, is_var: bool) {
        if self.prop_refined.is_empty() {
            return;
        }
        let chained = |obj: &str| {
            obj.strip_prefix(receiver)
                .is_some_and(|rest| rest.starts_with("->"))
        };
        let keyed_by_var = |prop: &str| {
            prop.strip_prefix("[$")
                .and_then(|rest| rest.strip_suffix(']'))
                == Some(receiver)
        };
        let stale = |(obj, prop): &(Name, Name)| {
            prop.as_str().starts_with('[')
                && (obj.as_str() == receiver
                    || (is_var && (chained(obj.as_str()) || keyed_by_var(prop.as_str()))))
        };
        if self.prop_refined.keys().any(stale) {
            Arc::make_mut(&mut self.prop_refined).retain(|k, _| !stale(k));
        }
    }

    /// [`Self::set_var`] for a type refinement: the value is unchanged, so
    /// guarded definitions that involve `name` stay valid.
    pub fn narrow_var(&mut self, name: &str, ty: Type) {
        let name = Name::from(name.trim_start_matches('$'));
        Arc::make_mut(&mut self.vars).insert(name, mir_codebase::definitions::wrap_var_type(ty));
        if !self.assigned_vars.contains(&name) {
            Arc::make_mut(&mut self.assigned_vars).insert(name);
        }
    }

    /// Marks `name` as rewritable by any later call; see [`Self::escaped_vars`].
    pub fn mark_escaped(&mut self, name: &str, widest: Option<Type>) {
        let name = Name::from(name.trim_start_matches('$'));
        if widest.is_none() && self.escaped_vars.contains_key(&name) {
            return;
        }
        let escaped = Arc::make_mut(&mut self.escaped_vars);
        match (escaped.get_mut(&name), widest) {
            (Some(Some(existing)), Some(ty)) => existing.merge_with(&ty),
            (Some(existing), Some(ty)) => *existing = Some(ty),
            (Some(_), None) => {}
            (None, widest) => {
                escaped.insert(name, widest);
            }
        }
    }

    /// Records a read of `name`; see [`Self::read_vars`].
    pub fn mark_read(&mut self, name: Name) {
        if !self.read_vars.contains(&name) {
            Arc::make_mut(&mut self.read_vars).insert(name);
        }
    }

    /// Marks `name` as captured by value in a closure; see [`Self::captured_vars`].
    pub fn mark_captured(&mut self, name: &str) {
        let name = Name::from(name.trim_start_matches('$'));
        if !self.captured_vars.contains(&name) {
            Arc::make_mut(&mut self.captured_vars).insert(name);
        }
    }

    /// Drops narrowing of escaped variables and of captured objects' properties: a call may have changed them.
    pub fn invalidate_escaped_vars(&mut self) {
        if !self.captured_vars.is_empty() {
            let captured: Vec<Name> = self.captured_vars.iter().copied().collect();
            for name in captured {
                self.invalidate_prop_refined_receiver(name.as_str());
            }
        }
        if self.escaped_vars.is_empty() {
            return;
        }
        let mut updates: Vec<(Name, Type)> = Vec::new();
        for (name, widest) in self.escaped_vars.iter() {
            let Some(current) = self.vars.get(name) else {
                continue;
            };
            let widened = match widest {
                Some(widest) => {
                    let mut ty = (**current).clone();
                    ty.merge_with(widest);
                    ty
                }
                None if current.types.iter().any(is_literal_scalar) => {
                    crate::stmt::widen_for_check((**current).clone())
                }
                None => continue,
            };
            if widened != **current {
                updates.push((*name, widened));
            }
        }
        for (name, ty) in updates {
            Arc::make_mut(&mut self.vars)
                .insert(name, mir_codebase::definitions::wrap_var_type(ty));
        }
    }

    pub fn store_check(&mut self, var: &str, subject: &str, check: &php_ast::owned::Expr) {
        let subject = Name::from(subject);
        let stored = StoredCheck {
            subject,
            captures: crate::taint_guard::match_captures(check).map(Name::from),
            check: Arc::new(check.clone()),
        };
        Arc::make_mut(&mut self.stored_checks).insert(Name::from(var), stored);
    }

    /// The check `var` holds, unless a call may have rewritten its subject.
    pub fn stored_check(&self, var: &str) -> Option<Arc<php_ast::owned::Expr>> {
        if self.stored_checks.is_empty() {
            return None;
        }
        let stored = self.stored_checks.get(&Name::from(var))?;
        let escaped = self.escaped_vars.contains_key(&stored.subject)
            || stored
                .captures
                .is_some_and(|m| self.escaped_vars.contains_key(&m));
        (!escaped).then(|| stored.check.clone())
    }

    /// `$r = &$x` lets later writes to `$r` change `$x` unseen.
    pub fn drop_stored_checks_on(&mut self, subject: &str) {
        if !self.stored_checks.is_empty() {
            let subject = Name::from(subject);
            Arc::make_mut(&mut self.stored_checks)
                .retain(|_, s| s.subject != subject && s.captures != Some(subject));
        }
    }

    /// Drops guarded defs whose guard condition involves `name`.
    pub(crate) fn drop_guards_on(&mut self, name: Name) {
        if !self.stored_checks.is_empty() {
            Arc::make_mut(&mut self.stored_checks)
                .retain(|var, s| *var != name && s.subject != name && s.captures != Some(name));
        }
        self.drop_guards_where(|var| {
            var == name.as_str()
                || var
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with('[') || rest.starts_with("->"))
        });
    }

    /// Drops guarded defs whose guard is on a property of the receiver `prefix` ends in (`this->`)
    /// or on the property `prefix` names (`this->p`).
    pub(crate) fn drop_prop_guards(&mut self, prefix: &str) {
        self.drop_guards_where(|var| {
            var.strip_prefix(prefix).is_some_and(|rest| {
                rest.is_empty() || prefix.ends_with("->") || rest.starts_with("->")
            })
        });
    }

    fn drop_guards_where(&mut self, on: impl Fn(&str) -> bool) {
        let on_guard = |g: &Guard| on(g.var.as_str());
        if self.guarded_defs.values().flatten().any(on_guard) {
            let defs = Arc::make_mut(&mut self.guarded_defs);
            for guards in defs.values_mut() {
                guards.retain(|g| !on_guard(g));
            }
            defs.retain(|_, guards| !guards.is_empty());
        }
    }

    /// Drops guarded defs that rely on `name` being defined or that it guards.
    fn drop_guarded_defs_of(&mut self, name: Name) {
        self.drop_guard_for(name);
        self.drop_guards_on(name);
    }

    pub fn drop_guarded_def(&mut self, var: Name) {
        Arc::make_mut(&mut self.guarded_defs).remove(&var);
    }

    fn drop_guard_for(&mut self, var: Name) {
        if self.guarded_defs.contains_key(&var) {
            self.drop_guarded_def(var);
        }
    }

    /// Record that `var` is defined whenever `guard` holds.
    pub fn add_guarded_def(&mut self, var: Name, guard: Guard) {
        let guards = Arc::make_mut(&mut self.guarded_defs)
            .entry(var)
            .or_default();
        if !guards.contains(&guard) {
            guards.push(guard);
        }
    }

    pub fn has_guarded_def(&self, var: Name, guard: Guard) -> bool {
        self.guarded_defs
            .get(&var)
            .is_some_and(|guards| guards.contains(&guard))
    }

    /// For a branch of `pre` that holds a flag at a literal, records the variables it newly
    /// defines as guarded by that flag, when none of the `others` paths can give the flag that value.
    pub fn record_flag_guarded_defs(&mut self, pre: &FlowState, others: &[&FlowState]) {
        if self.diverges {
            return;
        }
        let defs: Vec<Name> = self
            .assigned_vars
            .iter()
            .filter(|v| !pre.assigned_vars.contains(*v))
            .copied()
            .collect();
        let mut flags: Vec<(Name, FlagValue)> = self
            .assigned_vars
            .iter()
            .filter_map(|v| Some((*v, self.vars.get(v)?)))
            .flat_map(|(v, ty)| FlagValue::values_of_type(ty).map(move |value| (v, value)))
            .collect();
        flags.sort_by(|a, b| a.0.as_ref().cmp(b.0.as_ref()));
        for def in defs {
            let guards: Vec<Guard> = flags
                .iter()
                .filter(|(flag, _)| *flag != def)
                .flat_map(|(flag, value)| {
                    [
                        (GuardKind::NotNull, true),
                        (GuardKind::Truthy, value.is_truthy()),
                        (GuardKind::Falsy, !value.is_truthy()),
                        (GuardKind::Identical(*value), true),
                    ]
                    .into_iter()
                    .filter(|(_, applies)| *applies)
                    .map(|(kind, _)| Guard {
                        var: *flag,
                        kind,
                        from_flag: true,
                    })
                })
                .filter(|g| {
                    others
                        .iter()
                        .all(|other| g.vacuous_in(other) || other.has_guarded_def(def, *g))
                })
                .collect();
            for guard in guards {
                self.add_guarded_def(def, guard);
            }
        }
    }

    /// Variables defined whenever `established` holds and still only possibly assigned.
    pub fn vars_guarded_by(&self, established: Guard) -> Vec<Name> {
        self.guarded_defs
            .iter()
            .filter(|(var, guards)| {
                **var != established.var
                    && self.possibly_assigned_vars.contains(*var)
                    && guards.iter().any(|g| g.implied_by(established))
            })
            .map(|(var, _)| *var)
            .collect()
    }

    /// Check if a variable is definitely in scope.
    pub fn var_is_defined(&self, name: &str) -> bool {
        self.var_is_defined_sym(Name::from(name.trim_start_matches('$')))
    }

    /// [`Self::var_is_defined`] for an already-interned name.
    pub fn var_is_defined_sym(&self, sym: Name) -> bool {
        self.assigned_vars.contains(&sym)
    }

    /// Check if a variable might be defined (but not certainly).
    pub fn var_possibly_defined(&self, name: &str) -> bool {
        self.var_possibly_defined_sym(Name::from(name.trim_start_matches('$')))
    }

    /// [`Self::var_possibly_defined`] for an already-interned name.
    pub fn var_possibly_defined_sym(&self, sym: Name) -> bool {
        self.assigned_vars.contains(&sym) || self.possibly_assigned_vars.contains(&sym)
    }

    /// Return the narrowed type for an instance-property access, if any.
    /// `obj_var` is the receiver variable name (e.g. `"this"`).
    pub fn get_prop_refined(&self, obj_var: &str, prop: &str) -> Option<&Type> {
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        self.prop_refined.get(&key).map(|t| t.as_ref())
    }

    /// Record a narrowed/refined type for an instance property.
    pub fn set_prop_refined(&mut self, obj_var: &str, prop: &str, ty: Type) {
        if !prop.starts_with('[') {
            self.drop_element_refinements(
                &format!("{}->{prop}", obj_var.trim_start_matches('$')),
                false,
            );
        }
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        Arc::make_mut(&mut self.prop_refined)
            .insert(key, mir_codebase::definitions::wrap_var_type(ty));
    }

    /// Discard any narrowed type for an instance property (call on write to
    /// invalidate stale refinements from a prior guard).
    pub fn clear_prop_refined(&mut self, obj_var: &str, prop: &str) {
        let chain = format!("{}->{prop}", obj_var.trim_start_matches('$'));
        self.drop_prop_guards(&chain);
        self.drop_element_refinements(&chain, false);
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        if self.prop_refined.contains_key(&key) {
            Arc::make_mut(&mut self.prop_refined).remove(&key);
        }
    }

    /// Discard refinements keyed on a chained receiver rooted at `obj.prop`
    /// (`"obj->prop"`, `"obj->prop->..."`), stale once `obj->prop` is reassigned.
    pub fn clear_prop_refined_chain(&mut self, obj_var: &str, prop: &str) {
        let chain = format!("{}->{prop}", obj_var.trim_start_matches('$'));
        self.drop_prop_guards(&chain);
        let stale = |obj: &Name| {
            obj.as_str()
                .strip_prefix(chain.as_str())
                .is_some_and(|rest| {
                    rest.is_empty() || rest.starts_with("->") || rest.starts_with('[')
                })
        };
        if self.prop_refined.keys().any(|(obj, _)| stale(obj)) {
            Arc::make_mut(&mut self.prop_refined).retain(|(obj, _), _| !stale(obj));
        }
    }

    /// Returns true if `obj_var`'s readonly property `prop` is definitely
    /// already initialized on every path reaching this point.
    pub fn is_readonly_initialized(&self, obj_var: &str, prop: &str) -> bool {
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        self.readonly_initialized.contains(&key)
    }

    /// Record that `obj_var`'s readonly property `prop` has now been
    /// assigned on this path.
    pub fn mark_readonly_initialized(&mut self, obj_var: &str, prop: &str) {
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        if !self.readonly_initialized.contains(&key) {
            Arc::make_mut(&mut self.readonly_initialized).insert(key);
        }
    }

    /// Record that `$this->prop` has been definitely assigned on this path
    /// (constructor definite-assignment tracking).
    pub fn mark_this_prop_assigned(&mut self, prop: &str) {
        let key = Name::from(prop);
        if !self.assigned_this_props.contains(&key) {
            Arc::make_mut(&mut self.assigned_this_props).insert(key);
        }
    }

    /// Mark that `$this` may have escaped to an unanalyzed call on this path
    /// (see `this_escaped_to_call`).
    pub fn mark_this_escaped_to_call(&mut self) {
        self.this_escaped_to_call = true;
    }

    /// Discard every narrowed property type recorded for one receiver (e.g.
    /// `"this"`, another object variable, or a static-fqcn key). Call this
    /// after a call we can't prove pure/mutation-free where `receiver` names
    /// the object: the callee's `$this` is that object, so it may reassign
    /// any of its own properties, making prior narrowing stale.
    pub fn invalidate_prop_refined_receiver(&mut self, receiver: &str) {
        let stripped = receiver.trim_start_matches('$');
        // Every call site that invalidates `$this`'s own narrowing this way
        // is, by construction, also a call/argument the analyzer can't see
        // into — exactly the signal `this_escaped_to_call` needs (see its
        // doc comment), so piggyback here instead of duplicating this check
        // at every one of those call sites.
        if stripped == "this" {
            self.mark_this_escaped_to_call();
        }
        let receiver = Name::from(stripped);
        self.drop_index_hop_receivers(stripped);
        self.forget_local_props(receiver);
        let under_receiver = |key: &str| {
            key.strip_prefix(stripped)
                .is_some_and(|rest| rest.starts_with("->"))
        };
        self.drop_guards_where(under_receiver);
        // A 2-hop chained receiver key (`chained_prop_receiver_key`) encodes
        // as `"{receiver}->{prop}"` — an entry keyed this way is also stale
        // once `receiver` itself may have been reassigned by an opaque call,
        // not just an entry keyed by `receiver` exactly.
        if self
            .prop_refined
            .keys()
            .any(|(obj, _)| *obj == receiver || under_receiver(obj.as_ref()))
        {
            Arc::make_mut(&mut self.prop_refined)
                .retain(|(obj, _), _| *obj != receiver && !under_receiver(obj.as_ref()));
        }
    }

    /// Like [`Self::invalidate_prop_refined_receiver`], for a callee known to change only
    /// `writes` on `receiver`: a property only appended to with `.=` widens to `string`, and
    /// one whose object alone changes keeps its own narrowing.
    pub fn invalidate_written_props(
        &mut self,
        receiver: &str,
        writes: &[(Arc<str>, mir_codebase::definitions::PropertyWrite)],
        kept_call: Option<&str>,
    ) {
        use mir_codebase::definitions::PropertyWrite;
        let receiver = receiver.trim_start_matches('$');
        if receiver == "this" {
            self.mark_this_escaped_to_call();
        }
        self.forget_local_props(Name::from(receiver));
        // A memoized call result (`$recv->m()`) may read any property, so it is stale too,
        // except for `kept_call`, the zero-arg call being made.
        let prefix = format!("{receiver}->");
        let stale_call = |call: &str| call.ends_with("()") && Some(call) != kept_call;
        let via_call = |key: &str| {
            key.strip_prefix(prefix.as_str())
                .is_some_and(|rest| rest.split("->").next().is_some_and(stale_call))
        };
        self.drop_guards_where(|var| via_call(var));
        if self
            .prop_refined
            .keys()
            .any(|(obj, prop)| (obj.as_ref() == receiver && stale_call(prop)) || via_call(obj))
        {
            Arc::make_mut(&mut self.prop_refined).retain(|(obj, prop), _| {
                !((obj.as_ref() == receiver && stale_call(prop)) || via_call(obj))
            });
        }
        for (prop, write) in writes {
            if *write == PropertyWrite::Inner {
                self.clear_prop_refined_chain(receiver, prop);
                continue;
            }
            let widened = self
                .get_prop_refined(receiver, prop)
                .filter(|_| *write == PropertyWrite::Append)
                .map(|t| {
                    let mut t = t.clone();
                    t.merge_with(&Type::string());
                    t
                });
            self.clear_prop_refined(receiver, prop);
            self.clear_prop_refined_chain(receiver, prop);
            if let Some(ty) = widened {
                self.set_prop_refined(receiver, prop, ty);
            }
        }
    }

    /// Like [`Self::invalidate_prop_refined_receiver`], but keeps what is
    /// narrowed on the memoized result of `receiver`'s own zero-arg call
    /// `call_key` (`method_call_key`): repeating that call is the point of
    /// memoization.
    pub fn invalidate_prop_refined_receiver_keeping_call(
        &mut self,
        receiver: &str,
        call_key: &str,
    ) {
        let receiver = receiver.trim_start_matches('$');
        let chain_prefix = format!("{receiver}->{call_key}");
        let kept: Vec<_> = self
            .prop_refined
            .iter()
            .filter(|((obj, prop), _)| {
                (obj.as_ref() == receiver && prop.as_ref() == call_key)
                    || obj.as_ref().starts_with(chain_prefix.as_str())
            })
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        self.invalidate_prop_refined_receiver(receiver);
        if !kept.is_empty() {
            Arc::make_mut(&mut self.prop_refined).extend(kept);
        }
    }

    /// Add `taint` to whatever the variable already carries.
    pub fn taint_var(&mut self, name: &str, taint: Taint) {
        self.revoke_exact_keys(Name::from(name.trim_start_matches('$')));
        self.add_var_taint(name, taint);
        self.copy_taint_to_refs(name);
    }

    /// [`Self::taint_var`] for a value stored under a key, which adds no key to the array.
    fn add_var_taint(&mut self, name: &str, taint: Taint) {
        let sym = Name::from(name.trim_start_matches('$'));
        if !taint.is_empty() {
            remove_entry(&mut self.class_taints, &sym);
        }
        if !taint.is_empty() {
            if let Some(keys) = Arc::make_mut(&mut self.tainted_keys).get_mut(&sym) {
                keys.rest |= taint;
                keys.rest_parts = keys.rest_parts.difference(taint.label_slots());
            }
        }
        add_taint(&mut self.tainted_vars, sym, taint);
        self.drop_param_parts(sym, taint);
        remove_entry(&mut self.param_wholes, &sym);
        self.clear_value_marks(sym);
    }

    /// [`Self::taint_var`], where `parts` of `taint`'s label slots arrive as
    /// (part of) an argument itself.
    pub fn taint_var_with_parts(&mut self, name: &str, taint: Taint, parts: Taint) {
        let computed = self
            .var_taint(name)
            .label_slots()
            .difference(self.param_parts(name));
        self.taint_var(name, taint);
        let parts = parts.intersection(taint.label_slots()).difference(computed);
        self.set_param_parts(name, self.param_parts(name) | parts);
    }

    /// The label slot standing for parameter `param` once proven an object,
    /// claimed the first time; `None` when no slot is left.
    pub fn object_guard_slot(&self, param: usize) -> Option<usize> {
        let mut slots = self.object_guard_slots.as_ref()?.lock().ok()?;
        if let Some((_, slot)) = slots.assigned.iter().find(|(p, _)| *p == param) {
            return Some(*slot);
        }
        if slots.free.is_empty() {
            return None;
        }
        let slot = slots.free.remove(0);
        slots.assigned.push((param, slot));
        Some(slot)
    }

    /// The label slot standing for the key names of parameter `param`'s array, claimed on first use.
    pub fn key_label_slot(&self, param: usize) -> Option<usize> {
        let mut slots = self.object_guard_slots.as_ref()?.lock().ok()?;
        if let Some((_, slot)) = slots.keys.iter().find(|(p, _)| *p == param) {
            return Some(*slot);
        }
        if slots.free.is_empty() {
            return None;
        }
        let slot = slots.free.remove(0);
        slots.keys.push((param, slot));
        Some(slot)
    }

    /// The label slot standing for `$param['key']`, claimed on first use.
    pub fn element_label_slot(&self, param: usize, key: Name) -> Option<usize> {
        let mut slots = self.object_guard_slots.as_ref()?.lock().ok()?;
        if let Some((_, _, slot)) = slots
            .elements
            .iter()
            .find(|(p, k, _)| *p == param && *k == key)
        {
            return Some(*slot);
        }
        // Out of slots, the key keeps the parameter's own label: sharing another key's slot would
        // let a guard on that key clear this one.
        let waiting = slots
            .reserved
            .iter()
            .filter(|(p, k)| !slots.elements.iter().any(|(ep, ek, _)| ep == p && ek == k))
            .count();
        let reserved = slots.reserved.contains(&(param, key));
        if slots.free.is_empty() || (!reserved && slots.free.len() <= waiting) {
            return None;
        }
        let slot = slots.free.remove(0);
        slots.elements.push((param, key, slot));
        Some(slot)
    }

    /// The label slot standing for `$param->prop`, claimed on first use; `None` when no slot is left.
    pub fn param_prop_slot(&self, param: usize, prop: Name) -> Option<usize> {
        let mut slots = self.object_guard_slots.as_ref()?.lock().ok()?;
        if let Some((_, _, slot)) = slots
            .props
            .iter()
            .find(|(p, name, _)| *p == param && *name == prop)
        {
            return Some(*slot);
        }
        if slots.free.is_empty() {
            return None;
        }
        let slot = slots.free.remove(0);
        slots.props.push((param, prop, slot));
        Some(slot)
    }

    /// `(param, prop, slot)` for every parameter property label slot claimed so far.
    pub fn param_prop_labels(&self) -> Vec<(usize, Name, usize)> {
        self.object_guard_slots
            .as_ref()
            .and_then(|slots| slots.lock().ok().map(|slots| slots.props.clone()))
            .unwrap_or_default()
    }

    /// `(param, key, slot)` for every element label slot claimed so far.
    pub fn element_labels(&self) -> Vec<(usize, Name, usize)> {
        self.object_guard_slots
            .as_ref()
            .and_then(|slots| slots.lock().ok().map(|slots| slots.elements.clone()))
            .unwrap_or_default()
    }

    /// `(param, slot)` for every key label slot claimed so far.
    pub fn key_labels(&self) -> Vec<(usize, usize)> {
        self.object_guard_slots
            .as_ref()
            .and_then(|slots| slots.lock().ok().map(|slots| slots.keys.clone()))
            .unwrap_or_default()
    }

    /// `(param, slot)` for every object guard slot claimed so far.
    pub fn object_guards(&self) -> Vec<(usize, usize)> {
        self.object_guard_slots
            .as_ref()
            .and_then(|slots| slots.lock().ok().map(|slots| slots.assigned.clone()))
            .unwrap_or_default()
    }

    /// Label slots the variable carries as (part of) an argument itself.
    /// Label slots of the parameters whose arguments this path proved aren't arrays.
    pub fn non_array_param_slots(&self) -> Taint {
        let mut slots = Taint::NONE;
        for (slot, name) in self.param_slots.iter().enumerate() {
            let ty = self.get_var(name.as_str());
            let typed_non_array = !ty.types.is_empty()
                && !ty.is_mixed()
                && !ty.types.iter().any(|a| a.is_array())
                && !self.written_after_declaration(name.as_str());
            if self.non_array_params & (1 << slot) != 0 || typed_non_array {
                slots |= Taint::param(slot);
            }
        }
        slots
    }

    pub fn param_parts(&self, name: &str) -> Taint {
        self.param_parts
            .get(&Name::from(name.trim_start_matches('$')))
            .copied()
            .unwrap_or_default()
    }

    /// Record which of the variable's label slots hold (part of) an argument itself.
    pub fn set_param_parts(&mut self, name: &str, parts: Taint) {
        let parts = parts.intersection(self.var_taint(name).label_slots());
        set_taint(
            &mut self.param_parts,
            Name::from(name.trim_start_matches('$')),
            parts,
        );
    }

    pub fn param_wholes(&self, name: &str) -> Taint {
        self.param_wholes
            .get(&Name::from(name.trim_start_matches('$')))
            .copied()
            .unwrap_or_default()
    }

    /// Record which arguments the variable holds whole, as it holds them.
    pub fn set_param_wholes(&mut self, name: &str, wholes: Taint) {
        let wholes = wholes.intersection(self.var_taint(name).label_slots());
        set_taint(
            &mut self.param_wholes,
            Name::from(name.trim_start_matches('$')),
            wholes,
        );
    }

    fn drop_param_parts(&mut self, sym: Name, taint: Taint) {
        let Some(&parts) = self.param_parts.get(&sym) else {
            return;
        };
        let parts = parts.difference(taint.label_slots());
        if parts.is_empty() {
            Arc::make_mut(&mut self.param_parts).remove(&sym);
        } else {
            set_taint(&mut self.param_parts, sym, parts);
        }
    }

    /// Rewrite the variable's taint and that of each of its keys, keeping what
    /// else is known about it.
    pub fn map_var_taint(&mut self, name: &str, mut f: impl FnMut(Taint) -> Taint) {
        let sym = Name::from(name.trim_start_matches('$'));
        if let Some(keys) = self.tainted_keys.contains_key(&sym).then(|| {
            Arc::make_mut(&mut self.tainted_keys)
                .get_mut(&sym)
                .expect("checked above")
        }) {
            keys.rest = f(keys.rest);
            keys.rest_parts = keys.rest_parts.intersection(keys.rest.label_slots());
            for (_, taint) in &mut keys.keys {
                *taint = f(*taint);
            }
        }
        let taint = f(self.var_taint(name));
        set_taint(&mut self.tainted_vars, sym, taint);
    }

    /// The class split of `$name`'s element taint, when it still accounts for all of it.
    pub fn class_taints(&self, name: &str) -> Option<ClassTaints> {
        if self.class_taints.is_empty() {
            return None;
        }
        let sym = Name::from(name.trim_start_matches('$'));
        let split = self.class_taints.get(&sym)?;
        let total = split.iter().fold(Taint::NONE, |acc, (_, t)| acc | *t);
        (total == self.var_taint(name)).then(|| split.clone())
    }

    /// Set the class split of `$name`'s taint, which becomes their union.
    pub fn set_class_taints(&mut self, name: &str, split: ClassTaints) {
        let split = dedupe_class_taints(&split);
        let sym = Name::from(name.trim_start_matches('$'));
        let total = split.iter().fold(Taint::NONE, |acc, (_, t)| acc | *t);
        self.map_var_taint(name, |taint| taint.intersection(total));
        set_taint(&mut self.tainted_vars, sym, total);
        Arc::make_mut(&mut self.class_taints).insert(sym, split);
    }

    /// Replace the variable's taint; `Taint::NONE` clears it.
    pub fn set_var_taint(&mut self, name: &str, taint: Taint) {
        self.set_own_var_taint(name, taint);
        self.copy_taint_to_refs(name);
    }

    /// [`Self::set_var_taint`] of the variable alone, not what it is bound to by reference.
    fn set_own_var_taint(&mut self, name: &str, taint: Taint) {
        let sym = Name::from(name.trim_start_matches('$'));
        remove_entry(&mut self.class_taints, &sym);
        remove_entry(&mut self.param_parts, &sym);
        remove_entry(&mut self.param_wholes, &sym);
        remove_entry(&mut self.tainted_keys, &sym);
        remove_entry(&mut self.key_names, &sym);
        self.revoke_exact_keys(sym);
        remove_entry(&mut self.taint_trails, &sym);
        self.unbind_closure(sym);
        self.clear_value_marks(sym);
        set_taint(&mut self.tainted_vars, sym, taint);
    }

    /// Record that the variable now holds data no object can be part of.
    pub fn mark_plain(&mut self, name: &str) {
        Arc::make_mut(&mut self.plain_vars).insert(Name::from(name.trim_start_matches('$')));
    }

    pub fn is_plain(&self, name: &str) -> bool {
        !self.plain_vars.is_empty()
            && self
                .plain_vars
                .contains(&Name::from(name.trim_start_matches('$')))
    }

    pub fn clear_value_marks(&mut self, sym: Name) {
        if self.plain_vars.contains(&sym) {
            Arc::make_mut(&mut self.plain_vars).remove(&sym);
        }
        if self.value_origins.contains_key(&sym) {
            Arc::make_mut(&mut self.value_origins).remove(&sym);
        }
        // A new value of the signed variable no longer matches its signature either.
        if self
            .signed_payloads
            .iter()
            .any(|(signature, payload)| *signature == sym || *payload == sym)
        {
            Arc::make_mut(&mut self.signed_payloads)
                .retain(|signature, payload| *signature != sym && *payload != sym);
        }
    }

    pub fn mark_signed_payload(&mut self, signature: &str, payload: &str) {
        Arc::make_mut(&mut self.signed_payloads).insert(
            Name::from(signature.trim_start_matches('$')),
            Name::from(payload.trim_start_matches('$')),
        );
    }

    /// The variable `signature` holds a keyed signature of.
    pub fn signed_payload(&self, signature: &str) -> Option<Name> {
        if self.signed_payloads.is_empty() {
            return None;
        }
        self.signed_payloads
            .get(&Name::from(signature.trim_start_matches('$')))
            .copied()
    }

    pub fn mark_value_origin(&mut self, name: &str, origin: ValueOrigin) {
        self.mark_value_origins(name, OriginSet::EMPTY.with(origin));
    }

    /// Add `origins` to those `name` already holds.
    pub fn mark_value_origins(&mut self, name: &str, origins: OriginSet) {
        if origins.is_empty() {
            return;
        }
        let entry = Arc::make_mut(&mut self.value_origins)
            .entry(Name::from(name.trim_start_matches('$')))
            .or_default();
        *entry = entry.union(origins);
    }

    pub fn forget_value_origin(&mut self, name: &str, origin: ValueOrigin) {
        if !self.has_value_origin(name, origin) {
            return;
        }
        let sym = Name::from(name.trim_start_matches('$'));
        let origins = Arc::make_mut(&mut self.value_origins);
        let rest = origins
            .get(&sym)
            .copied()
            .unwrap_or_default()
            .without(origin);
        if rest.is_empty() {
            origins.remove(&sym);
        } else {
            origins.insert(sym, rest);
        }
    }

    pub fn has_value_origin(&self, name: &str, origin: ValueOrigin) -> bool {
        self.value_origins(name).contains(origin)
    }

    pub fn value_origins(&self, name: &str) -> OriginSet {
        if self.value_origins.is_empty() {
            return OriginSet::EMPTY;
        }
        self.value_origins
            .get(&Name::from(name.trim_start_matches('$')))
            .copied()
            .unwrap_or_default()
    }

    fn unbind_closure(&mut self, sym: Name) {
        if self.closures.by_var.is_empty() {
            return;
        }
        let prop = format!("{sym}->");
        let element = format!("{sym}[");
        let held = |key: &Name| {
            *key == sym || key.as_str().starts_with(&prop) || key.as_str().starts_with(&element)
        };
        if self.closures.by_var.keys().any(held) {
            Arc::make_mut(&mut self.closures)
                .by_var
                .retain(|key, _| !held(key));
        }
    }

    /// Bind the closure held in `object->prop`, or drop what the property held.
    pub fn bind_prop_closure(
        &mut self,
        object: &str,
        prop: &str,
        closure: Option<Arc<ClosureSummary>>,
    ) {
        let key = prop_closure_key(object, prop);
        match closure {
            Some(closure) => {
                Arc::make_mut(&mut self.closures)
                    .by_var
                    .insert(key, closure);
            }
            None if self.closures.by_var.contains_key(&key) => {
                Arc::make_mut(&mut self.closures).by_var.remove(&key);
            }
            None => {}
        }
    }

    /// Remember the summary of the closure literal starting at `offset`.
    pub fn record_closure(&mut self, offset: u32, closure: ClosureSummary) {
        Arc::make_mut(&mut self.closures)
            .by_span
            .insert(offset, Arc::new(closure));
    }

    /// Bind `name` to a closure's summary.
    pub fn bind_closure(&mut self, name: &str, closure: Arc<ClosureSummary>) {
        Arc::make_mut(&mut self.closures)
            .by_var
            .insert(Name::from(name.trim_start_matches('$')), closure);
    }

    /// Replace an array variable's taint with known per-key taint.
    pub fn set_key_taints(&mut self, name: &str, keys: KeyTaint) {
        self.set_own_key_taints(name, keys);
        self.copy_taint_to_refs(name);
    }

    /// [`Self::set_key_taints`] of the variable alone, not what it is bound to by reference.
    fn set_own_key_taints(&mut self, name: &str, keys: KeyTaint) {
        let sym = Name::from(name.trim_start_matches('$'));
        remove_entry(&mut self.class_taints, &sym);
        remove_entry(&mut self.param_parts, &sym);
        remove_entry(&mut self.param_wholes, &sym);
        remove_entry(&mut self.key_names, &sym);
        self.revoke_exact_keys(sym);
        self.clear_value_marks(sym);
        set_taint(&mut self.tainted_vars, sym, keys.whole());
        // Without an entry, a superglobal read counts as tainted again.
        if keys.whole().is_empty() && !crate::taint::is_superglobal(sym.as_str()) {
            remove_entry(&mut self.tainted_keys, &sym);
        } else {
            Arc::make_mut(&mut self.tainted_keys).insert(sym, keys);
        }
    }

    pub fn key_taints(&self, name: &str) -> Option<&KeyTaint> {
        if self.tainted_keys.is_empty() {
            return None;
        }
        self.tainted_keys
            .get(&Name::from(name.trim_start_matches('$')))
    }

    /// Record a write of `taint` to `$name[key]`; `None` is an append or a
    /// dynamic key. `replace` overwrites the key's old taint.
    pub fn write_key_taint(&mut self, name: &str, key: Option<Name>, taint: Taint, replace: bool) {
        let sym = Name::from(name.trim_start_matches('$'));
        let Some(key) = key else {
            self.add_var_taint(name, taint);
            self.copy_taint_to_refs(name);
            return;
        };
        self.seed_superglobal_keys(name);
        let whole = self.tainted_vars.get(&sym).copied().unwrap_or_default();
        if !self.tainted_keys.contains_key(&sym) && whole.is_empty() && taint.is_empty() {
            return;
        }
        let held = if replace {
            Taint::NONE
        } else {
            self.key_taint(name, key)
        };
        let rest_parts = self.param_parts.get(&sym).copied().unwrap_or_default();
        let keys = Arc::make_mut(&mut self.tainted_keys)
            .entry(sym)
            .or_insert_with(|| KeyTaint {
                rest: whole,
                keys: Vec::new(),
                spread: self.param_wholes.get(&sym).copied().unwrap_or_default(),
                rest_parts,
            });
        let added = taint;
        let taint = if replace { taint } else { held | taint };
        keys.set(key, taint);
        keys.spread = keys.spread.difference(added.label_slots());
        let whole = keys.whole();
        set_taint(&mut self.tainted_vars, sym, whole);
        self.drop_param_parts(sym, added);
        remove_entry(&mut self.param_wholes, &sym);
        self.clear_value_marks(sym);
        self.copy_taint_to_refs(name);
    }

    /// `$name |= $other` for an array of unknown keys holding `taint`: every key `$name` hasn't
    /// written may now hold it, the keys it wrote keep their values.
    pub fn add_key_rest_taint(&mut self, name: &str, taint: Taint) {
        if taint.is_empty() {
            return;
        }
        let sym = Name::from(name.trim_start_matches('$'));
        if !self.tainted_keys.contains_key(&sym) {
            let whole = self.tainted_vars.get(&sym).copied().unwrap_or_default();
            let spread = self.param_wholes.get(&sym).copied().unwrap_or_default();
            let rest_parts = self.param_parts.get(&sym).copied().unwrap_or_default();
            Arc::make_mut(&mut self.tainted_keys).insert(
                sym,
                KeyTaint {
                    rest: whole,
                    keys: Vec::new(),
                    spread,
                    rest_parts,
                },
            );
        }
        self.add_var_taint(name, taint);
        self.copy_taint_to_refs(name);
    }

    /// Record that `$name` was written under a key carrying `taint`.
    pub fn taint_key_names(&mut self, name: &str, taint: Taint) {
        add_taint(
            &mut self.key_names,
            Name::from(name.trim_start_matches('$')),
            taint,
        );
    }

    /// `$name` holds an array whose key names are exactly those `key_names` records.
    pub fn mark_exact_keys(&mut self, name: &str) {
        let sym = Name::from(name.trim_start_matches('$'));
        if !self.key_tracking.aliased.contains(&sym) && !self.key_tracking.exact.contains(&sym) {
            Arc::make_mut(&mut self.key_tracking).exact.insert(sym);
        }
    }

    pub fn has_exact_keys(&self, name: &str) -> bool {
        !self.key_tracking.exact.is_empty()
            && self
                .key_tracking
                .exact
                .contains(&Name::from(name.trim_start_matches('$')))
    }

    fn revoke_exact_keys(&mut self, sym: Name) {
        if self.key_tracking.exact.contains(&sym) {
            Arc::make_mut(&mut self.key_tracking).exact.remove(&sym);
        }
    }

    /// `$name` is shared through a reference, so writes elsewhere can add keys to it.
    pub fn alias_var(&mut self, name: &str) {
        let sym = Name::from(name.trim_start_matches('$'));
        if !self.key_tracking.aliased.contains(&sym) || self.key_tracking.exact.contains(&sym) {
            let tracking = Arc::make_mut(&mut self.key_tracking);
            tracking.exact.remove(&sym);
            tracking.aliased.insert(sym);
        }
    }

    /// Taint of the key names of `$name`.
    pub fn key_names_taint(&self, name: &str) -> Taint {
        if self.key_names.is_empty() {
            return Taint::default();
        }
        self.key_names
            .get(&Name::from(name.trim_start_matches('$')))
            .copied()
            .unwrap_or_default()
    }

    /// The key names of `$name` carry exactly `taint`.
    pub fn set_key_names(&mut self, name: &str, taint: Taint) {
        let sym = Name::from(name.trim_start_matches('$'));
        remove_entry(&mut self.key_names, &sym);
        self.taint_key_names(name, taint);
    }

    /// Taint of the key names of the arrays `$name`'s elements hold, kept as `name[]`.
    pub fn element_key_names_taint(&self, name: &str) -> Taint {
        self.key_names_taint(&element_keys_name(name))
    }

    pub fn taint_element_key_names(&mut self, name: &str, taint: Taint) {
        self.taint_key_names(&element_keys_name(name), taint);
    }

    pub fn set_element_key_names(&mut self, name: &str, taint: Taint) {
        self.set_key_names(&element_keys_name(name), taint);
    }

    /// `$to` holds a copy of `$from`'s keys.
    pub fn copy_key_names(&mut self, from: &str, to: &str) {
        self.set_element_key_names(to, self.element_key_names_taint(from));
        let taint = self.key_names_taint(from);
        remove_entry(&mut self.key_names, &Name::from(to.trim_start_matches('$')));
        self.taint_key_names(to, taint);
    }

    /// Taint of `$name[key]`; a parameter's own label stands for its element under `key`.
    pub fn key_taint(&self, name: &str, key: Name) -> Taint {
        let taint = match self.key_taints(name) {
            Some(keys) => keys.get(key),
            None => self.var_taint(name),
        };
        crate::taint::param_element_labels(name, key, taint, self)
    }

    pub(crate) fn apply_taint_guard(
        &mut self,
        guarded: crate::taint_guard::Guarded<'_>,
        safe: Taint,
        db: &dyn crate::db::MirDatabase,
        file: &str,
    ) {
        match guarded {
            crate::taint_guard::Guarded::Var(var) => {
                let taint = self.var_taint(var).without(safe);
                self.set_var_taint(var, taint);
            }
            crate::taint_guard::Guarded::Element { var, key } => {
                self.guard_element_taint(var, key, safe)
            }
            crate::taint_guard::Guarded::CliServerArray => {
                self.set_key_taints("_SERVER", KeyTaint::default())
            }
            crate::taint_guard::Guarded::Prop(access) => {
                let php_ast::owned::ExprKind::PropertyAccess(pa) = &access.kind else {
                    return;
                };
                let (php_ast::owned::ExprKind::Variable(obj), Some(prop)) = (
                    &pa.object.kind,
                    crate::expr::helpers::extract_string_from_expr(&pa.property),
                ) else {
                    return;
                };
                let taint = crate::taint::expr_taint(access, self, db, file).without(safe);
                self.set_local_prop_taint(obj, &prop, taint);
            }
        }
    }

    /// A superglobal read is tainted until a key says otherwise.
    fn seed_superglobal_keys(&mut self, name: &str) {
        if crate::taint::is_superglobal(name.trim_start_matches('$'))
            && self.key_taints(name).is_none()
        {
            self.set_key_taints(
                name,
                KeyTaint {
                    rest: Taint::ALL,
                    ..KeyTaint::default()
                },
            );
        }
    }

    /// `$name[key]` passed a validation guard that makes it safe for `safe`.
    pub fn guard_element_taint(&mut self, name: &str, key: Name, safe: Taint) {
        self.seed_superglobal_keys(name);
        // Safe for every kind, the element needs no label slot of its own to stay clean.
        let remaining = if Taint::ALL.without(safe).is_empty() {
            Taint::NONE
        } else {
            self.key_taint(name, key).without(safe)
        };
        self.write_key_taint(name, Some(key), remaining, true);
    }

    /// [`Self::key_taint`] without relabeling a parameter's element, so no label slot is claimed.
    pub fn raw_key_taint(&self, name: &str, key: Name) -> Taint {
        match self.key_taints(name) {
            Some(keys) => keys.get(key),
            None => self.var_taint(name),
        }
    }

    pub fn var_taint(&self, name: &str) -> Taint {
        // Most scopes hold no taint; skip interning the name for them.
        if self.tainted_vars.is_empty() {
            return Taint::default();
        }
        let sym = Name::from(name.trim_start_matches('$'));
        self.tainted_vars.get(&sym).copied().unwrap_or_default()
    }

    pub fn taint_prop(&mut self, obj_var: &str, prop: &str, taint: Taint) {
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        self.forget_local_prop_keys(key.0, Some(key.1));
        self.forget_prop_keys(key.0, Some(key.1));
        add_taint(&mut self.tainted_props, key, taint);
    }

    pub fn set_prop_taint(&mut self, obj_var: &str, prop: &str, taint: Taint) {
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        self.forget_local_prop_keys(key.0, Some(key.1));
        self.forget_prop_keys(key.0, Some(key.1));
        set_taint(&mut self.tainted_props, key, taint);
    }

    /// Record a write of `taint` to `$obj->prop[key]`; `replace` overwrites the element.
    pub fn write_prop_key_taint(
        &mut self,
        obj_var: &str,
        prop: &str,
        key: Name,
        taint: Taint,
        replace: bool,
    ) {
        let (obj, prop) = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        add_taint(&mut self.tainted_props, (obj, prop), taint);
        let element = (obj, prop, key);
        let held = self.local_prop_keys.get(&element).copied();
        let written = if replace {
            Some(taint)
        } else {
            held.map(|held| held | taint)
        };
        if let Some(written) = written.filter(|w| held != Some(*w)) {
            Arc::make_mut(&mut self.local_prop_keys).insert(element, written);
        }
        if self.prop_keys.contains_key(&(obj, prop)) {
            if let Some(keys) = Arc::make_mut(&mut self.prop_keys).get_mut(&(obj, prop)) {
                let stored = if replace {
                    taint
                } else {
                    keys.get(key) | taint
                };
                keys.set(key, stored);
            }
        }
    }

    /// Taint of `$obj->prop[key]` when it was written on this path.
    pub fn local_prop_key_taint(&self, obj_var: &str, prop: &str, key: Name) -> Option<Taint> {
        if self.local_prop_keys.is_empty() {
            return None;
        }
        self.local_prop_keys
            .get(&(
                Name::from(obj_var.trim_start_matches('$')),
                Name::from(prop),
                key,
            ))
            .copied()
    }

    fn forget_local_prop_keys(&mut self, obj: Name, prop: Option<Name>) {
        let stale =
            |(o, p, _): &(Name, Name, Name)| *o == obj && prop.is_none_or(|prop| *p == prop);
        if self.local_prop_keys.keys().any(stale) {
            Arc::make_mut(&mut self.local_prop_keys).retain(|element, _| !stale(element));
        }
    }

    fn forget_prop_keys(&mut self, obj: Name, prop: Option<Name>) {
        let stale = |(o, p): &(Name, Name)| *o == obj && prop.is_none_or(|prop| *p == prop);
        if self.prop_keys.keys().any(stale) {
            Arc::make_mut(&mut self.prop_keys).retain(|key, _| !stale(key));
        }
    }

    /// Record that `prop` of `obj_var` holds an array with per-key taint `keys`.
    pub fn set_prop_keys(&mut self, obj_var: &str, prop: &str, keys: KeyTaint) {
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        Arc::make_mut(&mut self.prop_keys).insert(key, keys);
    }

    /// Per-key taint of the array `prop` of `obj_var` holds, when known.
    pub fn prop_keys(&self, obj_var: &str, prop: &str) -> Option<&KeyTaint> {
        if self.prop_keys.is_empty() {
            return None;
        }
        self.prop_keys.get(&(
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        ))
    }

    /// Taint of `$obj->prop[key]` when written on this path or known per key; while summarizing,
    /// a spread label stands for the element under `key`.
    pub fn prop_key_taint(&self, obj_var: &str, prop: &str, key: Name) -> Option<Taint> {
        if let Some(written) = self.local_prop_key_taint(obj_var, prop, key) {
            return Some(written);
        }
        let keys = self.prop_keys(obj_var, prop)?;
        let taint = keys.get(key);
        if !self.summarizing_taint {
            return Some(taint);
        }
        let spread = keys.spread.intersection(taint.label_slots());
        Some(
            (0..crate::taint::MAX_TRACKED_PARAMS)
                .filter(|slot| spread.intersects(Taint::param(*slot)))
                .fold(taint, |out, slot| {
                    match self.element_label_slot(slot, key) {
                        Some(element) => {
                            out.without_label(slot) | Taint::label(element, out.param_kinds(slot))
                        }
                        None => out,
                    }
                }),
        )
    }

    /// Forget the property taint of the object `obj_var` held.
    /// Forget what the object held in `$obj->prop` had in its own properties.
    pub fn clear_nested_prop_taints(&mut self, obj_var: &str, prop: &str) {
        let obj = Name::from(obj_var.trim_start_matches('$'));
        let prefix = format!("{prop}->");
        if self
            .tainted_props
            .keys()
            .any(|(o, k)| *o == obj && k.as_str().starts_with(&prefix))
        {
            Arc::make_mut(&mut self.tainted_props)
                .retain(|(o, k), _| *o != obj || !k.as_str().starts_with(&prefix));
        }
    }

    pub fn clear_prop_taints(&mut self, obj_var: &str) {
        let obj = Name::from(obj_var.trim_start_matches('$'));
        self.forget_local_props(obj);
        self.forget_prop_keys(obj, None);
        if self.tainted_props.keys().any(|(o, _)| *o == obj) {
            Arc::make_mut(&mut self.tainted_props).retain(|(o, _), _| *o != obj);
        }
        leave_group(&mut self.object_aliases, obj);
    }

    /// `$a = &$b`: `$a` leaves its old reference group and joins `$b`'s.
    pub fn bind_ref(&mut self, a: &str, b: &str) {
        let (a, b) = (
            Name::from(a.trim_start_matches('$')),
            Name::from(b.trim_start_matches('$')),
        );
        leave_group(&mut self.var_refs, a);
        if a == b {
            return;
        }
        let root = self.var_refs.get(&b).copied().unwrap_or(b);
        let refs = Arc::make_mut(&mut self.var_refs);
        refs.insert(a, root);
        refs.insert(b, root);
    }

    /// `$name` is rebound, so it no longer shares a value with its reference group.
    pub fn unbind_ref(&mut self, name: &str) {
        let sym = Name::from(name.trim_start_matches('$'));
        leave_group(&mut self.var_refs, sym);
        remove_entry(&mut self.element_refs, &sym);
    }

    /// Give every variable bound by reference to `$name` its current taint.
    pub fn copy_taint_to_refs(&mut self, name: &str) {
        let sym = Name::from(name.trim_start_matches('$'));
        let root = self.var_refs.get(&sym).copied();
        let element = self.element_refs.get(&sym).copied();
        let prop = self.ref_aliases.get(&sym).copied();
        if root.is_none() && element.is_none() && prop.is_none() {
            return;
        }
        let taint = self.var_taint(name);
        if let Some(root) = root {
            let peers: Vec<Name> = self
                .var_refs
                .iter()
                .filter(|(var, group)| **group == root && **var != sym)
                .map(|(var, _)| *var)
                .collect();
            let keys = self.tainted_keys.get(&sym).cloned();
            let trail = self.taint_trails.get(&sym).cloned();
            for peer in peers {
                match &keys {
                    Some(keys) => self.set_own_key_taints(peer.as_str(), keys.clone()),
                    None => self.set_own_var_taint(peer.as_str(), taint),
                }
                if let Some(trail) = &trail {
                    Arc::make_mut(&mut self.taint_trails).insert(peer, trail.clone());
                }
            }
        }
        // A property alias may have been rebound on another path, so it only gains taint.
        if let Some((object, prop)) = prop.filter(|_| !taint.is_empty()) {
            self.taint_prop(object.as_str(), prop.as_str(), taint);
        }
        if let Some((array, key)) = element {
            self.write_key_taint(array.as_str(), key, taint, key.is_some());
        }
    }

    /// `$var = &$array[key]`: writes to `$var` reach that element, any element for `None`.
    pub fn bind_element_ref(&mut self, var: &str, array: &str, key: Option<Name>) {
        let var = Name::from(var.trim_start_matches('$'));
        let mut at = Name::from(array.trim_start_matches('$'));
        // No chain of element references may lead back to `var`.
        for _ in 0..8 {
            if at == var {
                return;
            }
            match self.element_refs.get(&at) {
                Some((next, _)) => at = *next,
                None => break,
            }
        }
        if self.element_refs.contains_key(&at) {
            return;
        }
        Arc::make_mut(&mut self.element_refs)
            .insert(var, (Name::from(array.trim_start_matches('$')), key));
    }

    /// The array element `$name` is bound to by reference.
    pub fn element_ref(&self, name: &str) -> Option<(Name, Option<Name>)> {
        if self.element_refs.is_empty() {
            return None;
        }
        self.element_refs
            .get(&Name::from(name.trim_start_matches('$')))
            .copied()
    }

    /// Record that `a` and `b` may hold the same object.
    pub fn alias_objects(&mut self, a: &str, b: &str) {
        let (a, b) = (
            Name::from(a.trim_start_matches('$')),
            Name::from(b.trim_start_matches('$')),
        );
        if a == b {
            return;
        }
        let root = self.object_aliases.get(&b).copied().unwrap_or(b);
        let aliases = Arc::make_mut(&mut self.object_aliases);
        aliases.insert(a, root);
        aliases.insert(b, root);
    }

    /// Set `prop` of `obj_var`, which any variable aliasing it may now hold too.
    pub fn set_prop_taint_through_aliases(&mut self, obj_var: &str, prop: &str, taint: Taint) {
        self.set_prop_taint(obj_var, prop, taint);
        let Some(root) = self
            .object_aliases
            .get(&Name::from(obj_var.trim_start_matches('$')))
            .copied()
        else {
            return;
        };
        if taint.is_empty() {
            return;
        }
        let others: Vec<Name> = self
            .object_aliases
            .iter()
            .filter(|(var, group)| {
                **group == root && var.as_str() != obj_var.trim_start_matches('$')
            })
            .map(|(var, _)| *var)
            .collect();
        for other in others {
            self.taint_prop(other.as_str(), prop, taint);
        }
    }

    /// Make `to` hold the property taints `from` holds, as after `$to = $from` or `clone`.
    pub fn inherit_prop_taints(&mut self, from: &str, to: &str) {
        let (from, to) = (
            Name::from(from.trim_start_matches('$')),
            Name::from(to.trim_start_matches('$')),
        );
        if from == to {
            return;
        }
        let inherited: Vec<_> = self
            .tainted_props
            .iter()
            .filter(|((o, _), _)| *o == from)
            .map(|((_, prop), taint)| (*prop, *taint))
            .collect();
        self.clear_prop_taints(to.as_str());
        for (prop, taint) in inherited {
            self.set_prop_taint(to.as_str(), prop.as_str(), taint);
        }
    }

    /// Record that `prop` of `obj_var` holds exactly `taint` on this path.
    pub fn set_local_prop_taint(&mut self, obj_var: &str, prop: &str, taint: Taint) {
        self.set_prop_taint(obj_var, prop, taint);
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        if !self.local_props.contains(&key) {
            Arc::make_mut(&mut self.local_props).insert(key);
        }
    }

    pub fn is_local_prop(&self, obj_var: &str, prop: &str) -> bool {
        !self.local_props.is_empty()
            && self.local_props.contains(&(
                Name::from(obj_var.trim_start_matches('$')),
                Name::from(prop),
            ))
    }

    fn forget_local_props(&mut self, obj: Name) {
        if self.local_props.iter().any(|(o, _)| *o == obj) {
            Arc::make_mut(&mut self.local_props).retain(|(o, _)| *o != obj);
        }
        self.forget_local_prop_keys(obj, None);
    }

    pub fn prop_taint(&self, obj_var: &str, prop: &str) -> Taint {
        if self.tainted_props.is_empty() {
            return Taint::default();
        }
        let key = (
            Name::from(obj_var.trim_start_matches('$')),
            Name::from(prop),
        );
        self.tainted_props.get(&key).copied().unwrap_or_default()
    }

    pub fn taint_static_prop(&mut self, fqcn: &str, prop: &str, taint: Taint) {
        add_taint(
            &mut self.tainted_static_props,
            (Name::from(fqcn), Name::from(prop)),
            taint,
        );
    }

    pub fn set_static_prop_taint(&mut self, fqcn: &str, prop: &str, taint: Taint) {
        set_taint(
            &mut self.tainted_static_props,
            (Name::from(fqcn), Name::from(prop)),
            taint,
        );
    }

    /// Remember that every path so far wrote static property `fqcn::$prop` in this body.
    pub fn mark_static_prop_written(&mut self, fqcn: &str, prop: &str) {
        // No variable name contains `::`, so the key can't clash with an object's property.
        let key = (Name::from(format!("{fqcn}::").as_str()), Name::from(prop));
        if !self.local_props.contains(&key) {
            Arc::make_mut(&mut self.local_props).insert(key);
        }
    }

    pub fn static_prop_written(&self, fqcn: &str, prop: &str) -> bool {
        !self.local_props.is_empty()
            && self
                .local_props
                .contains(&(Name::from(format!("{fqcn}::").as_str()), Name::from(prop)))
    }

    pub fn static_prop_taint(&self, fqcn: &str, prop: &str) -> Taint {
        if self.tainted_static_props.is_empty() {
            return Taint::default();
        }
        let key = (Name::from(fqcn), Name::from(prop));
        self.tainted_static_props
            .get(&key)
            .copied()
            .unwrap_or_default()
    }

    /// Record `var_name` as ref-aliased to `recv_name`'s `prop` property
    /// (`$var_name =& $recv_name->prop;`).
    pub fn set_ref_alias(&mut self, var_name: &str, recv_name: &str, prop: &str) {
        let var = Name::from(var_name.trim_start_matches('$'));
        let recv = Name::from(recv_name.trim_start_matches('$'));
        self.ref_aliases.insert(var, (recv, Name::from(prop)));
    }

    /// Returns `(receiver_var, prop_name)` if `var_name` is ref-aliased to a
    /// property in this scope.
    pub fn get_ref_alias(&self, var_name: &str) -> Option<(Name, Name)> {
        let var = Name::from(var_name.trim_start_matches('$'));
        self.ref_aliases.get(&var).copied()
    }

    /// Record `var_name` as directly holding a fresh `clone $expr` result.
    pub fn mark_cloned_local(&mut self, var_name: &str) {
        let var = Name::from(var_name.trim_start_matches('$'));
        self.cloned_local_vars.insert(var);
    }

    /// Returns true if `var_name` is known to directly hold a fresh, unaliased
    /// `clone $expr` result in this scope.
    pub fn is_cloned_local(&self, var_name: &str) -> bool {
        let var = Name::from(var_name.trim_start_matches('$'));
        self.cloned_local_vars.contains(&var)
    }

    /// Clear a previously-recorded clone marker — used when the variable is
    /// overwritten with a value that isn't itself a fresh clone.
    pub fn clear_cloned_local(&mut self, var_name: &str) {
        let var = Name::from(var_name.trim_start_matches('$'));
        self.cloned_local_vars.remove(&var);
    }

    /// Record the location of the first assignment to a variable (first-write-wins)
    /// and update the dead-write tracking for this variable.
    pub fn record_var_location(
        &mut self,
        name: &str,
        line: u32,
        col_start: u16,
        line_end: u32,
        col_end: u16,
    ) {
        let sym = Name::from(name.trim_start_matches('$'));
        std::sync::Arc::make_mut(&mut self.var_locations)
            .entry(sym)
            .or_insert((line, col_start, line_end, col_end));
        self.record_write(name, line, col_start, line_end, col_end);
    }

    /// Record a write to a variable for dead-write tracking.
    ///
    /// If the variable had an unread write since the last read, that previous
    /// write is collected as a dead write. The new write location becomes the
    /// current pending write.
    ///
    /// Call this alongside `record_var_location` at every PHP-level assignment
    /// (but NOT for type-narrowing `set_var` calls in the narrowing engine).
    pub fn record_write(
        &mut self,
        name: &str,
        line: u32,
        col_start: u16,
        line_end: u32,
        col_end: u16,
    ) {
        let sym = Name::from(name.trim_start_matches('$'));
        if let Some(old_locs) = std::sync::Arc::make_mut(&mut self.last_write_locs).remove(&sym) {
            // Previous write(s) overwritten without being read → dead writes.
            for old_loc in old_locs {
                std::sync::Arc::make_mut(&mut self.dead_writes)
                    .insert((sym, old_loc.0, old_loc.1, old_loc.2, old_loc.3));
            }
        }
        std::sync::Arc::make_mut(&mut self.last_write_locs).insert(
            sym,
            smallvec::smallvec![(line, col_start, line_end, col_end)],
        );
    }

    /// Every write but its declaration on some path to here, `None` for an undeclared variable.
    pub fn writes_after_declaration(&self, sym: Name) -> Option<Vec<WriteLoc>> {
        let &declared = self.var_locations.get(&sym)?;
        let mut locs: Vec<WriteLoc> = self
            .last_write_locs
            .get(&sym)
            .into_iter()
            .flatten()
            .copied()
            .chain(
                self.consumed_write_locs
                    .iter()
                    .filter(|(var, _)| *var == sym)
                    .map(|(_, loc)| *loc),
            )
            .chain(
                self.dead_writes
                    .iter()
                    .filter(|(var, ..)| *var == sym)
                    .map(|(_, l, c, le, ce)| (*l, *c, *le, *ce)),
            )
            .filter(|loc| *loc != declared)
            .collect();
        locs.sort_unstable();
        locs.dedup();
        Some(locs)
    }

    /// Whether anything but its declaration wrote the variable on some path to here.
    pub fn written_after_declaration(&self, name: &str) -> bool {
        let sym = Name::from(name.trim_start_matches('$'));
        let Some(&declared) = self.var_locations.get(&sym) else {
            return true;
        };
        self.last_write_locs
            .get(&sym)
            .is_some_and(|locs| locs.iter().any(|loc| *loc != declared))
            || self
                .consumed_write_locs
                .iter()
                .any(|(var, loc)| *var == sym && *loc != declared)
            || self
                .dead_writes
                .iter()
                .any(|(var, l, c, le, ce)| *var == sym && (*l, *c, *le, *ce) != declared)
    }

    /// Mark a variable as consumed by an r-value read.
    ///
    /// This clears the pending write entry so the write is no longer considered
    /// dead. Call this whenever a variable is used as an expression value.
    pub fn mark_consumed(&mut self, name: &str) {
        self.mark_consumed_sym(Name::from(name.trim_start_matches('$')));
    }

    /// [`Self::mark_consumed`] for an already-interned name.
    pub fn mark_consumed_sym(&mut self, sym: Name) {
        if !self.last_write_locs.contains_key(&sym) {
            return;
        }
        if let Some(locs) = std::sync::Arc::make_mut(&mut self.last_write_locs).remove(&sym) {
            // Consumption is permanent across branch merges: see
            // `consumed_write_locs`.
            for loc in locs {
                std::sync::Arc::make_mut(&mut self.consumed_write_locs).insert((sym, loc));
            }
        }
    }

    /// Propagate reads observed in a branch-scoped context (ternary arm,
    /// match arm, closure body) back into this context: variables read there
    /// count as read here, and write locations they consumed stay consumed.
    pub fn absorb_branch_reads(&mut self, branch: &FlowState) {
        union_into(&mut self.read_vars, &branch.read_vars);
        union_into(&mut self.consumed_write_locs, &branch.consumed_write_locs);
        let consumed = &self.consumed_write_locs;
        let any_consumed = self
            .last_write_locs
            .iter()
            .any(|(name, locs)| locs.iter().any(|loc| consumed.contains(&(*name, *loc))));
        if !any_consumed {
            return;
        }
        std::sync::Arc::make_mut(&mut self.last_write_locs).retain(|name, locs| {
            locs.retain(|loc| !consumed.contains(&(*name, *loc)));
            !locs.is_empty()
        });
    }

    /// Defines the variables an included file's top-level code leaves behind. One assigned on
    /// only some paths there keeps the value it had here as an alternative.
    pub(crate) fn import_included_vars(&mut self, vars: Vec<crate::db::IncludedVar>) {
        for var in vars {
            let name = var.name.as_str();
            let was_defined = self.var_is_defined_sym(var.name);
            let (mut ty, mut taint) = (var.ty, var.taint);
            if !var.definite && self.var_possibly_defined_sym(var.name) {
                ty.merge_with(&self.get_var_sym(var.name));
                taint |= self.var_taint(name);
            }
            self.set_var(name, ty);
            if !var.definite && !was_defined {
                Arc::make_mut(&mut self.assigned_vars).remove(&var.name);
                Arc::make_mut(&mut self.possibly_assigned_vars).insert(var.name);
            }
            self.set_var_taint(name, taint);
        }
    }

    /// Remove a variable from the context (after `unset`).
    pub fn unset_var(&mut self, name: &str) {
        let sym = Name::from(name.trim_start_matches('$'));
        Arc::make_mut(&mut self.vars).remove(&sym);
        Arc::make_mut(&mut self.assigned_vars).remove(&sym);
        Arc::make_mut(&mut self.possibly_assigned_vars).remove(&sym);
        self.drop_guarded_defs_of(sym);
        self.clear_prop_taints(name);
        leave_group(&mut self.var_refs, sym);
        remove_entry(&mut self.element_refs, &sym);
    }

    /// Clone this context to analyze a conditional branch (`if`, `elseif`,
    /// `else`, `case`, ternary arm, …). The returned context can be mutated
    /// independently and later reconciled via [`Self::merge_branches`].
    pub fn branch(&self) -> FlowState {
        crate::metrics::record_flow_branch(
            self.read_vars.len(),
            self.var_locations.len(),
            self.last_write_locs.len(),
        );
        self.clone()
    }

    /// Merge two branch contexts at a join point (e.g. end of if/else).
    ///
    /// - vars present in both: merged union of types
    /// - vars present in only one branch: marked `possibly_undefined`
    /// - pre-existing vars from before the branch: preserved
    pub fn merge_branches(
        pre: &FlowState,
        if_ctx: FlowState,
        else_ctx: Option<FlowState>,
    ) -> FlowState {
        let else_ctx = else_ctx.unwrap_or_else(|| pre.clone());

        // A dynamic variable definition seen on any incoming path is sticky: it
        // must survive every merge so later undefined-variable checks stay
        // suppressed (see `FlowState::has_dynamic_var_def`).
        let dynamic_var_def =
            pre.has_dynamic_var_def || if_ctx.has_dynamic_var_def || else_ctx.has_dynamic_var_def;
        let dynamic_var_read = pre.has_dynamic_var_read
            || if_ctx.has_dynamic_var_read
            || else_ctx.has_dynamic_var_read;
        let dynamic_tainted_var_def = pre.has_dynamic_tainted_var_def
            || if_ctx.has_dynamic_tainted_var_def
            || else_ctx.has_dynamic_tainted_var_def;
        // `this_escaped_to_call` is sticky the same way: once `$this` may
        // have reached an unanalyzed call on any path, the constructor
        // definite-assignment check must abstain on every path afterward.
        let this_escaped = pre.this_escaped_to_call
            || if_ctx.this_escaped_to_call
            || else_ctx.this_escaped_to_call;

        // If the then-branch always diverges, the code after the if runs only
        // in the else-branch — use that as the result directly.
        if if_ctx.diverges && !else_ctx.diverges {
            let mut result = else_ctx;
            result.diverges = false;
            // Variables read in the diverging branch still count as used.
            union_into(&mut result.read_vars, &if_ctx.read_vars);
            union_into(&mut result.consumed_write_locs, &if_ctx.consumed_write_locs);
            // Remove pending writes that were consumed in the diverging branch.
            // Use consumed_write_locs rather than read_vars to avoid incorrectly
            // removing writes that appear in read_vars only due to loop-iteration
            // accumulation (not because they were actually consumed this iteration).
            {
                let consumed = &result.consumed_write_locs;
                std::sync::Arc::make_mut(&mut result.last_write_locs).retain(|name, locs| {
                    locs.retain(|loc| !consumed.contains(&(*name, *loc)));
                    !locs.is_empty()
                });
            }
            // Dead writes from the diverging branch are still dead.
            extend_dead_writes_dedup(&mut result.dead_writes, &if_ctx.dead_writes);
            for name in if_ctx.foreach_value_var_names.iter() {
                result.foreach_value_var_names.insert(*name);
            }
            for name in if_ctx.foreach_byref_var_names.iter() {
                result.foreach_byref_var_names.insert(*name);
            }
            for name in if_ctx.catch_var_names.iter() {
                result.catch_var_names.insert(*name);
            }
            result.has_dynamic_var_def = dynamic_var_def;
            result.this_escaped_to_call = this_escaped;
            result.has_dynamic_var_read = dynamic_var_read;
            result.has_dynamic_tainted_var_def = dynamic_tainted_var_def;
            return result;
        }
        // If the else-branch always diverges, code after the if runs only
        // in the then-branch.
        if else_ctx.diverges && !if_ctx.diverges {
            let mut result = if_ctx;
            result.diverges = false;
            // Variables read in the diverging branch still count as used.
            union_into(&mut result.read_vars, &else_ctx.read_vars);
            union_into(
                &mut result.consumed_write_locs,
                &else_ctx.consumed_write_locs,
            );
            // Remove pending writes consumed in the diverging branch.
            {
                let consumed = &result.consumed_write_locs;
                std::sync::Arc::make_mut(&mut result.last_write_locs).retain(|name, locs| {
                    locs.retain(|loc| !consumed.contains(&(*name, *loc)));
                    !locs.is_empty()
                });
            }
            extend_dead_writes_dedup(&mut result.dead_writes, &else_ctx.dead_writes);
            for name in else_ctx.foreach_value_var_names.iter() {
                result.foreach_value_var_names.insert(*name);
            }
            for name in else_ctx.foreach_byref_var_names.iter() {
                result.foreach_byref_var_names.insert(*name);
            }
            for name in else_ctx.catch_var_names.iter() {
                result.catch_var_names.insert(*name);
            }
            result.has_dynamic_var_def = dynamic_var_def;
            result.this_escaped_to_call = this_escaped;
            result.has_dynamic_var_read = dynamic_var_read;
            result.has_dynamic_tainted_var_def = dynamic_tainted_var_def;
            return result;
        }
        // If both diverge, the code after the if is unreachable.
        if if_ctx.diverges && else_ctx.diverges {
            let mut result = pre.clone();
            result.diverges = true;
            // Variables read in either diverging branch still count as used.
            union_into(&mut result.read_vars, &if_ctx.read_vars);
            union_into(&mut result.read_vars, &else_ctx.read_vars);
            union_into(&mut result.consumed_write_locs, &if_ctx.consumed_write_locs);
            union_into(
                &mut result.consumed_write_locs,
                &else_ctx.consumed_write_locs,
            );
            // Both branches already contain pre's dead writes, so start from one branch, not pre.
            result.dead_writes = Arc::clone(&if_ctx.dead_writes);
            extend_dead_writes_dedup(&mut result.dead_writes, &else_ctx.dead_writes);
            for name in if_ctx
                .foreach_value_var_names
                .iter()
                .chain(else_ctx.foreach_value_var_names.iter())
            {
                result.foreach_value_var_names.insert(*name);
            }
            for name in if_ctx
                .foreach_byref_var_names
                .iter()
                .chain(else_ctx.foreach_byref_var_names.iter())
            {
                result.foreach_byref_var_names.insert(*name);
            }
            for name in if_ctx
                .catch_var_names
                .iter()
                .chain(else_ctx.catch_var_names.iter())
            {
                result.catch_var_names.insert(*name);
            }
            result.has_dynamic_var_def = dynamic_var_def;
            result.this_escaped_to_call = this_escaped;
            result.has_dynamic_var_read = dynamic_var_read;
            result.has_dynamic_tainted_var_def = dynamic_tainted_var_def;
            return result;
        }

        let mut result = pre.clone();

        // `result` starts as a copy of `pre`, so only entries that differ from it are
        // written back; untouched maps stay shared instead of being deep-cloned.
        let mut var_updates: Vec<(Name, Arc<Type>)> = Vec::new();
        let mut assigned_updates: Vec<Name> = Vec::new();
        let mut possibly_updates: Vec<Name> = Vec::new();
        let vars_untouched = Arc::ptr_eq(&if_ctx.vars, &pre.vars)
            && Arc::ptr_eq(&else_ctx.vars, &pre.vars)
            && Arc::ptr_eq(&if_ctx.assigned_vars, &pre.assigned_vars)
            && Arc::ptr_eq(&else_ctx.assigned_vars, &pre.assigned_vars);
        if vars_untouched {
            // Every type merges to `pre`'s own; only unassigned vars still become possibly assigned.
            possibly_updates.extend(pre.vars.keys().copied().filter(|name| {
                !pre.assigned_vars.contains(name) && !pre.possibly_assigned_vars.contains(name)
            }));
        }
        let else_only = else_ctx
            .vars
            .keys()
            .filter(|name| !if_ctx.vars.contains_key(*name));
        for &name in if_ctx
            .vars
            .keys()
            .chain(else_only)
            .filter(|_| !vars_untouched)
        {
            let in_if = if_ctx.assigned_vars.contains(&name);
            let in_else = else_ctx.assigned_vars.contains(&name);
            let in_pre = pre.assigned_vars.contains(&name);

            let ty_if = if_ctx.vars.get(&name);
            let ty_else = else_ctx.vars.get(&name);

            let (merged, definitely) = match (ty_if, ty_else) {
                (Some(a), Some(b)) => {
                    let merged = if Arc::ptr_eq(a, b) || a == b {
                        a.clone()
                    } else {
                        let mut m = (**a).clone();
                        m.merge_with(b);
                        mir_codebase::definitions::wrap_var_type(m)
                    };
                    (merged, in_if && in_else)
                }
                (Some(a), None) => {
                    if in_pre {
                        let merged = match pre.vars.get(&name) {
                            Some(pt) if Arc::ptr_eq(a, pt) || a == pt => a.clone(),
                            Some(pt) => {
                                let mut m = (**a).clone();
                                m.merge_with(pt);
                                mir_codebase::definitions::wrap_var_type(m)
                            }
                            None => {
                                let mut m = (**a).clone();
                                m.merge_with(&Type::mixed());
                                mir_codebase::definitions::wrap_var_type(m)
                            }
                        };
                        (merged, true)
                    } else {
                        let ty = mir_codebase::definitions::wrap_var_type(
                            (**a).clone().possibly_undefined(),
                        );
                        (ty, false)
                    }
                }
                (None, Some(b)) => {
                    if in_pre {
                        let merged = match pre.vars.get(&name) {
                            Some(pt) if Arc::ptr_eq(b, pt) || b == pt => b.clone(),
                            Some(pt) => {
                                let mut m = (**pt).clone();
                                m.merge_with(b);
                                mir_codebase::definitions::wrap_var_type(m)
                            }
                            None => {
                                let mut m = Type::mixed();
                                m.merge_with(b);
                                mir_codebase::definitions::wrap_var_type(m)
                            }
                        };
                        (merged, true)
                    } else {
                        let ty = mir_codebase::definitions::wrap_var_type(
                            (**b).clone().possibly_undefined(),
                        );
                        (ty, false)
                    }
                }
                (None, None) => continue,
            };
            if !pre
                .vars
                .get(&name)
                .is_some_and(|pt| Arc::ptr_eq(pt, &merged))
            {
                var_updates.push((name, merged));
            }
            if definitely {
                if !in_pre {
                    assigned_updates.push(name);
                }
            } else if !pre.possibly_assigned_vars.contains(&name) {
                possibly_updates.push(name);
            }
        }
        // Inserted one by one rather than `extend`ed: an up-front reserve could change the
        // table layout and with it the iteration order later diagnostics follow.
        if !var_updates.is_empty() {
            let vars = Arc::make_mut(&mut result.vars);
            for (name, ty) in var_updates {
                vars.insert(name, ty);
            }
        }
        if !assigned_updates.is_empty() {
            let assigned = Arc::make_mut(&mut result.assigned_vars);
            for name in assigned_updates {
                assigned.insert(name);
            }
        }
        if !possibly_updates.is_empty() {
            let possibly = Arc::make_mut(&mut result.possibly_assigned_vars);
            for name in possibly_updates {
                possibly.insert(name);
            }
        }

        // Class-exists guards: intersection — a guard survives the merge only if
        // both branches have it, meaning the class is guaranteed to exist on every
        // path.  In the common case (only the then-branch has the guard) the
        // intersection is empty, which is correct: after the if/else the guard no
        // longer applies.
        let kept_from = |from: &FlowState, other: &FlowState| {
            from.guarded_defs
                .iter()
                .flat_map(|(var, guards)| guards.iter().map(move |g| (*var, *g)))
                .filter(|(var, g)| {
                    other.has_guarded_def(*var, *g)
                        || g.vacuous_in(other)
                        || other.var_is_defined_sym(*var)
                })
                .collect::<Vec<_>>()
        };
        if if_ctx.guarded_defs.is_empty() && else_ctx.guarded_defs.is_empty() {
            result.guarded_defs = if_ctx.guarded_defs.clone();
        } else {
            let mut merged = FxHashMap::default();
            for (var, guard) in kept_from(&if_ctx, &else_ctx)
                .into_iter()
                .chain(kept_from(&else_ctx, &if_ctx))
            {
                let guards: &mut Vec<Guard> = merged.entry(var).or_default();
                if !guards.contains(&guard) {
                    guards.push(guard);
                }
            }
            result.guarded_defs = Arc::new(merged);
        }
        // Both branches inherit a check the condition dropped, so `pre`'s map can't stand in.
        result.stored_checks = if Arc::ptr_eq(&if_ctx.stored_checks, &else_ctx.stored_checks) {
            if_ctx.stored_checks.clone()
        } else {
            Arc::new(
                if_ctx
                    .stored_checks
                    .iter()
                    .filter(|(var, stored)| else_ctx.stored_checks.get(var) == Some(stored))
                    .map(|(var, stored)| (*var, stored.clone()))
                    .collect(),
            )
        };
        result.class_exists_guards = if_ctx
            .class_exists_guards
            .intersection(&else_ctx.class_exists_guards)
            .cloned()
            .collect();
        result.class_exists_guarded_exprs = if_ctx
            .class_exists_guarded_exprs
            .intersection(&else_ctx.class_exists_guarded_exprs)
            .cloned()
            .collect();
        result.defined_guards = if_ctx
            .defined_guards
            .intersection(&else_ctx.defined_guards)
            .cloned()
            .collect();
        result.function_exists_guards = if_ctx
            .function_exists_guards
            .intersection(&else_ctx.function_exists_guards)
            .cloned()
            .collect();
        result.method_exists_guards = if_ctx
            .method_exists_guards
            .intersection(&else_ctx.method_exists_guards)
            .cloned()
            .collect();
        result.property_exists_guards = if_ctx
            .property_exists_guards
            .intersection(&else_ctx.property_exists_guards)
            .cloned()
            .collect();
        result.reflection_throws_guards = if_ctx
            .reflection_throws_guards
            .intersection(&else_ctx.reflection_throws_guards)
            .cloned()
            .collect();
        result.extension_loaded_guards = if_ctx
            .extension_loaded_guards
            .intersection(&else_ctx.extension_loaded_guards)
            .cloned()
            .collect();
        result.newer_php_guard = if_ctx.newer_php_guard && else_ctx.newer_php_guard;

        // Readonly-initialized: intersection, same reasoning as the guard
        // sets above — a property written on only one branch was NOT
        // definitely written on every path reaching the merge point, so it
        // must not be treated as certainly initialized afterward.
        result.readonly_initialized =
            if Arc::ptr_eq(&if_ctx.readonly_initialized, &else_ctx.readonly_initialized) {
                if_ctx.readonly_initialized.clone()
            } else {
                Arc::new(
                    if_ctx
                        .readonly_initialized
                        .intersection(&else_ctx.readonly_initialized)
                        .cloned()
                        .collect(),
                )
            };

        // Same reasoning again for constructor definite-assignment: a
        // property assigned on only one branch isn't definitely assigned on
        // every path reaching the merge point.
        result.assigned_this_props =
            if Arc::ptr_eq(&if_ctx.assigned_this_props, &else_ctx.assigned_this_props) {
                if_ctx.assigned_this_props.clone()
            } else {
                Arc::new(
                    if_ctx
                        .assigned_this_props
                        .intersection(&else_ctx.assigned_this_props)
                        .cloned()
                        .collect(),
                )
            };

        result.local_props = if Arc::ptr_eq(&if_ctx.local_props, &else_ctx.local_props) {
            if_ctx.local_props.clone()
        } else {
            Arc::new(
                if_ctx
                    .local_props
                    .intersection(&else_ctx.local_props)
                    .copied()
                    .collect(),
            )
        };
        result.local_prop_keys = if Arc::ptr_eq(&if_ctx.local_prop_keys, &else_ctx.local_prop_keys)
        {
            if_ctx.local_prop_keys.clone()
        } else {
            Arc::new(
                if_ctx
                    .local_prop_keys
                    .iter()
                    .filter_map(|(element, taint)| {
                        let other = else_ctx.local_prop_keys.get(element)?;
                        Some((*element, *taint | *other))
                    })
                    .collect(),
            )
        };

        result.prop_keys = if Arc::ptr_eq(&if_ctx.prop_keys, &else_ctx.prop_keys) {
            if_ctx.prop_keys.clone()
        } else {
            Arc::new(
                if_ctx
                    .prop_keys
                    .iter()
                    .filter_map(|(prop, keys)| {
                        let other = else_ctx.prop_keys.get(prop)?;
                        Some((*prop, keys.union(other)))
                    })
                    .collect(),
            )
        };

        // Property refinements: keep only keys present in BOTH branches with the
        // union of their types.  A refinement present in only one branch cannot
        // be relied upon after the merge (the other path didn't narrow it).
        if Arc::ptr_eq(&if_ctx.prop_refined, &else_ctx.prop_refined) {
            result.prop_refined = if_ctx.prop_refined.clone();
        } else {
            let mut merged_props: FxHashMap<(Name, Name), Arc<Type>> = FxHashMap::default();
            for (key, if_ty) in if_ctx.prop_refined.iter() {
                if let Some(else_ty) = else_ctx.prop_refined.get(key) {
                    let merged = if Arc::ptr_eq(if_ty, else_ty) {
                        if_ty.clone()
                    } else {
                        let mut m = (**if_ty).clone();
                        m.merge_with(else_ty);
                        mir_codebase::definitions::wrap_var_type(m)
                    };
                    merged_props.insert(*key, merged);
                }
            }
            result.prop_refined = Arc::new(merged_props);
        }

        result.tainted_keys = merge_key_taints(&if_ctx, &else_ctx);
        result.literal_values =
            merge_literal_values(&if_ctx.literal_values, &else_ctx.literal_values);
        result.key_tracking = merge_key_tracking(&if_ctx.key_tracking, &else_ctx.key_tracking);
        result.closures = merge_closures(&if_ctx.closures, &else_ctx.closures);
        for branch in [&else_ctx, &if_ctx] {
            if Arc::ptr_eq(&branch.taint_trails, &result.taint_trails) {
                continue;
            }
            for (name, trail) in branch.taint_trails.iter() {
                Arc::make_mut(&mut result.taint_trails).insert(*name, trail.clone());
            }
        }
        for branch in [&if_ctx, &else_ctx] {
            if Arc::ptr_eq(&branch.key_names, &result.key_names) {
                continue;
            }
            for (name, taint) in branch.key_names.iter() {
                add_taint(&mut result.key_names, *name, *taint);
            }
        }
        // A variable is tainted after the merge only if a branch left it tainted: both start from `pre`.
        result.tainted_vars = if_ctx.tainted_vars.clone();
        if !Arc::ptr_eq(&else_ctx.tainted_vars, &result.tainted_vars) {
            for (name, taint) in else_ctx.tainted_vars.iter() {
                add_taint(&mut result.tainted_vars, *name, *taint);
            }
        }
        result.class_taints = merge_class_taints(&if_ctx, &else_ctx);
        result.param_parts = merge_param_parts(&if_ctx, &else_ctx);
        result.param_wholes = merge_param_wholes(&if_ctx, &else_ctx);
        if !(if_ctx.plain_vars.is_empty() && else_ctx.plain_vars.is_empty()) {
            result.plain_vars = Arc::new(
                if_ctx
                    .plain_vars
                    .intersection(&else_ctx.plain_vars)
                    .copied()
                    .collect(),
            );
        }
        if if_ctx.value_origins.is_empty() && else_ctx.value_origins.is_empty() {
            // `result` starts from `pre`, whose origins neither branch kept.
            result.value_origins = Arc::clone(&if_ctx.value_origins);
        } else {
            result.value_origins = Arc::new(
                if_ctx
                    .value_origins
                    .iter()
                    .filter_map(|(name, origins)| {
                        let both = origins.intersection(*else_ctx.value_origins.get(name)?);
                        (!both.is_empty()).then_some((*name, both))
                    })
                    .collect(),
            );
        }
        if !Arc::ptr_eq(&if_ctx.signed_payloads, &else_ctx.signed_payloads) {
            result.signed_payloads = Arc::new(
                if_ctx
                    .signed_payloads
                    .iter()
                    .filter(|(signature, payload)| {
                        else_ctx.signed_payloads.get(*signature) == Some(*payload)
                    })
                    .map(|(signature, payload)| (*signature, *payload))
                    .collect(),
            );
        } else {
            result.signed_payloads = Arc::clone(&if_ctx.signed_payloads);
        }
        for branch in [&if_ctx, &else_ctx] {
            if !Arc::ptr_eq(&branch.tainted_props, &result.tainted_props) {
                for (key, taint) in branch.tainted_props.iter() {
                    add_taint(&mut result.tainted_props, *key, *taint);
                }
            }
            if !Arc::ptr_eq(&branch.tainted_static_props, &result.tainted_static_props) {
                for (key, taint) in branch.tainted_static_props.iter() {
                    add_taint(&mut result.tainted_static_props, *key, *taint);
                }
            }
        }

        for branch in [&if_ctx, &else_ctx] {
            if branch.object_aliases.is_empty()
                || Arc::ptr_eq(&branch.object_aliases, &result.object_aliases)
            {
                continue;
            }
            let aliases = Arc::make_mut(&mut result.object_aliases);
            for (var, root) in branch.object_aliases.iter() {
                aliases.entry(*var).or_insert(*root);
            }
        }

        // A reference binding survives only where both branches made the same one.
        result.var_refs = if Arc::ptr_eq(&if_ctx.var_refs, &else_ctx.var_refs) {
            if_ctx.var_refs.clone()
        } else {
            Arc::new(
                if_ctx
                    .var_refs
                    .iter()
                    .filter(|(var, root)| else_ctx.var_refs.get(*var) == Some(*root))
                    .map(|(var, root)| (*var, *root))
                    .collect(),
            )
        };
        result.element_refs = if Arc::ptr_eq(&if_ctx.element_refs, &else_ctx.element_refs) {
            if_ctx.element_refs.clone()
        } else {
            Arc::new(
                if_ctx
                    .element_refs
                    .iter()
                    .filter(|(var, target)| else_ctx.element_refs.get(*var) == Some(*target))
                    .map(|(var, target)| (*var, *target))
                    .collect(),
            )
        };

        // Same conservative union for ref-aliases — once either branch
        // records `$x =& $this->prop;`, later code on the merged path must
        // still treat writes to `$x` as writes to the property.
        for (var, alias) in if_ctx.ref_aliases.iter().chain(else_ctx.ref_aliases.iter()) {
            result.ref_aliases.insert(*var, *alias);
        }

        for branch in [&if_ctx, &else_ctx] {
            union_into(&mut result.captured_vars, &branch.captured_vars);
            if Arc::ptr_eq(&branch.escaped_vars, &result.escaped_vars) {
                continue;
            }
            let escaped = Arc::make_mut(&mut result.escaped_vars);
            for (var, ty) in branch.escaped_vars.iter() {
                match (escaped.get_mut(var), ty) {
                    (Some(Some(existing)), Some(ty)) => existing.merge_with(ty),
                    (Some(existing), Some(ty)) => *existing = Some(ty.clone()),
                    (Some(_), None) => {}
                    (None, ty) => {
                        escaped.insert(*var, ty.clone());
                    }
                }
            }
        }

        // Read vars: union — if either branch reads a var, it counts as read
        union_into(&mut result.read_vars, &if_ctx.read_vars);
        union_into(&mut result.read_vars, &else_ctx.read_vars);

        result.has_dynamic_var_def = dynamic_var_def;
        result.has_dynamic_var_read = dynamic_var_read;
        result.this_escaped_to_call = this_escaped;
        result.has_dynamic_tainted_var_def = dynamic_tainted_var_def;
        result.non_html_response = if_ctx.non_html_response && else_ctx.non_html_response;
        result.non_array_params = if_ctx.non_array_params & else_ctx.non_array_params;
        result.truthy_params = if_ctx.truthy_params & else_ctx.truthy_params;
        result.falsy_params = if_ctx.falsy_params & else_ctx.falsy_params;
        result.redirect_pending = if_ctx.redirect_pending.or(else_ctx.redirect_pending);
        result.redirect_fallthrough = if_ctx
            .redirect_fallthrough
            .or(else_ctx.redirect_fallthrough)
            .or(match (if_ctx.redirect_pending, else_ctx.redirect_pending) {
                (Some(redirect), None) | (None, Some(redirect)) => Some(redirect),
                _ => None,
            });
        result.origin_checked = if_ctx.origin_checked || else_ctx.origin_checked;
        result.upload_checked = if_ctx.upload_checked || else_ctx.upload_checked;
        result.accepts_clients = if_ctx.accepts_clients || else_ctx.accepts_clients;
        result.trusted_hosts_checked =
            if_ctx.trusted_hosts_checked || else_ctx.trusted_hosts_checked;
        result.validated_input = if if_ctx.validated_input == else_ctx.validated_input {
            Arc::clone(&if_ctx.validated_input)
        } else {
            Arc::new(
                if_ctx
                    .validated_input
                    .iter()
                    .filter_map(|(key, safe)| {
                        let (_, other) = else_ctx.validated_input.iter().find(|(k, _)| k == key)?;
                        Some((*key, safe.intersection(*other)))
                    })
                    .collect(),
            )
        };
        result.pending_validation = if if_ctx.pending_validation == else_ctx.pending_validation {
            Arc::clone(&if_ctx.pending_validation)
        } else {
            let mut pending = (*if_ctx.pending_validation).clone();
            for (key, safe) in else_ctx.pending_validation.iter() {
                match pending.iter_mut().find(|(k, _)| k == key) {
                    Some((_, existing)) => *existing = existing.intersection(*safe),
                    None => pending.push((*key, *safe)),
                }
            }
            Arc::new(pending)
        };
        result.tls_opt_out = pre.tls_opt_out;
        result.cors_credentials = if_ctx.cors_credentials || else_ctx.cors_credentials;
        result.cors_reflection = if_ctx.cors_reflection.or(else_ctx.cors_reflection);

        // Foreach value var names: union — if either branch marks a var as a foreach value, keep it
        for name in if_ctx
            .foreach_value_var_names
            .iter()
            .chain(else_ctx.foreach_value_var_names.iter())
        {
            result.foreach_value_var_names.insert(*name);
        }

        // Foreach by-ref var names: union — if either branch marks a var as by-ref, keep it
        for name in if_ctx
            .foreach_byref_var_names
            .iter()
            .chain(else_ctx.foreach_byref_var_names.iter())
        {
            result.foreach_byref_var_names.insert(*name);
        }

        // Catch var names: union — catch variables from any branch must not be reported
        for name in if_ctx
            .catch_var_names
            .iter()
            .chain(else_ctx.catch_var_names.iter())
        {
            result.catch_var_names.insert(*name);
        }

        // Var locations: keep the earliest known span for each variable
        for branch in [&if_ctx, &else_ctx] {
            if Arc::ptr_eq(&branch.var_locations, &result.var_locations) {
                continue;
            }
            for (name, loc) in branch.var_locations.iter() {
                if !result.var_locations.contains_key(name) {
                    Arc::make_mut(&mut result.var_locations).insert(*name, *loc);
                }
            }
        }

        // Both branches already contain pre's dead writes, so start from one branch, not pre.
        result.dead_writes = Arc::clone(&if_ctx.dead_writes);
        extend_dead_writes_dedup(&mut result.dead_writes, &else_ctx.dead_writes);

        // Consumed write locations: union — a write read on ANY path is used.
        result.consumed_write_locs = if_ctx.consumed_write_locs;
        union_into(
            &mut result.consumed_write_locs,
            &else_ctx.consumed_write_locs,
        );

        // Last write locs: union from both branches, plus pre_ctx variables that
        // are still pending in BOTH branches (meaning neither branch nor the
        // condition consumed them). Variables present in pre_ctx but absent from
        // both branches were consumed on all paths (e.g. read in condition) and
        // must not be re-added. Entries whose location was consumed on either
        // path are filtered — that write is used.
        result.last_write_locs = Default::default();
        {
            let consumed = &result.consumed_write_locs;
            let add =
                |map: &mut FxHashMap<Name, WriteLocs>, name: &Name, loc: &(u32, u16, u32, u16)| {
                    if !consumed.contains(&(*name, *loc)) {
                        let entry = map.entry(*name).or_default();
                        if !entry.contains(loc) {
                            entry.push(*loc);
                        }
                    }
                };
            // Branch contexts inherit pre's pending entries, so unioning the two
            // branch maps already covers pre-existing writes: a pre write still
            // pending in either branch survives; one overwritten in BOTH
            // branches (dead on every path) is gone from both maps and stays
            // out. No separate pre re-add is needed — re-adding by name would
            // resurrect pre locations that both branches overwrote.
            for (name, locs) in if_ctx
                .last_write_locs
                .iter()
                .chain(else_ctx.last_write_locs.iter())
            {
                for loc in locs.iter() {
                    add(Arc::make_mut(&mut result.last_write_locs), name, loc);
                }
            }
        }

        // After merging branches, the merged context does not diverge
        // (at least one path through the merge reaches the next statement).
        result.diverges = false;

        result
    }
}

impl Default for FlowState {
    fn default() -> Self {
        Self::new()
    }
}

/// True when the method/closure currently being analyzed belongs to a trait
/// (i.e. `self_fqcn` names a trait). Trait bodies are analyzed standalone, so
/// `self`/`static`/`parent`/`$this` resolve against the trait rather than the
/// (unknown) using class — callers use this to suppress class-resolution
/// false positives that only hold for the trait in isolation.
pub(crate) fn self_is_trait(db: &dyn crate::db::MirDatabase, ctx: &FlowState) -> bool {
    ctx.self_fqcn
        .as_deref()
        .is_some_and(|f| crate::db::class_kind(db, f).is_some_and(|k| k.is_trait))
}

/// Whether `self` is a class the codebase doesn't hold (an anonymous class), so its own members are unknown.
pub(crate) fn self_is_uncollected(db: &dyn crate::db::MirDatabase, ctx: &FlowState) -> bool {
    ctx.self_fqcn
        .as_deref()
        .is_some_and(|f| crate::db::class_kind(db, f).is_none())
}

/// One hop of a taint trail: the expression's source text and span in this file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrailStep {
    pub label: Arc<str>,
    pub span: php_ast::Span,
    /// The program's own function or method whose call this step is, when it reads source data itself.
    pub callee: Option<crate::taint::CalleeRef>,
    /// The property key `callee` writes this step's data to, when the step reads it back.
    pub writes: Option<Name>,
}

/// The literal values a variable may hold: `One` of `values`, or a `List` of only those. A
/// Drupal render array's `ChildKey`, or a list of them (`ChildKeys`), never starts with `#`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiteralValues {
    One(Arc<[Name]>),
    List(Arc<[Name]>),
    ChildKey,
    ChildKeys,
}

impl LiteralValues {
    fn values(&self) -> &[Name] {
        match self {
            LiteralValues::One(values) | LiteralValues::List(values) => values,
            LiteralValues::ChildKey | LiteralValues::ChildKeys => &[],
        }
    }

    fn with_values(&self, values: Arc<[Name]>) -> Self {
        match self {
            LiteralValues::One(_) => LiteralValues::One(values),
            LiteralValues::List(_) => LiteralValues::List(values),
            other => other.clone(),
        }
    }
}

/// Variables both branches know the literal values of, with the values of either.
fn merge_literal_values(
    a: &Arc<FxHashMap<Name, LiteralValues>>,
    b: &Arc<FxHashMap<Name, LiteralValues>>,
) -> Arc<FxHashMap<Name, LiteralValues>> {
    if Arc::ptr_eq(a, b) || a.is_empty() {
        return a.clone();
    }
    let merged: FxHashMap<Name, LiteralValues> = a
        .iter()
        .filter_map(|(name, left)| {
            let right = b.get(name)?;
            if std::mem::discriminant(left) != std::mem::discriminant(right) {
                return None;
            }
            let mut values = left.values().to_vec();
            for value in right.values().iter() {
                if !values.contains(value) {
                    values.push(*value);
                }
            }
            Some((*name, left.with_values(values.into())))
        })
        .collect();
    Arc::new(merged)
}

/// How a closure literal moves taint, with the parameters its summary's labels refer to.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosureSummary {
    /// Parameter names, and whether each is variadic.
    pub params: Vec<(Name, bool)>,
    pub summary: crate::taint::TaintSummary,
    /// The enclosing body's labels captured into each slot past the parameters.
    pub captures: Vec<Taint>,
}

impl ClosureSummary {
    /// What label slot `slot` captured, unless it is a parameter's.
    pub fn capture(&self, slot: usize) -> Option<Taint> {
        slot.checked_sub(self.params.len())
            .and_then(|index| self.captures.get(index).copied())
    }
}

/// The `by_var` key of a closure held under a literal key of an array variable.
pub fn element_closure_key(array: &str, key: &str) -> Name {
    Name::from(format!("{}[{key}]", array.trim_start_matches('$')).as_str())
}

/// The `by_var` key of a closure held in a property; no variable name contains `->`.
pub fn prop_closure_key(object: &str, prop: &str) -> Name {
    Name::from(format!("{}->{prop}", object.trim_start_matches('$')).as_str())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClosureSummaries {
    /// Keyed by the closure expression's start offset.
    pub by_span: FxHashMap<u32, Arc<ClosureSummary>>,
    pub by_var: FxHashMap<Name, Arc<ClosureSummary>>,
}

fn merge_closures(a: &Arc<ClosureSummaries>, b: &Arc<ClosureSummaries>) -> Arc<ClosureSummaries> {
    if Arc::ptr_eq(a, b) || b.by_span.is_empty() && b.by_var.is_empty() {
        return a.clone();
    }
    if a.by_span.is_empty() && a.by_var.is_empty() {
        return b.clone();
    }
    let mut merged = (**a).clone();
    for (offset, closure) in &b.by_span {
        merged
            .by_span
            .entry(*offset)
            .or_insert_with(|| closure.clone());
    }
    for (name, closure) in &b.by_var {
        merged
            .by_var
            .entry(*name)
            .or_insert_with(|| closure.clone());
    }
    Arc::new(merged)
}

/// Arrays whose key names are fully tracked, and variables that are aliased by reference.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyTracking {
    pub exact: FxHashSet<Name>,
    pub aliased: FxHashSet<Name>,
}

/// Remove `sym` from its alias group, re-rooting the rest of the group if `sym` was its root.
fn leave_group(aliases: &mut Arc<FxHashMap<Name, Name>>, sym: Name) {
    if !aliases.contains_key(&sym) {
        return;
    }
    let aliases = Arc::make_mut(aliases);
    aliases.remove(&sym);
    let heirs: Vec<Name> = aliases
        .iter()
        .filter(|(_, root)| **root == sym)
        .map(|(var, _)| *var)
        .collect();
    if let Some(&new_root) = heirs.first() {
        for var in heirs {
            aliases.insert(var, new_root);
        }
    }
}

/// Exact only where both sides are, aliased where either is.
fn merge_key_tracking(a: &Arc<KeyTracking>, b: &Arc<KeyTracking>) -> Arc<KeyTracking> {
    if Arc::ptr_eq(a, b) {
        return a.clone();
    }
    let mut merged = KeyTracking {
        exact: a.exact.intersection(&b.exact).copied().collect(),
        aliased: a.aliased.union(&b.aliased).copied().collect(),
    };
    merged.exact.retain(|name| !merged.aliased.contains(name));
    Arc::new(merged)
}

/// Taint of each literal key of an array, and of every other key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyTaint {
    pub rest: Taint,
    pub keys: Vec<(Name, Taint)>,
    /// Argument label slots that, under any key, stand for that argument's element there.
    pub spread: Taint,
    /// Argument label slots that, under a key not listed, still stand for that argument's
    /// element there, whatever the listed keys were written with.
    pub rest_parts: Taint,
}

impl KeyTaint {
    pub fn get(&self, key: Name) -> Taint {
        self.keys
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(self.rest, |(_, t)| *t)
    }

    pub fn set(&mut self, key: Name, taint: Taint) {
        match self.keys.iter_mut().find(|(k, _)| *k == key) {
            Some((_, t)) => *t = taint,
            None => self.keys.push((key, taint)),
        }
    }

    pub fn whole(&self) -> Taint {
        self.keys.iter().fold(self.rest, |acc, (_, t)| acc | *t)
    }

    pub fn union(&self, other: &KeyTaint) -> KeyTaint {
        // A slot stays spread where each side holding it has it spread.
        let held = |keys: &KeyTaint| keys.whole().label_slots();
        let spread = self.spread.intersection(other.spread)
            | self.spread.difference(held(other))
            | other.spread.difference(held(self));
        let mut merged = KeyTaint {
            rest: self.rest | other.rest,
            keys: Vec::new(),
            spread,
            rest_parts: self.rest_parts.intersection(other.rest_parts)
                | self.rest_parts.difference(other.rest.label_slots())
                | other.rest_parts.difference(self.rest.label_slots()),
        };
        for (key, _) in self.keys.iter().chain(other.keys.iter()) {
            merged.set(*key, self.get(*key) | other.get(*key));
        }
        merged
    }
}

/// Element taint by object class; see [`FlowState::class_taints`].
pub type ClassTaints = Arc<[(Option<Arc<str>>, Taint)]>;

/// One entry per class, holding the union of its taints, in first-seen order.
fn dedupe_class_taints(split: &[(Option<Arc<str>>, Taint)]) -> ClassTaints {
    let mut out: Vec<(Option<Arc<str>>, Taint)> = Vec::with_capacity(split.len());
    for (class, taint) in split {
        match out.iter_mut().find(|(c, _)| c == class) {
            Some((_, t)) => *t |= *taint,
            None => out.push((class.clone(), *taint)),
        }
    }
    out.into()
}

/// A split survives a merge where both branches keep it, or where the branch without it left the
/// variable untainted.
fn merge_class_taints(a: &FlowState, b: &FlowState) -> Arc<FxHashMap<Name, ClassTaints>> {
    if Arc::ptr_eq(&a.class_taints, &b.class_taints) {
        return a.class_taints.clone();
    }
    let mut merged: FxHashMap<Name, ClassTaints> = FxHashMap::default();
    for (x, y) in [(a, b), (b, a)] {
        for (name, split) in x.class_taints.iter() {
            if merged.contains_key(name) {
                continue;
            }
            let joined: ClassTaints = match y.class_taints.get(name) {
                Some(other) => dedupe_class_taints(
                    &split
                        .iter()
                        .chain(other.iter())
                        .cloned()
                        .collect::<Vec<_>>(),
                ),
                None if y.var_taint(name.as_str()).is_empty() => split.clone(),
                None => continue,
            };
            merged.insert(*name, joined);
        }
    }
    Arc::new(merged)
}

/// A label slot stays (part of) an argument where no branch carries it otherwise.
fn merge_param_parts(a: &FlowState, b: &FlowState) -> Arc<FxHashMap<Name, Taint>> {
    if a.param_parts.is_empty() && b.param_parts.is_empty() {
        return a.param_parts.clone();
    }
    // An element of an argument that isn't an array stands for all of it, so on a path that
    // proved the argument isn't one, what the branch computed from it doesn't cost precision.
    let computed = |ctx: &FlowState, name: &Name| {
        ctx.var_taint(name.as_str())
            .label_slots()
            .difference(ctx.param_parts(name.as_str()))
            .difference(ctx.non_array_param_slots())
    };
    let mut merged = FxHashMap::default();
    for (name, parts) in a.param_parts.iter().chain(b.param_parts.iter()) {
        let parts = parts.difference(computed(a, name) | computed(b, name));
        if !parts.is_empty() {
            *merged.entry(*name).or_default() |= parts;
        }
    }
    Arc::new(merged)
}

/// An argument stays whole in a variable where no branch holds anything else of it.
fn merge_param_wholes(a: &FlowState, b: &FlowState) -> Arc<FxHashMap<Name, Taint>> {
    if a.param_wholes.is_empty() && b.param_wholes.is_empty() {
        return a.param_wholes.clone();
    }
    // A path that proved the argument isn't an array passes no elements to match by key.
    let other = |ctx: &FlowState, name: &Name| {
        ctx.var_taint(name.as_str())
            .label_slots()
            .difference(ctx.param_wholes(name.as_str()))
            .difference(ctx.non_array_param_slots())
    };
    let mut merged = FxHashMap::default();
    for (name, wholes) in a.param_wholes.iter().chain(b.param_wholes.iter()) {
        let wholes = wholes.difference(other(a, name) | other(b, name));
        if !wholes.is_empty() {
            *merged.entry(*name).or_default() |= wholes;
        }
    }
    Arc::new(merged)
}

/// Per-key taint after two branches meet: kept where both sides know it, or
/// where the side that doesn't holds no taint for the variable at all.
fn merge_key_taints(a: &FlowState, b: &FlowState) -> Arc<FxHashMap<Name, KeyTaint>> {
    if a.tainted_keys.is_empty() && b.tainted_keys.is_empty() {
        return a.tainted_keys.clone();
    }
    let mut merged = FxHashMap::default();
    for name in a.tainted_keys.keys().chain(b.tainted_keys.keys()) {
        if merged.contains_key(name) {
            continue;
        }
        let side = |ctx: &FlowState| match ctx.tainted_keys.get(name) {
            Some(keys) => Some(keys.clone()),
            None if crate::taint::is_superglobal(name.as_str()) => Some(KeyTaint {
                rest: Taint::ALL,
                ..KeyTaint::default()
            }),
            None if !ctx.tainted_vars.contains_key(name) => Some(KeyTaint::default()),
            // Untracked keys each hold the whole value.
            None => Some(KeyTaint {
                rest: ctx.var_taint(name.as_str()),
                keys: Vec::new(),
                spread: ctx.param_wholes(name.as_str()),
                rest_parts: ctx.param_parts(name.as_str()),
            }),
        };
        if let (Some(mut left), Some(mut right)) = (side(a), side(b)) {
            // A key one side lacks holds that side's own element there, not its whole parameter.
            let fill = |keys: &mut KeyTaint, ctx: &FlowState, other: &[(Name, Taint)]| {
                for (key, _) in other {
                    if !keys.keys.iter().any(|(k, _)| k == key) {
                        let held =
                            crate::taint::param_element_labels(name.as_str(), *key, keys.rest, ctx);
                        keys.keys.push((*key, held));
                    }
                }
            };
            let (left_keys, right_keys) = (left.keys.clone(), right.keys.clone());
            fill(&mut left, a, &right_keys);
            fill(&mut right, b, &left_keys);
            merged.insert(*name, left.union(&right));
        }
    }
    Arc::new(merged)
}

fn add_taint<K: std::hash::Hash + Eq + Clone>(
    map: &mut Arc<FxHashMap<K, Taint>>,
    key: K,
    taint: Taint,
) {
    if taint.is_empty() || map.get(&key).is_some_and(|&held| held | taint == held) {
        return;
    }
    *Arc::make_mut(map).entry(key).or_default() |= taint;
}

fn set_taint<K: std::hash::Hash + Eq + Clone>(
    map: &mut Arc<FxHashMap<K, Taint>>,
    key: K,
    taint: Taint,
) {
    if taint.is_empty() {
        remove_entry(map, &key);
    } else if map.get(&key) != Some(&taint) {
        Arc::make_mut(map).insert(key, taint);
    }
}

fn remove_entry<K: std::hash::Hash + Eq + Clone, V: Clone>(
    map: &mut Arc<FxHashMap<K, V>>,
    key: &K,
) {
    if map.contains_key(key) {
        Arc::make_mut(map).remove(key);
    }
}

fn is_literal_scalar(atomic: &Atomic) -> bool {
    matches!(
        atomic,
        Atomic::TLiteralInt(_)
            | Atomic::TIntRange { .. }
            | Atomic::TLiteralString(_)
            | Atomic::TLiteralFloat(_, _)
    )
}

impl FlowState {
    /// The variables whose state differs between `self` and `other`; `None` when
    /// anything else later analysis reads differs too (`inside_loop`, which each
    /// pass of a loop body resets, aside). Sets a later pass of a loop
    /// body can only grow by the entries an earlier one added (reads, first write
    /// locations, consumed writes) are not compared.
    ///
    /// With `unused_tracking` false the pending and dead writes, which only
    /// unused-variable diagnostics read, aren't compared either.
    pub(crate) fn differing_vars(
        &self,
        other: &FlowState,
        unused_tracking: bool,
    ) -> Option<FxHashSet<Name>> {
        if unused_tracking
            && (self.last_write_locs != other.last_write_locs
                || !self.dead_writes.iter().eq(other.dead_writes.iter()))
        {
            return None;
        }
        macro_rules! same {
            ($($field:ident),* $(,)?) => {
                $(if self.$field != other.$field {
                    return None;
                })*
            };
        }
        same!(
            self_fqcn,
            parent_fqcn,
            static_fqcn,
            fn_return_type,
            fn_declared_throws,
            fn_throws_void,
            in_function_like,
            locally_caught_throws,
            inside_finally,
            is_generator,
            inside_constructor,
            current_method_name,
            hooked_property,
            current_function_fqn,
            template_scope_method,
            template_scope_function,
            is_in_pure_fn,
            is_in_immutable_method,
            is_in_external_mutation_free_method,
            is_in_immutable_ctor,
            inside_static_method,
            strict_types,
            key_tracking,
            closures,
            summarizing_taint,
            summarizes_closure,
            skips_global_writers,
            byref_out_slots,
            param_slots,
            non_array_params,
            truthy_params,
            falsy_params,
            tainted_static_props,
            param_names,
            byref_param_names,
            diverges,
            has_dynamic_var_def,
            has_dynamic_var_read,
            has_dynamic_tainted_var_def,
            non_html_response,
            template_param_names,
            template_typed_params,
            class_exists_guards,
            class_exists_guarded_exprs,
            defined_guards,
            function_exists_guards,
            method_exists_guards,
            property_exists_guards,
            reflection_throws_guards,
            extension_loaded_guards,
            newer_php_guard,
            readonly_initialized,
            assigned_this_props,
            local_props,
            local_prop_keys,
            prop_keys,
            this_escaped_to_call,
            self_ref_closure_hint,
        );
        match (&self.object_guard_slots, &other.object_guard_slots) {
            (None, None) => {}
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {}
            _ => return None,
        }
        let mut names = FxHashSet::default();
        diff_map_keys(&self.vars, &other.vars, &mut names);
        diff_set(&self.assigned_vars, &other.assigned_vars, &mut names);
        diff_set(
            &self.possibly_assigned_vars,
            &other.possibly_assigned_vars,
            &mut names,
        );
        diff_map_keys(&self.tainted_vars, &other.tainted_vars, &mut names);
        diff_map_keys(&self.class_taints, &other.class_taints, &mut names);
        diff_map_keys(&self.tainted_keys, &other.tainted_keys, &mut names);
        diff_map_keys(&self.key_names, &other.key_names, &mut names);
        diff_map_keys(&self.taint_trails, &other.taint_trails, &mut names);
        diff_map_keys(&self.literal_values, &other.literal_values, &mut names);
        diff_map_keys(&self.param_parts, &other.param_parts, &mut names);
        diff_map_keys(&self.param_wholes, &other.param_wholes, &mut names);
        diff_set(&self.plain_vars, &other.plain_vars, &mut names);
        diff_map_keys(&self.value_origins, &other.value_origins, &mut names);
        diff_map_keys(&self.signed_payloads, &other.signed_payloads, &mut names);
        diff_map_keys(&self.escaped_vars, &other.escaped_vars, &mut names);
        diff_set(&self.captured_vars, &other.captured_vars, &mut names);
        diff_set(
            &self.cloned_local_vars,
            &other.cloned_local_vars,
            &mut names,
        );
        diff_set(&self.static_var_names, &other.static_var_names, &mut names);
        diff_map_keys(
            &self.declared_var_types,
            &other.declared_var_types,
            &mut names,
        );
        diff_set(
            &self.foreach_value_var_names,
            &other.foreach_value_var_names,
            &mut names,
        );
        diff_set(
            &self.foreach_byref_var_names,
            &other.foreach_byref_var_names,
            &mut names,
        );
        diff_set(&self.catch_var_names, &other.catch_var_names, &mut names);
        diff_map_keys(&self.guarded_defs, &other.guarded_defs, &mut names);
        diff_map_keys(&self.stored_checks, &other.stored_checks, &mut names);
        for (a, b) in [
            (&self.ref_aliases, &other.ref_aliases),
            (&other.ref_aliases, &self.ref_aliases),
        ] {
            for (name, target) in a {
                if b.get(name) != Some(target) {
                    names.insert(*name);
                    names.insert(target.0);
                }
            }
        }
        for (a, b) in [
            (&self.object_aliases, &other.object_aliases),
            (&other.object_aliases, &self.object_aliases),
            (&self.var_refs, &other.var_refs),
            (&other.var_refs, &self.var_refs),
        ] {
            for (name, target) in a.iter() {
                if b.get(name) != Some(target) {
                    names.insert(*name);
                    names.insert(*target);
                }
            }
        }
        for (a, b) in [
            (&self.element_refs, &other.element_refs),
            (&other.element_refs, &self.element_refs),
        ] {
            for (name, target) in a.iter() {
                if b.get(name) != Some(target) {
                    names.insert(*name);
                    names.insert(target.0);
                }
            }
        }
        let mut objects = FxHashSet::default();
        diff_map_keys(&self.prop_refined, &other.prop_refined, &mut objects);
        diff_map_keys(&self.tainted_props, &other.tainted_props, &mut objects);
        names.extend(objects.into_iter().map(|(object, _): (Name, Name)| object));
        Some(names)
    }
}

/// Insert into `out` every key whose value differs between `a` and `b`.
fn diff_map_keys<K, V>(a: &FxHashMap<K, V>, b: &FxHashMap<K, V>, out: &mut FxHashSet<K>)
where
    K: std::hash::Hash + Eq + Copy,
    V: PartialEq,
{
    if std::ptr::eq(a, b) {
        return;
    }
    for (key, value) in a {
        if b.get(key) != Some(value) {
            out.insert(*key);
        }
    }
    for key in b.keys() {
        if !a.contains_key(key) {
            out.insert(*key);
        }
    }
}

/// Insert into `out` every name in exactly one of `a` and `b`.
fn diff_set(a: &FxHashSet<Name>, b: &FxHashSet<Name>, out: &mut FxHashSet<Name>) {
    if std::ptr::eq(a, b) {
        return;
    }
    out.extend(a.symmetric_difference(b).copied());
}
