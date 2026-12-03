use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

mod psalm_levels;
pub use psalm_levels::psalm_error_level;

// ---------------------------------------------------------------------------
// Severity
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    /// Only shown with `--show-info`
    Info,
    /// Warnings — shown at default level
    Warning,
    /// Errors — always shown; non-zero exit code
    Error,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Severity::Info => write!(f, "info"),
            Severity::Warning => write!(f, "warning"),
            Severity::Error => write!(f, "error"),
        }
    }
}

// ---------------------------------------------------------------------------
// Location
// ---------------------------------------------------------------------------

pub use mir_types::Location;

// ---------------------------------------------------------------------------
// IssueKind
// ---------------------------------------------------------------------------

/// Why `clone` fails for [`IssueKind::InvalidClone`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloneFailure {
    NonObject,
    Enum,
    /// `scope` is the calling class, `None` outside any class.
    PrivateMethod {
        owner: String,
        scope: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum IssueKind {
    // --- Undefined ----------------------------------------------------------
    /// Emitted by `mir-analyzer/src/expr/variables.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_scope/`.
    /// Emitted by `mir-analyzer/src/call/static_call.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_scope/self_non_static_invocation.phpt`.
    NonStaticSelfCall { class: String, method: String },
    InvalidScope {
        /// `true` when inside a class but in a static method; `false` when outside a class.
        in_class: bool,
    },
    /// Emitted by `mir-analyzer/src/expr/variables.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_variable/`.
    UndefinedVariable { name: String },
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_function/`.
    UndefinedFunction { name: String },
    /// Emitted by `mir-analyzer/src/call/static_call.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_method/`.
    UndefinedMethod { class: String, method: String },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_method/`.
    PossiblyUndefinedMethod { class: String, method: String },
    /// Emitted by `mir-analyzer/src/batch/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_class/`.
    UndefinedClass { name: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_property/`.
    UndefinedProperty { class: String, property: String },
    /// A private or protected property is read from outside the scope PHP
    /// visibility rules allow — a fatal error at runtime.
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/inaccessible_property/`.
    InaccessibleProperty { class: String, property: String },
    /// Emitted by `mir-analyzer/src/expr/variables.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_constant/`.
    UndefinedConstant { name: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/invalid_*_class_const_fetch*.phpt`.
    InaccessibleClassConstant { class: String, constant: String },
    /// Emitted by `mir-analyzer/src/expr/variables.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_undefined_variable/`.
    PossiblyUndefinedVariable { name: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_trait/`.
    UndefinedTrait { name: String },
    /// A trait's constant is fetched directly (`SomeTrait::CONST`) rather
    /// than through a class that `use`s it — a PHP fatal error regardless of
    /// whether the constant exists, since a trait is never itself a valid
    /// constant-access target.
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_class/trait_constant_accessed_directly*.phpt`.
    TraitConstantAccessedDirectly {
        trait_name: String,
        constant: String,
    },
    /// A trait `use` adaptation (`use T { T::missing as alias; }`, or an
    /// unqualified `as` naming no method any used trait declares) aliases a
    /// method that doesn't exist — a PHP fatal error at class-declaration
    /// time, checked the same way a bad `insteadof`/undefined trait already
    /// is by `check_trait_constraints`.
    /// Emitted by `mir-analyzer/src/body_analysis/classes.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_method/trait_alias*.phpt`.
    UndefinedTraitAliasMethod {
        trait_name: Option<String>,
        method: String,
    },
    /// Emitted when `parent` is used in a class that has no parent (the parser's `ParentWithoutParentClass`).
    /// Fixtures: `tests/fixtures/by-kind/parent_not_found/`.
    ParentNotFound,
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_string_class/`.
    InvalidStringClass { actual: String },
    /// Emitted by `mir-analyzer/src/call/args/types.rs` when an `interface-string`-typed
    /// argument names a class or trait that exists but is not an interface.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/interface_string_*.phpt`.
    NotAnInterface { name: String },

    // --- Nullability --------------------------------------------------------
    /// Emitted by `mir-analyzer/src/call/args.rs`.
    /// Fixtures: `tests/fixtures/by-kind/null_argument/`.
    NullArgument { param: String, fn_name: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/null_property_fetch/`.
    NullPropertyFetch { property: String },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/null_method_call/`.
    NullMethodCall { method: String },
    /// Emitted by `mir-analyzer/src/expr/arrays.rs`.
    /// Fixtures: `tests/fixtures/by-kind/null_array_access/`.
    NullArrayAccess,
    /// Emitted by `mir-analyzer/src/call/args.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_null_argument/`.
    PossiblyNullArgument { param: String, fn_name: String },
    /// Emitted by `mir-analyzer/src/call/args.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_invalid_argument/`.
    PossiblyInvalidArgument {
        param: String,
        fn_name: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_null_property_fetch/`.
    PossiblyNullPropertyFetch { property: String },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_null_method_call/`.
    PossiblyNullMethodCall { method: String },
    /// Emitted by `mir-analyzer/src/expr/arrays.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_null_array_access/`.
    PossiblyNullArrayAccess,
    /// Emitted by `mir-analyzer/src/stmt/flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/nullable_return_statement/`.
    NullableReturnStatement { expected: String, actual: String },

    // --- Type mismatches ----------------------------------------------------
    /// Emitted by `mir-analyzer/src/stmt/flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_return_type/`.
    InvalidReturnType { expected: String, actual: String },
    /// Emitted by `mir-analyzer/src/stmt/flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/less_specific_return_statement/`.
    LessSpecificReturnStatement { expected: String, actual: String },
    /// Emitted by `mir-analyzer/src/call/args.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/`.
    InvalidArgument {
        param: String,
        fn_name: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/call/args/types.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_scalar_argument/`.
    InvalidScalarArgument {
        param: String,
        fn_name: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/call/callable.rs`.
    /// Fixtures: `tests/fixtures/by-kind/too_few_arguments/`.
    TooFewArguments {
        fn_name: String,
        expected: usize,
        actual: usize,
    },
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/too_many_arguments/`.
    TooManyArguments {
        fn_name: String,
        expected: usize,
        actual: usize,
    },
    /// Emitted by `mir-analyzer/src/call/args.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_named_argument/`.
    InvalidNamedArgument {
        fn_name: String,
        name: String,
        overwrites: bool,
    },
    /// Emitted when a function/method tagged `@no-named-arguments` is called with named args.
    /// Fixtures: `tests/fixtures/by-kind/invalid_named_argument/`.
    InvalidNamedArguments { fn_name: String },
    /// Emitted by `mir-analyzer/src/call/args.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_pass_by_reference/`.
    InvalidPassByReference { fn_name: String, param: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_property_fetch/bad_fetch.phpt`.
    InvalidPropertyFetch { ty: String },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_method_call/`.
    InvalidMethodCall { method: String, ty: String },
    /// Emitted by `mir-analyzer/src/expr/mod.rs` for an object used as `$obj->{$name}`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_member_name/`.
    InvalidMemberName { member: String, ty: String },
    /// Emitted by `mir-analyzer/src/diagnostics.rs` for `resource` used as a native type.
    /// Fixtures: `tests/fixtures/by-kind/native_resource_type/`.
    NativeResourceType { class: String },
    /// Emitted by `mir-analyzer/src/call/args.rs` for `f(...$x)` with a scalar or `null`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_unpack/`.
    InvalidUnpack {
        /// Empty before PHP 8.4, which does not name the type.
        ty: String,
    },
    /// Emitted by `mir-analyzer/src/expr/arrays.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_array_access/`.
    InvalidArrayAccess { ty: String },
    /// Emitted by `mir-analyzer/src/expr/arrays.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_invalid_array_access/`.
    PossiblyInvalidArrayAccess { ty: String },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_array_assignment/`.
    InvalidArrayAssignment { ty: String },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_property_assignment/`.
    InvalidPropertyAssignment {
        property: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_invalid_property_assignment/`.
    PossiblyNullPropertyAssignmentValue {
        property: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_invalid_property_assignment/`.
    PossiblyFalsePropertyAssignmentValue {
        property: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_invalid_property_assignment/`.
    PossiblyInvalidPropertyAssignmentValue {
        property: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/expr/casts.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_cast/`.
    InvalidCast { from: String, to: String },
    /// Emitted by `mir-analyzer/src/call/static_call.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_method/static_invocation*.phpt`.
    InvalidStaticInvocation { class: String, method: String },
    /// Emitted by `mir-analyzer/src/expr/binary.rs` and `unary.rs` for operations on
    /// non-numeric or non-bitwise-compatible operands.
    /// Fixtures: `tests/fixtures/by-kind/invalid_operand/`.
    InvalidOperand {
        op: String,
        left: String,
        right: String,
    },
    /// Emitted when a union-typed operand has some non-numeric/non-stringifiable members.
    /// Fixtures: `tests/fixtures/by-kind/invalid_operand/`.
    PossiblyInvalidOperand {
        op: String,
        left: String,
        right: String,
    },
    /// Emitted when a divisor operand could be null (potential division by zero).
    /// Fixtures: `tests/fixtures/by-kind/invalid_operand/`.
    PossiblyNullOperand { op: String, ty: String },
    /// Emitted when a divisor operand is DEFINITELY the literal `0` — an
    /// unconditional runtime `DivisionByZeroError`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_operand/`.
    DivisionByZero { op: String },
    /// Emitted when `yield from` is used with a non-iterable object (no Traversable).
    /// Fixtures: `tests/fixtures/by-kind/invalid_operand/`.
    RawObjectIteration { ty: String },
    /// Emitted when `yield from` might be used with a non-iterable object.
    /// Fixtures: `tests/fixtures/by-kind/invalid_operand/`.
    PossiblyRawObjectIteration { ty: String },
    /// `foreach` over a generator whose send type does not accept the `null` each step sends.
    /// Emitted by `mir-analyzer/src/stmt/control_flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_generator_iteration/`.
    InvalidGeneratorIteration { ty: String, send: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mismatching_docblock_return_type/`.
    MismatchingDocblockReturnType { declared: String, inferred: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mismatching_docblock_param_type/`.
    MismatchingDocblockParamType {
        param: String,
        declared: String,
        inferred: String,
    },
    /// Emitted by `@mir-check EXPR is TYPE` docblock directives (test-only —
    /// never raised by real analysis of user code). `var` is the checked
    /// expression's source text verbatim (e.g. `$x`, `$h->status`,
    /// `self::$prop`), already including any `$` it needs.
    /// Fixtures: `tests/fixtures/by-kind/type_check_mismatch/`.
    TypeCheckMismatch {
        var: String,
        expected: String,
        actual: String,
    },

    /// Emitted by `@trace $var` docblock annotation. Shows inferred type.
    /// Fixtures: `tests/fixtures/by-kind/trace/`.
    Trace { variable: String, type_info: String },

    // --- Array issues -------------------------------------------------------
    /// Emitted by `mir-analyzer/src/expr/arrays.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_array_offset/`.
    InvalidArrayOffset { expected: String, actual: String },
    /// Emitted by `mir-analyzer/src/expr/arrays.rs` when a TKeyedArray is accessed with
    /// a literal key that does not exist in the shape.
    /// Fixtures: `tests/fixtures/by-kind/invalid_array_offset/`.
    NonExistentArrayOffset { key: String },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/possibly_invalid_array_offset/`.
    PossiblyInvalidArrayOffset { expected: String, actual: String },
    /// Emitted by `mir-analyzer/src/expr/arrays.rs` when an array literal repeats
    /// the same key — the earlier entry is silently overwritten at runtime,
    /// almost always a copy-paste mistake.
    /// Fixtures: `tests/fixtures/by-kind/duplicate_array_key/`.
    DuplicateArrayKey { key: String },

    // --- Redundancy ---------------------------------------------------------
    /// Emitted by `mir-analyzer/src/stmt/control_flow.rs` and `mir-analyzer/src/expr/conditional.rs`.
    /// Fixtures: `tests/fixtures/by-kind/redundant_condition/`.
    RedundantCondition {
        always_true: bool,
        /// The branch that can never run (`then branch`, `else branch`, `loop body`); `None` when there is no such branch to name.
        unreachable: Option<String>,
    },
    /// Emitted by `mir-analyzer/src/expr/casts.rs`.
    /// Fixtures: `tests/fixtures/by-kind/redundant_cast/`.
    RedundantCast { from: String, to: String },
    /// Emitted by `mir-analyzer/src/stmt/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unnecessary_var_annotation/`.
    UnnecessaryVarAnnotation { var: String },
    /// Emitted by `mir-analyzer/src/stmt/control_flow.rs` and `mir-analyzer/src/expr/conditional.rs`.
    /// Fixtures: `tests/fixtures/by-kind/type_does_not_contain_type/`.
    TypeDoesNotContainType { left: String, right: String },
    /// Emitted by `mir-analyzer/src/stmt/control_flow.rs` and `mir-analyzer/src/expr/conditional.rs`.
    /// Fixtures: `tests/fixtures/by-kind/paradoxical_condition/`.
    ParadoxicalCondition { value: String },
    /// A docblock-declared type makes a subsequent assertion or comparison
    /// impossible (e.g. `assert($a < 4)` on a `@param int<5, max> $a`).
    /// Emitted by `mir-analyzer/src/narrowing.rs`.
    /// Fixtures: `tests/fixtures/by-kind/docblock_type_contradiction/`.
    DocblockTypeContradiction { expr: String, declared: String },
    /// A `===` or `!==` comparison between two types that can never be strictly
    /// equal — e.g. `$int === $string` or `$obj !== null` where `$obj` is a
    /// non-nullable typed value.
    /// Emitted by `mir-analyzer/src/expr/binary.rs`.
    /// Fixtures: `tests/fixtures/by-kind/impossible_identical_comparison/`.
    ImpossibleIdenticalComparison {
        op: String,
        left: String,
        right: String,
    },
    /// A `==` or `!=` comparison between two types that can never be loosely
    /// equal in PHP — e.g. `$obj == null`, `$arr == "foo"`, or a non-empty
    /// array `== false`.  PHP's type-juggling rules make these always false (or
    /// always true for `!=`), which almost certainly indicates a logic bug.
    /// Emitted by `mir-analyzer/src/expr/binary.rs`.
    /// Fixtures: `tests/fixtures/by-kind/impossible_loose_comparison/`.
    ImpossibleLooseComparison {
        op: String,
        left: String,
        right: String,
    },
    /// A `switch`/`match` arm that can never be reached given the subject's
    /// inferred type — most often a `gettype()` arm tested against a string
    /// that `gettype()` never returns (e.g. `case "int"` — it returns
    /// `"integer"`).
    /// Emitted by `mir-analyzer/src/stmt/control_flow.rs` and `mir-analyzer/src/expr/conditional.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unevaluated_code/`.
    UnevaluatedCode { reason: String },

    // --- Dead code ----------------------------------------------------------
    /// Emitted by `mir-analyzer/src/diagnostics.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_variable/`.
    UnusedVariable { name: String },
    /// Emitted by `mir-analyzer/src/diagnostics.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_param/`.
    UnusedParam { name: String },
    /// Emitted by `mir-analyzer/src/stmt/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unreachable_code/`.
    UnreachableCode,
    /// Emitted by `mir-analyzer/src/expr/conditional.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unreachable_code/`.
    UnhandledMatchCondition { detail: String },
    /// Emitted by `mir-analyzer/src/dead_code.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_method/`.
    UnusedMethod { class: String, method: String },
    /// Emitted by `mir-analyzer/src/dead_code.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_property/`.
    UnusedProperty { class: String, property: String },
    /// Emitted by `mir-analyzer/src/dead_code.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_function/`.
    UnusedFunction { name: String },
    /// Emitted by `mir-analyzer/src/diagnostics.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_foreach_value/`.
    UnusedForeachValue { name: String },
    /// Emitted by `mir-analyzer/src/dead_code.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_class/`.
    UnusedClass { class: String },
    /// Emitted by `mir-analyzer/src/dead_code.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unused_constant/`.
    UnusedConstant { class: String, constant: String },
    /// Emitted by `mir-analyzer/src/batch/mod.rs` when a `@psalm-suppress` /
    /// `@mir-suppress` / `@suppress` annotation does not match any actual issue.
    /// Fixtures: `tests/fixtures/by-kind/unused_suppress/`.
    UnusedSuppress { kind: String },

    /// Emitted by `mir-analyzer/src/call/args/types.rs`.
    /// Fixtures: `tests/fixtures/by-kind/argument_type_coercion/`.
    ArgumentTypeCoercion {
        param: String,
        fn_name: String,
        expected: String,
        actual: String,
    },

    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/property_type_coercion/`.
    PropertyTypeCoercion {
        property: String,
        expected: String,
        actual: String,
    },

    // --- Purity -------------------------------------------------------------
    /// Emitted when a @pure function assigns to a parameter's property.
    ImpurePropertyAssignment { property: String },
    /// Emitted when a @pure function calls an impure method on a parameter.
    ImpureMethodCall { method: String },
    /// Emitted when a @pure function uses a global variable.
    ImpureGlobalVariable { variable: String },
    /// Emitted when a @pure function uses a static variable.
    ImpureStaticVariable { variable: String },
    /// Emitted when a @pure function assigns to a class static property
    /// (`self::$x = ...`, `Foo::$x = ...`) — static properties are shared
    /// external state, same as a global variable.
    ImpureStaticPropertyAssignment { class: String, property: String },
    /// Emitted when a @pure function reads a class static property
    /// (`self::$x`, `Foo::$x`) — reading shared external state is just as
    /// non-deterministic across calls as writing it, mirroring
    /// `ImpureGlobalVariable`'s treatment of a superglobal read.
    ImpureStaticPropertyAccess { class: String, property: String },
    /// Emitted when a @pure function assigns to one of its own by-reference
    /// parameters (`function f(int &$x) { $x = 1; }`) — this mutates
    /// caller-visible state through the reference, a side effect @pure
    /// forbids just as much as a global/static-variable write.
    ImpureByRefAssignment { variable: String },
    /// Emitted by `mir-analyzer/src/call/function.rs` when a `@pure` function calls a
    /// non-pure named function.
    /// Fixtures: `tests/fixtures/by-kind/impure_function_call/`.
    ImpureFunctionCall { fn_name: String },
    /// Emitted when a non-constructor method of a `@psalm-immutable` class assigns to a
    /// `$this` property, or when ANY code writes to a property of an object whose class is
    /// `@psalm-immutable` (`receiver` is the rendered receiver expression — `$this` for the
    /// former, the actual receiver's source text, e.g. `$b`, for the latter).
    /// Fixtures: `tests/fixtures/by-kind/immutable_property_modification/`.
    ImmutablePropertyModification { receiver: String, property: String },

    // --- Readonly -----------------------------------------------------------
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/readonly_property_assignment/`.
    ReadonlyPropertyAssignment {
        class: String,
        property: String,
        unset: bool,
    },
    /// A second write to a readonly property in a scope where writes are
    /// otherwise allowed (the declaring constructor, or any method for a
    /// native `readonly` property) — PHP throws `Error: Cannot modify
    /// readonly property ... once initialized` on the second write.
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/readonly_property_already_initialized/`.
    ReadonlyPropertyAlreadyInitialized { class: String, property: String },

    // --- Inheritance --------------------------------------------------------
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unimplemented_abstract_method/`.
    UnimplementedAbstractMethod { class: String, method: String },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unimplemented_interface_method/`.
    UnimplementedInterfaceMethod {
        class: String,
        interface: String,
        method: String,
    },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/method_signature_mismatch/`.
    MethodSignatureMismatch {
        class: String,
        method: String,
        detail: String,
    },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/overridden_method_access/`.
    OverriddenMethodAccess {
        class: String,
        method: String,
        parent: String,
        visibility: String,
    },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/overridden_property_access/`.
    OverriddenPropertyAccess {
        class: String,
        property: String,
        parent: String,
        visibility: String,
    },
    /// Emitted by `mir-analyzer/src/class/overrides.rs`.
    /// Fixtures: `tests/fixtures/by-kind/property_type_redeclaration_mismatch/`.
    PropertyTypeRedeclarationMismatch {
        class: String,
        property: String,
        parent: String,
        expected: String,
        /// The parent is a get-only hook, so a subtype is enough.
        covariant: bool,
        /// PHP before 8.5 words an untyped parent as "must not be defined".
        before_php85: bool,
    },
    /// Emitted by `mir-analyzer/src/class/overrides.rs`.
    /// Fixtures: `tests/fixtures/by-kind/non_invariant_docblock_property_type/`.
    NonInvariantDocblockPropertyType {
        class: String,
        property: String,
        parent: String,
        expected: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/class/overrides.rs`.
    /// Fixtures: `tests/fixtures/by-kind/readonly_property_redeclaration_mismatch/`.
    ReadonlyPropertyRedeclarationMismatch {
        parent_class: String,
        class: String,
        property: String,
        /// True when the parent's property is readonly and the child drops it;
        /// false when the parent's property is non-readonly and the child adds it.
        parent_readonly: bool,
    },
    /// Emitted by `mir-analyzer/src/class/overrides.rs`.
    /// Fixtures: `tests/fixtures/by-kind/static_property_redeclaration_mismatch/`.
    StaticPropertyRedeclarationMismatch {
        parent_class: String,
        class: String,
        property: String,
        /// True when the parent's property is static and the child redeclares it as
        /// instance; false when the parent's is instance and the child redeclares it static.
        parent_static: bool,
    },
    /// A `readonly class` extends a non-readonly parent, or vice versa — PHP
    /// requires both sides of an extends relationship to agree on the
    /// whole-class `readonly` modifier.
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/readonly_class_extends_mismatch/`.
    ReadonlyClassExtendsMismatch {
        parent: String,
        child: String,
        /// True when the parent is readonly and the child isn't; false when
        /// the child is readonly and the parent isn't.
        parent_readonly: bool,
    },
    /// A native `readonly` property declaration carries a default value — a
    /// PHP fatal. (The sibling untyped-readonly-property fatal is already
    /// caught by the parser itself as a `CompileError`.)
    /// Emitted by `mir-analyzer/src/collector/class.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_readonly_property_declaration/`.
    InvalidReadonlyPropertyDeclaration { class: String, property: String },
    /// Emitted by `mir-analyzer/src/collector/enum.rs`.
    /// Fixtures: `tests/fixtures/by-kind/backed_enum_case_type_mismatch/`.
    BackedEnumCaseTypeMismatch {
        enum_name: String,
        case_name: String,
        expected: String,
        actual: String,
    },
    /// Two cases of a backed enum have the same value — a PHP fatal.
    /// Emitted by `mir-analyzer/src/collector/enum.rs`.
    /// Fixtures: `tests/fixtures/by-kind/duplicate_enum_case_value/`.
    DuplicateEnumCaseValue {
        enum_name: String,
        first_case: String,
        case_name: String,
    },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_method/direct_constructor_call*.phpt`.
    DirectConstructorCall { class: String },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_extend_class/`.
    InvalidExtendClass {
        parent: String,
        child: String,
        /// Set when the parent is not final but restricts its subtypes (`@phpstan-sealed`, `@phpstan-require-extends`).
        #[serde(default)]
        reason: Option<String>,
    },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/final_method_overridden/`.
    FinalMethodOverridden {
        class: String,
        method: String,
        parent: String,
    },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/abstract_instantiation/`.
    AbstractInstantiation { class: String },
    /// Emitted by `mir-analyzer/src/call/static_call.rs`.
    /// Fixtures: `tests/fixtures/by-kind/abstract_instantiation/prevent_abstract_method_call.phpt`.
    AbstractMethodCall { class: String, method: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/abstract_instantiation/interface_instantiation.phpt`.
    InterfaceInstantiation { class: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/abstract_instantiation/enum_instantiation.phpt`.
    EnumInstantiation { class: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/abstract_instantiation/trait_instantiation.phpt`.
    TraitInstantiation { class: String },
    /// A write creates an undeclared property on an enum or readonly class, which throws.
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/dynamic_property_creation/`.
    InvalidDynamicProperty { class: String, property: String },
    /// Emitted by `mir-analyzer/src/class/overrides.rs` when `#[Override]` is declared
    /// but no overridable parent method (or, from PHP 8.5, property) exists.
    /// `member` is `name()` for a method, `$name` for a property.
    /// Fixtures: `tests/fixtures/by-kind/invalid_override/`.
    InvalidOverride { class: String, member: String },

    // --- Security (taint) ---------------------------------------------------
    /// Emitted for a `@taint-sink` kind with no dedicated issue.
    /// Fixtures: `tests/fixtures/by-kind/tainted_input/`.
    TaintedInput { sink: String },
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_html/`.
    TaintedHtml,
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_sql/`.
    TaintedSql,
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_shell/`.
    TaintedShell,
    /// Emitted by `mir-analyzer/src/call/method.rs` when a tainted value reaches a
    /// `@taint-sink llm_prompt` annotated parameter.
    /// Fixtures: `tests/fixtures/by-kind/tainted_llm_prompt/`.
    TaintedLlmPrompt,
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_header/`.
    TaintedHeader,
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_cookie/`.
    TaintedCookie,
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_ssrf/`.
    TaintedSsrf,
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_ldap/`.
    TaintedLdap,
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_xpath/`.
    TaintedXpath,
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_callable/`.
    TaintedCallable,
    /// Emitted by `mir-analyzer/src/call/function.rs` for filesystem path arguments.
    /// Fixtures: `tests/fixtures/by-kind/tainted_file/`.
    TaintedFile,
    /// Emitted by `mir-analyzer/src/expr/mod.rs` for `include`/`require` paths.
    /// Fixtures: `tests/fixtures/by-kind/tainted_include/`.
    TaintedInclude,
    /// Emitted by `mir-analyzer/src/expr/mod.rs` for `eval()` code.
    /// Fixtures: `tests/fixtures/by-kind/tainted_eval/`.
    TaintedEval,
    /// Emitted by `mir-analyzer/src/call/function.rs` for `unserialize()` payloads.
    /// Fixtures: `tests/fixtures/by-kind/tainted_unserialize/`.
    TaintedUnserialize,

    /// `password_hash()` is called with options or input that weaken it.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insecure_password_hash/`.
    InsecurePasswordHash { reason: String },

    /// `openssl_encrypt()` or `openssl_decrypt()` is called with a broken cipher, a hardcoded key or IV, or an AEAD cipher without its tag.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/weak_cryptography/`.
    WeakCryptography { reason: String },

    /// Code turns off a session protection that PHP's secure defaults rely on, or takes the session ID from the request.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insecure_session_config/`.
    InsecureSessionConfig { reason: String },

    /// A session ID or a security token comes from a guessable random generator.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insecure_randomness/`.
    InsecureRandomness { context: String },

    /// User-controlled XML is parsed with flags that load external entities or lift libxml's size limits.
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_xml/`.
    TaintedXml,

    /// `unserialize()` of data that isn't a literal, without an `allowed_classes` restriction.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unsafe_unserialize/`.
    UnsafeUnserialize,

    /// A magic method that runs on unserialized objects passes one of its properties to a dangerous call.
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unserialize_gadget/`.
    UnserializeGadget { class: String, method: String },

    /// A parameter named like a password, secret, token or API key lacks `#[\SensitiveParameter]`.
    /// Emitted by `mir-analyzer/src/attributes.rs`.
    /// Fixtures: `tests/fixtures/by-kind/missing_sensitive_parameter/`.
    MissingSensitiveParameter { param: String },

    /// User input chooses which property, variable, session key or named argument a write sets.
    /// Emitted by `mir-analyzer/src/taint/sinks.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_mass_assignment/`.
    TaintedMassAssignment { target: String },

    /// User input becomes an argument of a program run without a shell and can pass it an option.
    /// Emitted by `mir-analyzer/src/taint/sinks.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_command_argument/`.
    TaintedCommandArgument,

    /// An `escapeshellarg()` result is wrapped in another pair of quotes in a shell command.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/quoted_shell_escape/`.
    QuotedShellEscape,

    /// An uploaded file is saved under the name the client sent, with no check of its extension or content.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unrestricted_file_upload/`.
    UnrestrictedFileUpload,

    /// An email body or outgoing request URL contains a value built from the `Host` header the client sent.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/host_header_injection/`.
    HostHeaderInjection { target: String },

    /// User input reaches a MongoDB `$where` clause, or may be an array in a MongoDB filter.
    /// Emitted by `mir-analyzer/src/taint/sinks.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_no_sql/`.
    TaintedNoSql,

    /// User input is compiled as a regular expression: catastrophic backtracking or a changed match.
    /// Emitted by `mir-analyzer/src/taint/sinks.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_regex/`.
    TaintedRegex,

    /// User input is written to the process environment, where it can switch the app's mode or inject `LD_PRELOAD`.
    /// Emitted by `mir-analyzer/src/taint/sinks.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_environment/`.
    TaintedEnvironment,

    /// Request data is bound into a `LIKE` pattern without escaping its `%` and `_` wildcards.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unescaped_like_wildcard/`.
    UnescapedLikeWildcard,

    /// A quote-escaping function's result is placed in SQL text outside quotes, where it escapes nothing.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/unquoted_sql_escape/`.
    UnquotedSqlEscape,

    /// An HTML-escaping function's result is placed where it doesn't stop markup or script:
    /// an attribute whose quotes it leaves raw, an unquoted attribute, or an event handler.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insufficient_html_escape/`.
    InsufficientHtmlEscape,

    /// A WordPress AJAX, admin-post or REST handler changes site state without a capability
    /// or nonce check, or a Laravel or Symfony action changes a record the URL selects without
    /// an authorization check. Opt-in (`--audit access-control`).
    /// Emitted by `mir-analyzer/src/frameworks/wordpress/access_control.rs` and
    /// `mir-analyzer/src/frameworks/controller_access.rs`.
    /// Fixtures: `tests/fixtures/by-kind/missing_authorization_check/`.
    MissingAuthorizationCheck {
        handler: String,
        missing: String,
        who: String,
    },

    /// Tainted data is passed to a call whose callee can't be resolved, so no sink or callee
    /// summary is checked behind it. Opt-in (`--audit taint-coverage`).
    /// Emitted by `mir-analyzer/src/taint/untraced.rs`.
    /// Fixtures: `tests/fixtures/by-kind/untraced_taint/`.
    UntracedTaint { call: String, reason: String },

    /// User input is written as a CSV field that a spreadsheet may run as a formula.
    /// Emitted by `mir-analyzer/src/taint/sinks.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_csv/`.
    TaintedCsv,

    /// User input reaches a log message, where a line break forges log entries.
    /// Emitted by `mir-analyzer/src/taint/sinks.rs`.
    /// Fixtures: `tests/fixtures/by-kind/tainted_log/`.
    TaintedLog,

    /// A size, count or duration from the request reaches a builtin whose cost grows with it.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/resource_exhaustion/`.
    ResourceExhaustion { function: String },

    /// A condition decides on a client IP taken from `X-Forwarded-For`, `Client-IP` or `X-Real-IP`.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/spoofable_client_ip/`.
    SpoofableClientIp,

    /// A `header('Location: ...')` redirect is followed by output on a path with no `exit`.
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/code_after_redirect/`.
    CodeAfterRedirect,

    /// A security check treats a function's error result as success.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insecure_check_result/`.
    InsecureCheckResult { reason: String },

    /// `ldap_bind()` takes a password from the request that isn't checked to be non-empty.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/ldap_anonymous_bind/`.
    LdapAnonymousBind,

    /// `chmod()` or `umask()` with a literal value leaves files writable by every user.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insecure_file_permissions/`.
    InsecureFilePermissions { reason: String },

    /// A password, key or token is written in the source code.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/hardcoded_credential/`.
    HardcodedCredential { what: String },

    /// `Access-Control-Allow-Origin` echoes the request's `Origin` header unchecked while credentials are allowed.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insecure_cors/`.
    InsecureCors,

    /// `mt_srand()` or `srand()` gets a literal or clock-based seed.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/predictable_seed/`.
    PredictableSeed { function: String },

    /// Code passed to `eval()` or a function called by name comes out of a decoder such as `base64_decode()`.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/obfuscated_code/`.
    ObfuscatedCode,

    /// A curl or stream context option turns off checking the server's TLS certificate or host name.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/insecure_tls/`.
    InsecureTls { reason: String },

    /// A `hash_hmac()` digest or a stored secret is compared with `==` or `===` instead of `hash_equals()`.
    /// Emitted by `mir-analyzer/src/security.rs`.
    /// Fixtures: `tests/fixtures/by-kind/timing_unsafe_comparison/`.
    TimingUnsafeComparison { what: String },

    // --- Generics -----------------------------------------------------------
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_template_param/`.
    InvalidTemplateParam {
        name: String,
        expected_bound: String,
        actual: String,
    },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/shadowed_template_param/`.
    ShadowedTemplateParam { name: String },
    /// A method annotated `@if-this-is X<Y>` was called on a receiver whose
    /// type does not satisfy that constraint.
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/if_this_is_mismatch/`.
    IfThisIsMismatch {
        class: String,
        method: String,
        expected: String,
        actual: String,
    },

    // --- Other --------------------------------------------------------------
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_call/`.
    DeprecatedCall {
        name: String,
        message: Option<Arc<str>>,
    },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_property/deprecated_property_*.phpt`.
    DeprecatedProperty {
        class: String,
        property: String,
        message: Option<Arc<str>>,
    },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_call/deprecated_class_const_fetch*.phpt`.
    DeprecatedConstant {
        class: String,
        constant: String,
        message: Option<Arc<str>>,
    },
    /// An optional parameter before a required one, which PHP deprecates from 8.0; the
    /// message follows the target version.
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/optional_parameter_before_required/`.
    OptionalParameterBeforeRequired { message: String },
    /// A typed parameter made nullable only by its `null` default (`int $a = null`), which
    /// PHP deprecates from 8.4.
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/implicitly_nullable_parameter/`.
    ImplicitlyNullableParameter { message: String },
    /// A declaration or statement form PHP deprecates at compile time, with PHP's message.
    /// Emitted by `mir-analyzer/src/body_analysis/deprecated_syntax.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_syntax/`.
    DeprecatedSyntax { message: String },
    /// A write creates an undeclared property, which PHP deprecates from 8.2.
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/dynamic_property_creation/`.
    DynamicPropertyCreation { class: String, property: String },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_interface/`.
    DeprecatedInterface {
        name: String,
        message: Option<Arc<str>>,
    },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_trait/`.
    DeprecatedTrait {
        name: String,
        message: Option<Arc<str>>,
    },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_method_call/`.
    DeprecatedMethodCall {
        class: String,
        method: String,
        message: Option<Arc<str>>,
    },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_method/`.
    DeprecatedMethod {
        class: String,
        method: String,
        message: Option<Arc<str>>,
    },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/deprecated_class/`.
    DeprecatedClass {
        name: String,
        message: Option<Arc<str>>,
    },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/internal_method/`.
    InternalMethod { class: String, method: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/missing_return_type/`.
    MissingReturnType { fn_name: String },
    /// Emitted by `mir-analyzer/src/expr/closures.rs`.
    /// Fixtures: `tests/fixtures/by-kind/missing_closure_return_type/`.
    MissingClosureReturnType,
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/missing_param_type/`.
    MissingParamType { fn_name: String, param: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/missing_param_type/` (property variants).
    MissingPropertyType { class: String, property: String },
    /// Emitted by `mir-analyzer/src/stmt/flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_throw/`.
    InvalidThrow { ty: String },
    /// Emitted by `mir-analyzer/src/stmt/control_flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_catch/`.
    InvalidCatch { ty: String },
    /// Emitted by `mir-analyzer/src/stmt/control_flow.rs` when a `catch` type is a
    /// subtype of (or identical to) a type already caught by an earlier `catch`
    /// clause on the same `try` — the later block can never run.
    /// Fixtures: `tests/fixtures/by-kind/invalid_catch/`.
    UnreachableCatch { ty: String, shadowed_by: String },
    /// Emitted by `mir-analyzer/src/stmt/flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/missing_throws_docblock/`.
    MissingThrowsDocblock { class: String },
    /// `@throws` declares an exception class that does not exist in the
    /// workspace — the class the docblock promises to raise never was.
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_throws_docblock/`.
    UndefinedThrowsDocblock { name: String },
    /// Emitted by `mir-analyzer/src/stmt/expressions.rs`.
    /// Fixtures: `tests/fixtures/by-kind/implicit_to_string_cast/`.
    ImplicitToStringCast { class: String },
    /// Emitted by `mir-analyzer/src/call/args.rs`.
    /// Fixtures: `tests/fixtures/by-kind/implicit_float_to_int_cast/`.
    ImplicitFloatToIntCast { from: String },
    /// Emitted by `mir-analyzer/src/parser/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/parse_error/`.
    ParseError {
        message: String,
        /// The parser's stable kebab-case identifier, e.g. `version-too-low`.
        code: String,
    },
    /// Emitted by `mir-analyzer/src/parser/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/compile_error/`.
    CompileError {
        message: String,
        /// The parser's stable kebab-case identifier, e.g. `magic-method-static`.
        code: String,
    },
    /// Emitted by `mir-analyzer/src/collector/annotation.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_docblock/`.
    InvalidDocblock { message: String },
    /// A docblock type is invalid. Not currently emitted; kept for configuration compatibility.
    InvalidDocblockType { message: String },
    /// Emitted by `mir-analyzer/src/call/args/types.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_argument/`.
    MixedArgument { param: String, fn_name: String },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs` and `mir-analyzer/src/stmt/control_flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_assignment/`.
    MixedAssignment { var: String },
    /// Emitted by `mir-analyzer/src/call/method.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_method_call/`.
    MixedMethodCall { method: String },
    /// Emitted when a PHP reference assignment is used (e.g. `$b = &$arr[$x]`).
    /// Fixtures: `tests/fixtures/by-kind/unsupported_reference_usage/`.
    UnsupportedReferenceUsage,
    /// Emitted when a property is accessed on an interface that has `@seal-properties`
    /// but the property is not declared with `@property`/`@property-read`/`@property-write`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_property/magic_interface_*.phpt`.
    NoInterfaceProperties { property: String },
    /// Emitted when a class referenced only in a docblock (`@return`, `@param`, etc.)
    /// does not exist.
    /// Fixtures: `tests/fixtures/by-kind/mixed_clone/missing_class.phpt`.
    UndefinedDocblockClass { name: String },
    /// Emitted when a class with non-nullable uninitialized properties has no constructor.
    /// Fixtures: `tests/fixtures/by-kind/missing_constructor/`.
    MissingConstructor { class: String },
    /// Emitted when the constructor has a reachable exit path that doesn't
    /// assign a native-typed, non-nullable, default-less property declared
    /// directly on the class — reading it afterward throws PHP's "must not
    /// be accessed before initialization". Scoped to the class's own
    /// properties only (a property inherited from a parent class is that
    /// parent's own constructor's concern) and abstains entirely if the
    /// constructor calls out to any method/function that could have
    /// initialized the property on its behalf, to avoid flagging common
    /// delegating-init patterns it can't see into.
    /// Emitted by `mir-analyzer/src/body_analysis/classes.rs`.
    /// Fixtures: `tests/fixtures/by-kind/property_possibly_uninitialized/`.
    PropertyPossiblyUninitialized { class: String, property: String },
    /// Emitted by `mir-analyzer/src/call/function.rs` when a dynamic call target is mixed.
    /// Fixtures: `tests/fixtures/by-kind/mixed_function_call/`.
    MixedFunctionCall,
    /// Emitted by `mir-analyzer/src/stmt/flow.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_return_statement/`.
    MixedReturnStatement { declared: String },
    /// Emitted by `mir-analyzer/src/expr/objects.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_property_fetch/`.
    MixedPropertyFetch { property: String },
    /// Emitted by `mir-analyzer/src/expr/assignment.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_property_assignment/`.
    MixedPropertyAssignment { property: String },
    /// Emitted by `mir-analyzer/src/expr/arrays.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_array_access/`.
    MixedArrayAccess,
    /// Emitted by `mir-analyzer/src/expr/arrays.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_array_offset/`.
    MixedArrayOffset,
    /// Emitted by `mir-analyzer/src/expr/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_clone/`.
    MixedClone,
    /// `clone` of a value that is definitely not an object (e.g. `int`, `string`),
    /// of an enum, or of an object whose private `__clone()` is out of scope.
    /// Emitted by `mir-analyzer/src/expr/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_clone/`, `tests/fixtures/by-kind/invalid_clone/`.
    InvalidClone { ty: String, reason: CloneFailure },
    /// `clone` of a union where some members are not objects (e.g. `int|Exception`).
    /// Emitted by `mir-analyzer/src/expr/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/mixed_clone/`.
    PossiblyInvalidClone { ty: String },
    /// A `__toString` method that does not return a `string`.
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/implicit_to_string_cast/`.
    InvalidToString { class: String },
    /// Emitted by `mir-analyzer/src/class/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/circular_inheritance/`.
    CircularInheritance { class: String },

    // --- Trait constraints --------------------------------------------------
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_trait_use/`.
    InvalidTraitUse { trait_name: String, reason: String },
    /// Emitted by `mir-analyzer/src/expr/mod.rs` and `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_operand/` (var_dump, shell_exec, backtick).
    ForbiddenCode { message: String },

    // --- Attribute validation -----------------------------------------------
    /// Emitted by `mir-analyzer/src/attributes.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_attribute/`.
    InvalidAttribute { message: String },
    /// Emitted by `mir-analyzer/src/attributes.rs`.
    /// Fixtures: `tests/fixtures/by-kind/undefined_class/missing_attribute_on_*.phpt`.
    UndefinedAttributeClass { name: String },

    // --- Case sensitivity (PHP 8.6 deprecation) -----------------------------
    /// Emitted by `mir-analyzer/src/call/function.rs`.
    /// Fixtures: `tests/fixtures/by-kind/wrong_case_function/`.
    WrongCaseFunction { used: String, canonical: String },
    /// Emitted by `mir-analyzer/src/call/method.rs` and `src/call/static_call.rs`.
    /// Fixtures: `tests/fixtures/by-kind/wrong_case_method/`.
    WrongCaseMethod {
        class: String,
        used: String,
        canonical: String,
    },
    /// Emitted by `mir-analyzer/src/expr/objects.rs` and `src/call/static_call.rs`.
    /// Fixtures: `tests/fixtures/by-kind/wrong_case_class/`.
    WrongCaseClass { used: String, canonical: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/class_redefinition*.phpt`.
    DuplicateClass { name: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/interface_redefinition*.phpt`.
    DuplicateInterface { name: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/trait_redefinition*.phpt`.
    DuplicateTrait { name: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/enum_redefinition*.phpt`.
    DuplicateEnum { name: String },
    /// Emitted by `mir-analyzer/src/body_analysis/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/invalid_argument/function_redefinition*.phpt`.
    DuplicateFunction { name: String },

    // --- Compile-time warnings ----------------------------------------------
    /// A `use` of a single-segment name with no alias outside any namespace —
    /// PHP warns that it has no effect.
    /// Emitted by `mir-analyzer/src/collector/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/use_statement_has_no_effect/`.
    UseStatementHasNoEffect { name: String },
    /// A method other than the constructor is declared both `private` and
    /// `final` — PHP warns since a private method is never overridden.
    /// Emitted by `mir-analyzer/src/collector/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/private_final_method/`.
    PrivateFinalMethod { class: String, method: String },
    /// A magic method PHP calls from outside the class (`__get`, `__call`,
    /// `__toString`, ...) is not public — PHP warns.
    /// Emitted by `mir-analyzer/src/collector/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/non_public_magic_method/`.
    NonPublicMagicMethod { class: String, method: String },
    /// The result of a `#[\NoDiscard]` function or method is discarded (PHP 8.5+ warning).
    /// Emitted by `mir-analyzer/src/expr/mod.rs`.
    /// Fixtures: `tests/fixtures/by-kind/no_discard_return_ignored/`.
    NoDiscardReturnIgnored {
        /// `function name` or `method Class::name`.
        callee: String,
        message: Option<String>,
    },
    /// The analyzer panicked on this file; its other issues are missing.
    /// Emitted by `mir-analyzer/src/batch/run.rs`.
    AnalyzerError { message: String },

    // --- Plugins --------------------------------------------------------------
    /// Raised by a registered plugin (mir-plugin). `name` is the plugin's own
    /// issue identifier, used for display and suppression matching.
    PluginIssue { name: String, message: String },
}

fn append_deprecation_message(base: String, message: &Option<Arc<str>>) -> String {
    match message.as_deref().filter(|m| !m.is_empty()) {
        Some(msg) => format!("{base}: {msg}"),
        None => base,
    }
}

impl IssueKind {
    /// Diagnostics claiming a condition always (or never) holds.
    pub fn is_constant_condition(&self) -> bool {
        matches!(
            self,
            IssueKind::RedundantCondition { .. }
                | IssueKind::ImpossibleIdenticalComparison { .. }
                | IssueKind::ImpossibleLooseComparison { .. }
                | IssueKind::TypeDoesNotContainType { .. }
                | IssueKind::DocblockTypeContradiction { .. }
                | IssueKind::ParadoxicalCondition { .. }
        )
    }

    /// Default severity for this issue kind.
    pub fn default_severity(&self) -> Severity {
        match self {
            // Errors (always blocking)
            IssueKind::NonStaticSelfCall { .. }
            | IssueKind::DirectConstructorCall { .. }
            | IssueKind::InvalidScope { .. }
            | IssueKind::UndefinedVariable { .. }
            | IssueKind::UndefinedFunction { .. }
            | IssueKind::UndefinedMethod { .. }
            | IssueKind::UndefinedClass { .. }
            | IssueKind::NotAnInterface { .. }
            | IssueKind::UndefinedConstant { .. }
            | IssueKind::InaccessibleClassConstant { .. }
            | IssueKind::InaccessibleProperty { .. }
            | IssueKind::InvalidReturnType { .. }
            | IssueKind::InvalidArgument { .. }
            | IssueKind::InvalidUnpack { .. }
            | IssueKind::TooFewArguments { .. }
            | IssueKind::TooManyArguments { .. }
            | IssueKind::InvalidNamedArgument { .. }
            | IssueKind::InvalidNamedArguments { .. }
            | IssueKind::InvalidPassByReference { .. }
            | IssueKind::InvalidThrow { .. }
            | IssueKind::InvalidCatch { .. }
            | IssueKind::InvalidStaticInvocation { .. }
            | IssueKind::UnimplementedAbstractMethod { .. }
            | IssueKind::UnimplementedInterfaceMethod { .. }
            | IssueKind::MethodSignatureMismatch { .. }
            | IssueKind::InvalidExtendClass { .. }
            | IssueKind::FinalMethodOverridden { .. }
            | IssueKind::OverriddenMethodAccess { .. }
            | IssueKind::OverriddenPropertyAccess { .. }
            | IssueKind::AbstractInstantiation { .. }
            | IssueKind::AbstractMethodCall { .. }
            | IssueKind::InterfaceInstantiation { .. }
            | IssueKind::EnumInstantiation { .. }
            | IssueKind::TraitInstantiation { .. }
            | IssueKind::InvalidDynamicProperty { .. }
            | IssueKind::InvalidOverride { .. }
            | IssueKind::InvalidTemplateParam { .. }
            | IssueKind::ReadonlyPropertyAssignment { .. }
            | IssueKind::ReadonlyPropertyAlreadyInitialized { .. }
            | IssueKind::ParseError { .. }
            | IssueKind::CompileError { .. }
            | IssueKind::AnalyzerError { .. }
            | IssueKind::TaintedInput { .. }
            | IssueKind::TaintedHtml
            | IssueKind::TaintedSql
            | IssueKind::TaintedShell
            | IssueKind::TaintedLlmPrompt
            | IssueKind::TaintedHeader
            | IssueKind::TaintedCookie
            | IssueKind::TaintedSsrf
            | IssueKind::TaintedLdap
            | IssueKind::TaintedXpath
            | IssueKind::TaintedCallable
            | IssueKind::TaintedFile
            | IssueKind::TaintedInclude
            | IssueKind::TaintedEval
            | IssueKind::TaintedUnserialize
            | IssueKind::TaintedXml
            | IssueKind::TaintedLog
            | IssueKind::TaintedCsv
            | IssueKind::TaintedNoSql
            | IssueKind::TaintedRegex
            | IssueKind::TaintedEnvironment
            | IssueKind::TaintedCommandArgument
            | IssueKind::TaintedMassAssignment { .. }
            | IssueKind::CircularInheritance { .. }
            | IssueKind::InvalidTraitUse { .. }
            | IssueKind::UndefinedTrait { .. }
            | IssueKind::TraitConstantAccessedDirectly { .. }
            | IssueKind::UndefinedTraitAliasMethod { .. }
            | IssueKind::InvalidClone { .. }
            | IssueKind::InvalidToString { .. }
            | IssueKind::TypeCheckMismatch { .. }
            | IssueKind::PropertyTypeRedeclarationMismatch { .. }
            | IssueKind::ReadonlyPropertyRedeclarationMismatch { .. }
            | IssueKind::StaticPropertyRedeclarationMismatch { .. }
            | IssueKind::ReadonlyClassExtendsMismatch { .. }
            | IssueKind::InvalidReadonlyPropertyDeclaration { .. }
            | IssueKind::BackedEnumCaseTypeMismatch { .. }
            | IssueKind::DuplicateEnumCaseValue { .. }
            | IssueKind::DivisionByZero { .. }
            | IssueKind::InvalidMemberName { .. }
            | IssueKind::NativeResourceType { .. }
            | IssueKind::ParentNotFound => Severity::Error,
            IssueKind::Trace { .. } => Severity::Info,

            // Warnings (shown at default error level)
            IssueKind::NullArgument { .. }
            | IssueKind::NullPropertyFetch { .. }
            | IssueKind::NullMethodCall { .. }
            | IssueKind::NullArrayAccess
            | IssueKind::NullableReturnStatement { .. }
            | IssueKind::InvalidPropertyFetch { .. }
            | IssueKind::InvalidMethodCall { .. }
            | IssueKind::InvalidArrayAccess { .. }
            | IssueKind::InvalidArrayAssignment { .. }
            | IssueKind::InvalidPropertyAssignment { .. }
            | IssueKind::InvalidArrayOffset { .. }
            | IssueKind::NonExistentArrayOffset { .. }
            | IssueKind::PossiblyInvalidArrayOffset { .. }
            | IssueKind::UndefinedProperty { .. }
            | IssueKind::InvalidOperand { .. }
            | IssueKind::InvalidScalarArgument { .. }
            | IssueKind::ImplicitToStringCast { .. }
            | IssueKind::ImplicitFloatToIntCast { .. }
            | IssueKind::UnusedVariable { .. }
            | IssueKind::UnusedForeachValue { .. }
            | IssueKind::ImpurePropertyAssignment { .. }
            | IssueKind::ImpureMethodCall { .. }
            | IssueKind::ImpureGlobalVariable { .. }
            | IssueKind::ImpureStaticVariable { .. }
            | IssueKind::ImpureStaticPropertyAssignment { .. }
            | IssueKind::ImpureStaticPropertyAccess { .. }
            | IssueKind::ImpureFunctionCall { .. }
            | IssueKind::ImpureByRefAssignment { .. }
            | IssueKind::ImmutablePropertyModification { .. }
            | IssueKind::UnsupportedReferenceUsage
            | IssueKind::ParadoxicalCondition { .. }
            | IssueKind::UnhandledMatchCondition { .. }
            | IssueKind::InvalidStringClass { .. }
            | IssueKind::ImpossibleIdenticalComparison { .. }
            | IssueKind::ImpossibleLooseComparison { .. }
            | IssueKind::DuplicateArrayKey { .. }
            | IssueKind::ForbiddenCode { .. }
            | IssueKind::UndefinedThrowsDocblock { .. }
            | IssueKind::InvalidDocblockType { .. }
            | IssueKind::UseStatementHasNoEffect { .. }
            | IssueKind::PrivateFinalMethod { .. }
            | IssueKind::NonPublicMagicMethod { .. }
            | IssueKind::InsecurePasswordHash { .. }
            | IssueKind::WeakCryptography { .. }
            | IssueKind::InsecureSessionConfig { .. }
            | IssueKind::InsecureRandomness { .. }
            | IssueKind::UnsafeUnserialize
            | IssueKind::UnserializeGadget { .. }
            | IssueKind::MissingSensitiveParameter { .. }
            | IssueKind::QuotedShellEscape
            | IssueKind::UnrestrictedFileUpload
            | IssueKind::HostHeaderInjection { .. }
            | IssueKind::ResourceExhaustion { .. }
            | IssueKind::SpoofableClientIp
            | IssueKind::CodeAfterRedirect
            | IssueKind::InsecureCheckResult { .. }
            | IssueKind::LdapAnonymousBind
            | IssueKind::InsecureFilePermissions { .. }
            | IssueKind::HardcodedCredential { .. }
            | IssueKind::InsecureCors
            | IssueKind::PredictableSeed { .. }
            | IssueKind::ObfuscatedCode
            | IssueKind::InsecureTls { .. }
            | IssueKind::TimingUnsafeComparison { .. }
            | IssueKind::UnescapedLikeWildcard
            | IssueKind::UnquotedSqlEscape
            | IssueKind::InsufficientHtmlEscape
            | IssueKind::MissingAuthorizationCheck { .. }
            | IssueKind::UntracedTaint { .. }
            | IssueKind::NoDiscardReturnIgnored { .. } => Severity::Warning,

            // PossiblyUndefined: shown at default error level (same as Warning)
            IssueKind::PossiblyUndefinedVariable { .. } => Severity::Warning,

            // Possibly-null / possibly-invalid (only shown in strict mode, level ≥ 7)
            IssueKind::PossiblyNullArgument { .. }
            | IssueKind::PossiblyInvalidArgument { .. }
            | IssueKind::PossiblyNullPropertyFetch { .. }
            | IssueKind::PossiblyNullMethodCall { .. }
            | IssueKind::PossiblyUndefinedMethod { .. }
            | IssueKind::PossiblyNullArrayAccess
            | IssueKind::PossiblyInvalidArrayAccess { .. }
            | IssueKind::PossiblyInvalidClone { .. }
            | IssueKind::PossiblyInvalidOperand { .. }
            | IssueKind::PossiblyNullOperand { .. }
            | IssueKind::PossiblyRawObjectIteration { .. }
            | IssueKind::InvalidGeneratorIteration { .. }
            | IssueKind::PossiblyNullPropertyAssignmentValue { .. }
            | IssueKind::PossiblyFalsePropertyAssignmentValue { .. }
            | IssueKind::PossiblyInvalidPropertyAssignmentValue { .. } => Severity::Info,

            IssueKind::RawObjectIteration { .. } => Severity::Warning,

            // Info
            IssueKind::RedundantCondition { .. }
            | IssueKind::RedundantCast { .. }
            | IssueKind::UnnecessaryVarAnnotation { .. }
            | IssueKind::TypeDoesNotContainType { .. }
            | IssueKind::DocblockTypeContradiction { .. }
            | IssueKind::UnevaluatedCode { .. }
            | IssueKind::IfThisIsMismatch { .. }
            | IssueKind::UnusedParam { .. }
            | IssueKind::UnreachableCode
            | IssueKind::UnreachableCatch { .. }
            | IssueKind::UnusedMethod { .. }
            | IssueKind::UnusedProperty { .. }
            | IssueKind::UnusedFunction { .. }
            | IssueKind::UnusedClass { .. }
            | IssueKind::UnusedConstant { .. }
            | IssueKind::UnusedSuppress { .. }
            | IssueKind::ArgumentTypeCoercion { .. }
            | IssueKind::PropertyTypeCoercion { .. }
            | IssueKind::LessSpecificReturnStatement { .. }
            | IssueKind::DeprecatedCall { .. }
            | IssueKind::DeprecatedProperty { .. }
            | IssueKind::DeprecatedConstant { .. }
            | IssueKind::OptionalParameterBeforeRequired { .. }
            | IssueKind::ImplicitlyNullableParameter { .. }
            | IssueKind::DeprecatedSyntax { .. }
            | IssueKind::DynamicPropertyCreation { .. }
            | IssueKind::DeprecatedInterface { .. }
            | IssueKind::DeprecatedTrait { .. }
            | IssueKind::DeprecatedMethodCall { .. }
            | IssueKind::DeprecatedMethod { .. }
            | IssueKind::DeprecatedClass { .. }
            | IssueKind::InternalMethod { .. }
            | IssueKind::MissingReturnType { .. }
            | IssueKind::MissingClosureReturnType
            | IssueKind::MissingParamType { .. }
            | IssueKind::MissingPropertyType { .. }
            | IssueKind::MismatchingDocblockReturnType { .. }
            | IssueKind::MismatchingDocblockParamType { .. }
            | IssueKind::InvalidDocblock { .. }
            | IssueKind::InvalidCast { .. }
            | IssueKind::MixedArgument { .. }
            | IssueKind::MixedAssignment { .. }
            | IssueKind::MixedMethodCall { .. }
            | IssueKind::NoInterfaceProperties { .. }
            | IssueKind::UndefinedDocblockClass { .. }
            | IssueKind::MissingConstructor { .. }
            | IssueKind::PropertyPossiblyUninitialized { .. }
            | IssueKind::MixedFunctionCall
            | IssueKind::MixedReturnStatement { .. }
            | IssueKind::MixedPropertyFetch { .. }
            | IssueKind::MixedPropertyAssignment { .. }
            | IssueKind::MixedArrayAccess
            | IssueKind::MixedArrayOffset
            | IssueKind::MixedClone
            | IssueKind::ShadowedTemplateParam { .. }
            | IssueKind::MissingThrowsDocblock { .. }
            | IssueKind::WrongCaseFunction { .. }
            | IssueKind::WrongCaseMethod { .. }
            | IssueKind::WrongCaseClass { .. }
            | IssueKind::InvalidAttribute { .. }
            | IssueKind::UndefinedAttributeClass { .. }
            | IssueKind::NonInvariantDocblockPropertyType { .. } => Severity::Info,
            IssueKind::DuplicateClass { .. }
            | IssueKind::DuplicateInterface { .. }
            | IssueKind::DuplicateTrait { .. }
            | IssueKind::DuplicateEnum { .. }
            | IssueKind::DuplicateFunction { .. } => Severity::Error,
            // Plugins pick their own severity per issue; Error is only the
            // fallback when none was set.
            IssueKind::PluginIssue { .. } => Severity::Error,
        }
    }

    /// Stable error code (e.g. `"MIR0005"`).
    ///
    /// Codes are assigned in bands by category and are part of the public API:
    /// once a code ships, it must never be reused for a different issue kind.
    /// New variants take the next free slot in their band; obsolete variants
    /// retire their code (the slot stays burnt). Bands have headroom for growth.
    ///
    /// Bands:
    ///
    /// | Range         | Category                        |
    /// |---------------|---------------------------------|
    /// | 0001 – 0099   | Undefined symbols               |
    /// | 0100 – 0199   | Nullability                     |
    /// | 0200 – 0299   | Type mismatches                 |
    /// | 0300 – 0399   | Array / offset                  |
    /// | 0400 – 0499   | Redundancy                      |
    /// | 0500 – 0599   | Dead code                       |
    /// | 0600 – 0699   | Readonly                        |
    /// | 0700 – 0799   | Inheritance                     |
    /// | 0800 – 0899   | Security (taint)                |
    /// | 0900 – 0999   | Generics                        |
    /// | 1000 – 1099   | Deprecation / internal          |
    /// | 1100 – 1199   | Missing types / docblocks       |
    /// | 1200 – 1299   | Mixed                           |
    /// | 1300 – 1399   | Trait                           |
    /// | 1400 – 1499   | Parse                           |
    /// | 1500 – 1599   | Other                           |
    /// | 1600 – 1699   | Attribute / duplicate declarations |
    /// | 1700 – 1799   | Purity                          |
    pub fn code(&self) -> &'static str {
        match self {
            // Undefined (0001-0099)
            IssueKind::NonStaticSelfCall { .. } => "MIR0216",
            IssueKind::DirectConstructorCall { .. } => "MIR0217",
            IssueKind::InvalidScope { .. } => "MIR0001",
            IssueKind::UndefinedVariable { .. } => "MIR0002",
            IssueKind::UndefinedFunction { .. } => "MIR0003",
            IssueKind::UndefinedMethod { .. } => "MIR0004",
            IssueKind::PossiblyUndefinedMethod { .. } => "MIR0015",
            IssueKind::InvalidDynamicProperty { .. } => "MIR0016",
            IssueKind::UndefinedClass { .. } => "MIR0005",
            IssueKind::UndefinedProperty { .. } => "MIR0006",
            IssueKind::UndefinedConstant { .. } => "MIR0007",
            IssueKind::InaccessibleClassConstant { .. } => "MIR0011",
            IssueKind::InaccessibleProperty { .. } => "MIR0014",
            IssueKind::TraitConstantAccessedDirectly { .. } => "MIR0012",
            IssueKind::UndefinedTraitAliasMethod { .. } => "MIR0013",
            IssueKind::PossiblyUndefinedVariable { .. } => "MIR0008",
            IssueKind::UndefinedTrait { .. } => "MIR0009",
            IssueKind::ParentNotFound => "MIR0010",

            // Nullability (0100-0199)
            IssueKind::NullArgument { .. } => "MIR0100",
            IssueKind::NullPropertyFetch { .. } => "MIR0101",
            IssueKind::NullMethodCall { .. } => "MIR0102",
            IssueKind::NullArrayAccess => "MIR0103",
            IssueKind::PossiblyNullArgument { .. } => "MIR0104",
            IssueKind::PossiblyInvalidArgument { .. } => "MIR0105",
            IssueKind::PossiblyNullPropertyFetch { .. } => "MIR0106",
            IssueKind::PossiblyNullMethodCall { .. } => "MIR0107",
            IssueKind::PossiblyNullArrayAccess => "MIR0108",
            IssueKind::NullableReturnStatement { .. } => "MIR0109",
            IssueKind::LessSpecificReturnStatement { .. } => "MIR0110",

            // Type mismatches (0200-0299)
            IssueKind::InvalidReturnType { .. } => "MIR0200",
            IssueKind::InvalidArgument { .. } => "MIR0201",
            IssueKind::InvalidScalarArgument { .. } => "MIR0238",
            IssueKind::TooFewArguments { .. } => "MIR0202",
            IssueKind::TooManyArguments { .. } => "MIR0203",
            IssueKind::InvalidNamedArgument { .. } => "MIR0204",
            IssueKind::InvalidNamedArguments { .. } => "MIR0224",
            IssueKind::InvalidPassByReference { .. } => "MIR0205",
            IssueKind::InvalidPropertyFetch { .. } => "MIR0218",
            IssueKind::InvalidArrayAccess { .. } => "MIR0219",
            IssueKind::PossiblyInvalidArrayAccess { .. } => "MIR0227",
            IssueKind::InvalidArrayAssignment { .. } => "MIR0220",
            IssueKind::InvalidPropertyAssignment { .. } => "MIR0206",
            IssueKind::PossiblyNullPropertyAssignmentValue { .. } => "MIR0232",
            IssueKind::PossiblyFalsePropertyAssignmentValue { .. } => "MIR0233",
            IssueKind::PossiblyInvalidPropertyAssignmentValue { .. } => "MIR0234",
            IssueKind::InvalidCast { .. } => "MIR0207",
            IssueKind::InvalidStaticInvocation { .. } => "MIR0215",
            IssueKind::InvalidOperand { .. } => "MIR0208",
            IssueKind::PossiblyInvalidOperand { .. } => "MIR0213",
            IssueKind::PossiblyNullOperand { .. } => "MIR0214",
            IssueKind::DivisionByZero { .. } => "MIR0229",
            IssueKind::InvalidMethodCall { .. } => "MIR0230",
            IssueKind::InvalidMemberName { .. } => "MIR0235",
            IssueKind::NativeResourceType { .. } => "MIR0236",
            IssueKind::InvalidUnpack { .. } => "MIR0231",
            IssueKind::RawObjectIteration { .. } => "MIR0222",
            IssueKind::PossiblyRawObjectIteration { .. } => "MIR0223",
            IssueKind::InvalidGeneratorIteration { .. } => "MIR0237",
            IssueKind::MismatchingDocblockReturnType { .. } => "MIR0209",
            IssueKind::MismatchingDocblockParamType { .. } => "MIR0210",
            IssueKind::InvalidStringClass { .. } => "MIR0211",
            IssueKind::NotAnInterface { .. } => "MIR0228",
            IssueKind::TypeCheckMismatch { .. } => "MIR0212",
            IssueKind::Trace { .. } => "MIR0221",
            IssueKind::ArgumentTypeCoercion { .. } => "MIR0225",
            IssueKind::PropertyTypeCoercion { .. } => "MIR0226",

            // Array / offset (0300-0399)
            IssueKind::InvalidArrayOffset { .. } => "MIR0300",
            IssueKind::NonExistentArrayOffset { .. } => "MIR0301",
            IssueKind::PossiblyInvalidArrayOffset { .. } => "MIR0302",
            IssueKind::DuplicateArrayKey { .. } => "MIR0303",

            // Redundancy (0400-0499)
            IssueKind::RedundantCondition { .. } => "MIR0400",
            IssueKind::RedundantCast { .. } => "MIR0401",
            IssueKind::UnnecessaryVarAnnotation { .. } => "MIR0402",
            IssueKind::TypeDoesNotContainType { .. } => "MIR0403",
            IssueKind::ParadoxicalCondition { .. } => "MIR0404",
            IssueKind::UnhandledMatchCondition { .. } => "MIR0405",
            IssueKind::DocblockTypeContradiction { .. } => "MIR0406",
            IssueKind::UnevaluatedCode { .. } => "MIR0407",
            IssueKind::ImpossibleIdenticalComparison { .. } => "MIR0408",
            IssueKind::ImpossibleLooseComparison { .. } => "MIR0409",

            // Dead code (0500-0599)
            IssueKind::UnusedVariable { .. } => "MIR0500",
            IssueKind::UnusedParam { .. } => "MIR0501",
            IssueKind::UnreachableCode => "MIR0502",
            IssueKind::UnusedMethod { .. } => "MIR0503",
            IssueKind::UnusedProperty { .. } => "MIR0504",
            IssueKind::UnusedFunction { .. } => "MIR0505",
            IssueKind::UnusedForeachValue { .. } => "MIR0506",
            IssueKind::UnusedClass { .. } => "MIR0507",
            IssueKind::UnusedSuppress { .. } => "MIR0508",
            IssueKind::UnusedConstant { .. } => "MIR0509",

            // Purity (1700-1799)
            IssueKind::ImpurePropertyAssignment { .. } => "MIR1700",
            IssueKind::ImpureMethodCall { .. } => "MIR1701",
            IssueKind::ImpureGlobalVariable { .. } => "MIR1702",
            IssueKind::ImpureStaticVariable { .. } => "MIR1703",
            IssueKind::ImpureStaticPropertyAssignment { .. } => "MIR1706",
            IssueKind::ImpureByRefAssignment { .. } => "MIR1707",
            IssueKind::ImpureStaticPropertyAccess { .. } => "MIR1708",
            IssueKind::ImpureFunctionCall { .. } => "MIR1704",
            IssueKind::ImmutablePropertyModification { .. } => "MIR1705",
            IssueKind::UnsupportedReferenceUsage => "MIR1506",
            IssueKind::NoInterfaceProperties { .. } => "MIR1504",
            IssueKind::UndefinedDocblockClass { .. } => "MIR1505",
            IssueKind::MissingConstructor { .. } => "MIR1507",
            IssueKind::PropertyPossiblyUninitialized { .. } => "MIR1510",
            IssueKind::MixedFunctionCall => "MIR1211",
            IssueKind::MixedReturnStatement { .. } => "MIR1212",

            // Readonly (0600-0699)
            IssueKind::ReadonlyPropertyAssignment { .. } => "MIR0600",
            IssueKind::ReadonlyPropertyAlreadyInitialized { .. } => "MIR0601",

            // Inheritance (0700-0799)
            IssueKind::UnimplementedAbstractMethod { .. } => "MIR0700",
            IssueKind::UnimplementedInterfaceMethod { .. } => "MIR0701",
            IssueKind::MethodSignatureMismatch { .. } => "MIR0702",
            IssueKind::OverriddenMethodAccess { .. } => "MIR0703",
            IssueKind::OverriddenPropertyAccess { .. } => "MIR0710",
            IssueKind::PropertyTypeRedeclarationMismatch { .. } => "MIR0712",
            IssueKind::BackedEnumCaseTypeMismatch { .. } => "MIR0713",
            IssueKind::DuplicateEnumCaseValue { .. } => "MIR0718",
            IssueKind::ReadonlyPropertyRedeclarationMismatch { .. } => "MIR0714",
            IssueKind::StaticPropertyRedeclarationMismatch { .. } => "MIR0715",
            IssueKind::ReadonlyClassExtendsMismatch { .. } => "MIR0716",
            IssueKind::InvalidReadonlyPropertyDeclaration { .. } => "MIR0717",
            IssueKind::InvalidExtendClass { .. } => "MIR0704",
            IssueKind::FinalMethodOverridden { .. } => "MIR0705",
            IssueKind::AbstractInstantiation { .. } => "MIR0706",
            IssueKind::AbstractMethodCall { .. } => "MIR0711",
            IssueKind::InterfaceInstantiation { .. } => "MIR0709",
            IssueKind::EnumInstantiation { .. } => "MIR0719",
            IssueKind::TraitInstantiation { .. } => "MIR0720",
            IssueKind::NonInvariantDocblockPropertyType { .. } => "MIR0721",
            IssueKind::CircularInheritance { .. } => "MIR0707",
            IssueKind::InvalidOverride { .. } => "MIR0708",

            // Security / taint (0800-0899)
            IssueKind::TaintedMassAssignment { .. } => "MIR0823",
            IssueKind::TaintedCommandArgument => "MIR0824",
            IssueKind::QuotedShellEscape => "MIR0825",
            IssueKind::UnrestrictedFileUpload => "MIR0826",
            IssueKind::HostHeaderInjection { .. } => "MIR0827",
            IssueKind::TaintedNoSql => "MIR0828",
            IssueKind::TaintedRegex => "MIR0843",
            IssueKind::TaintedEnvironment => "MIR0844",
            IssueKind::UnescapedLikeWildcard => "MIR0845",
            IssueKind::UnquotedSqlEscape => "MIR0846",
            IssueKind::InsufficientHtmlEscape => "MIR0847",
            IssueKind::MissingAuthorizationCheck { .. } => "MIR0848",
            IssueKind::UntracedTaint { .. } => "MIR0849",
            IssueKind::TaintedCsv => "MIR0829",
            IssueKind::TaintedLog => "MIR0830",
            IssueKind::ResourceExhaustion { .. } => "MIR0831",
            IssueKind::SpoofableClientIp => "MIR0832",
            IssueKind::CodeAfterRedirect => "MIR0833",
            IssueKind::InsecureCheckResult { .. } => "MIR0834",
            IssueKind::LdapAnonymousBind => "MIR0835",
            IssueKind::InsecureFilePermissions { .. } => "MIR0836",
            IssueKind::HardcodedCredential { .. } => "MIR0837",
            IssueKind::InsecureCors => "MIR0838",
            IssueKind::PredictableSeed { .. } => "MIR0839",
            IssueKind::ObfuscatedCode => "MIR0840",
            IssueKind::InsecureTls { .. } => "MIR0841",
            IssueKind::TimingUnsafeComparison { .. } => "MIR0842",
            IssueKind::TaintedInput { .. } => "MIR0800",
            IssueKind::TaintedHtml => "MIR0801",
            IssueKind::TaintedSql => "MIR0802",
            IssueKind::TaintedShell => "MIR0803",
            IssueKind::TaintedLlmPrompt => "MIR0804",
            IssueKind::TaintedHeader => "MIR0805",
            IssueKind::TaintedCookie => "MIR0806",
            IssueKind::TaintedSsrf => "MIR0807",
            IssueKind::TaintedLdap => "MIR0808",
            IssueKind::TaintedXpath => "MIR0809",
            IssueKind::TaintedCallable => "MIR0810",
            IssueKind::TaintedFile => "MIR0811",
            IssueKind::TaintedInclude => "MIR0812",
            IssueKind::TaintedEval => "MIR0813",
            IssueKind::TaintedUnserialize => "MIR0814",
            IssueKind::MissingSensitiveParameter { .. } => "MIR0822",
            IssueKind::UnserializeGadget { .. } => "MIR0821",
            IssueKind::UnsafeUnserialize => "MIR0820",
            IssueKind::TaintedXml => "MIR0819",
            IssueKind::InsecureRandomness { .. } => "MIR0818",
            IssueKind::InsecureSessionConfig { .. } => "MIR0817",
            IssueKind::WeakCryptography { .. } => "MIR0816",
            IssueKind::InsecurePasswordHash { .. } => "MIR0815",

            // Generics (0900-0999)
            IssueKind::InvalidTemplateParam { .. } => "MIR0900",
            IssueKind::ShadowedTemplateParam { .. } => "MIR0901",
            IssueKind::IfThisIsMismatch { .. } => "MIR0902",

            // Deprecation / internal (1000-1099)
            IssueKind::DeprecatedCall { .. } => "MIR1000",
            IssueKind::WrongCaseFunction { .. } => "MIR1009",
            IssueKind::WrongCaseMethod { .. } => "MIR1010",
            IssueKind::WrongCaseClass { .. } => "MIR1011",
            IssueKind::DeprecatedProperty { .. } => "MIR1005",
            IssueKind::DeprecatedInterface { .. } => "MIR1006",
            IssueKind::DeprecatedTrait { .. } => "MIR1007",
            IssueKind::DeprecatedConstant { .. } => "MIR1008",
            IssueKind::DeprecatedMethodCall { .. } => "MIR1001",
            IssueKind::DeprecatedMethod { .. } => "MIR1002",
            IssueKind::DeprecatedClass { .. } => "MIR1003",
            IssueKind::InternalMethod { .. } => "MIR1004",
            IssueKind::OptionalParameterBeforeRequired { .. } => "MIR1012",
            IssueKind::ImplicitlyNullableParameter { .. } => "MIR1013",
            IssueKind::DynamicPropertyCreation { .. } => "MIR1014",
            IssueKind::DeprecatedSyntax { .. } => "MIR1015",

            // Missing types / docblocks (1100-1199)
            IssueKind::MissingReturnType { .. } => "MIR1100",
            IssueKind::MissingParamType { .. } => "MIR1101",
            IssueKind::MissingPropertyType { .. } => "MIR1104",
            IssueKind::MissingClosureReturnType => "MIR1105",
            IssueKind::MissingThrowsDocblock { .. } => "MIR1102",
            IssueKind::InvalidDocblock { .. } => "MIR1103",
            IssueKind::UndefinedThrowsDocblock { .. } => "MIR1106",
            IssueKind::InvalidDocblockType { .. } => "MIR1107",

            // Mixed (1200-1299)
            IssueKind::MixedArgument { .. } => "MIR1200",
            IssueKind::MixedAssignment { .. } => "MIR1201",
            IssueKind::MixedMethodCall { .. } => "MIR1202",
            IssueKind::MixedPropertyFetch { .. } => "MIR1203",
            IssueKind::MixedPropertyAssignment { .. } => "MIR1208",
            IssueKind::MixedArrayAccess => "MIR1209",
            IssueKind::MixedArrayOffset => "MIR1210",
            IssueKind::MixedClone => "MIR1204",
            IssueKind::InvalidClone { .. } => "MIR1205",
            IssueKind::PossiblyInvalidClone { .. } => "MIR1206",
            IssueKind::InvalidToString { .. } => "MIR1207",

            // Trait (1300-1399)
            IssueKind::InvalidTraitUse { .. } => "MIR1300",
            IssueKind::ForbiddenCode { .. } => "MIR1301",

            // Parse (1400-1499)
            IssueKind::ParseError { .. } => "MIR1400",
            IssueKind::CompileError { .. } => "MIR1401",

            // Attribute (1600-1699)
            IssueKind::InvalidAttribute { .. } => "MIR1600",
            IssueKind::UndefinedAttributeClass { .. } => "MIR1601",
            IssueKind::DuplicateClass { .. } => "MIR1602",
            IssueKind::DuplicateInterface { .. } => "MIR1603",
            IssueKind::DuplicateTrait { .. } => "MIR1604",
            IssueKind::DuplicateEnum { .. } => "MIR1605",
            IssueKind::DuplicateFunction { .. } => "MIR1606",

            // Other (1500-1599)
            IssueKind::InvalidThrow { .. } => "MIR1500",
            IssueKind::InvalidCatch { .. } => "MIR1503",
            IssueKind::UnreachableCatch { .. } => "MIR1508",
            IssueKind::PluginIssue { .. } => "MIR1509",
            IssueKind::ImplicitToStringCast { .. } => "MIR1501",
            IssueKind::ImplicitFloatToIntCast { .. } => "MIR1502",
            IssueKind::UseStatementHasNoEffect { .. } => "MIR1511",
            IssueKind::PrivateFinalMethod { .. } => "MIR1512",
            IssueKind::NonPublicMagicMethod { .. } => "MIR1513",
            IssueKind::NoDiscardReturnIgnored { .. } => "MIR1514",
            IssueKind::AnalyzerError { .. } => "MIR1515",
        }
    }

    /// Returns the default [`Severity`] for a stable issue code (e.g. `"MIR0005"`).
    ///
    /// Useful when a caller holds a bare code string — from config, suppression
    /// annotations, or serialised diagnostics — and needs to recover the severity
    /// without constructing a full [`IssueKind`]. Returns `None` for unknown codes.
    pub fn default_severity_for_code(code: &str) -> Option<Severity> {
        match code {
            // Errors
            "MIR0001" | "MIR0002" | "MIR0003" | "MIR0004" | "MIR0005" | "MIR0007" | "MIR0009"
            | "MIR0010" | "MIR0011" | "MIR0012" | "MIR0013" | "MIR0014" | "MIR0016" | "MIR0200"
            | "MIR0201" | "MIR0202" | "MIR0203" | "MIR0204" | "MIR0205" | "MIR0212" | "MIR0215"
            | "MIR0216" | "MIR0217" | "MIR0224" | "MIR0231" | "MIR0235" | "MIR0236" | "MIR0600"
            | "MIR0601" | "MIR0700" | "MIR0701" | "MIR0702" | "MIR0703" | "MIR0704" | "MIR0705"
            | "MIR0706" | "MIR0707" | "MIR0708" | "MIR0709" | "MIR0710" | "MIR0711" | "MIR0712"
            | "MIR0713" | "MIR0714" | "MIR0715" | "MIR0716" | "MIR0717" | "MIR0718" | "MIR0719"
            | "MIR0720" | "MIR0228" | "MIR0229" | "MIR0800" | "MIR0801" | "MIR0802" | "MIR0803"
            | "MIR0804" | "MIR0805" | "MIR0806" | "MIR0807" | "MIR0808" | "MIR0809" | "MIR0810"
            | "MIR0811" | "MIR0812" | "MIR0813" | "MIR0814" | "MIR0819" | "MIR0900" | "MIR1205"
            | "MIR1207" | "MIR1300" | "MIR1400" | "MIR1401" | "MIR1500" | "MIR1503" | "MIR1602"
            | "MIR1603" | "MIR1604" | "MIR1605" | "MIR1606" | "MIR0823" | "MIR0824" | "MIR0828"
            | "MIR0829" | "MIR0830" | "MIR0843" | "MIR0844" | "MIR1515" => Some(Severity::Error),

            // Warnings
            "MIR0006" | "MIR0008" | "MIR0100" | "MIR0101" | "MIR0102" | "MIR0103" | "MIR0109"
            | "MIR0206" | "MIR0208" | "MIR0211" | "MIR0218" | "MIR0230" | "MIR0219" | "MIR0220"
            | "MIR0222" | "MIR0300" | "MIR0301" | "MIR0302" | "MIR0303" | "MIR0404" | "MIR0405"
            | "MIR0408" | "MIR0500" | "MIR0506" | "MIR1301" | "MIR1501" | "MIR1502" | "MIR1700"
            | "MIR1701" | "MIR1702" | "MIR1703" | "MIR1704" | "MIR1705" | "MIR1706" | "MIR1707"
            | "MIR1708" | "MIR1506" | "MIR1106" | "MIR1107" | "MIR1511" | "MIR1512" | "MIR1513"
            | "MIR1514" | "MIR0238" | "MIR0815" | "MIR0816" | "MIR0817" | "MIR0818" | "MIR0820"
            | "MIR0821" | "MIR0822" | "MIR0825" | "MIR0826" | "MIR0827" | "MIR0831" | "MIR0832"
            | "MIR0833" | "MIR0834" | "MIR0835" | "MIR0836" | "MIR0837" | "MIR0838" | "MIR0839"
            | "MIR0840" | "MIR0841" | "MIR0842" | "MIR0845" | "MIR0846" | "MIR0847" | "MIR0848"
            | "MIR0849" => Some(Severity::Warning),

            // Info
            "MIR0015" | "MIR0104" | "MIR0105" | "MIR0106" | "MIR0107" | "MIR0108" | "MIR0207"
            | "MIR0232" | "MIR0233" | "MIR0234" | "MIR0209" | "MIR0210" | "MIR0213" | "MIR0214"
            | "MIR0221" | "MIR0223" | "MIR0400" | "MIR0401" | "MIR0402" | "MIR0403" | "MIR0501"
            | "MIR0502" | "MIR0503" | "MIR0504" | "MIR0505" | "MIR0507" | "MIR0508" | "MIR0509"
            | "MIR0901" | "MIR1000" | "MIR1001" | "MIR1002" | "MIR1003" | "MIR1004" | "MIR1005"
            | "MIR1006" | "MIR1007" | "MIR1008" | "MIR1009" | "MIR1010" | "MIR1011" | "MIR1012"
            | "MIR1013" | "MIR1014" | "MIR1015" | "MIR1100" | "MIR1101" | "MIR1102" | "MIR1103"
            | "MIR1104" | "MIR1105" | "MIR1200" | "MIR1201" | "MIR1202" | "MIR1203" | "MIR1204"
            | "MIR1206" | "MIR1208" | "MIR1209" | "MIR1210" | "MIR1211" | "MIR1212" | "MIR1504"
            | "MIR1505" | "MIR1507" | "MIR1508" | "MIR1600" | "MIR1601" | "MIR0225" | "MIR0226"
            | "MIR0227" | "MIR0406" | "MIR0407" | "MIR0902" | "MIR1510" | "MIR0721" | "MIR0237"
            | "MIR0110" => Some(Severity::Info),

            _ => None,
        }
    }

    /// Identifier name used in config and `@psalm-suppress` / `@suppress` annotations.
    pub fn name(&self) -> &'static str {
        match self {
            IssueKind::NonStaticSelfCall { .. } => "NonStaticSelfCall",
            IssueKind::DirectConstructorCall { .. } => "DirectConstructorCall",
            IssueKind::InvalidScope { .. } => "InvalidScope",
            IssueKind::UndefinedVariable { .. } => "UndefinedVariable",
            IssueKind::UndefinedFunction { .. } => "UndefinedFunction",
            IssueKind::UndefinedMethod { .. } => "UndefinedMethod",
            IssueKind::PossiblyUndefinedMethod { .. } => "PossiblyUndefinedMethod",
            IssueKind::UndefinedClass { .. } => "UndefinedClass",
            IssueKind::UndefinedProperty { .. } => "UndefinedProperty",
            IssueKind::UndefinedConstant { .. } => "UndefinedConstant",
            IssueKind::InaccessibleClassConstant { .. } => "InaccessibleClassConstant",
            IssueKind::InaccessibleProperty { .. } => "InaccessibleProperty",
            IssueKind::TraitConstantAccessedDirectly { .. } => "TraitConstantAccessedDirectly",
            IssueKind::UndefinedTraitAliasMethod { .. } => "UndefinedTraitAliasMethod",
            IssueKind::PossiblyUndefinedVariable { .. } => "PossiblyUndefinedVariable",
            IssueKind::UndefinedTrait { .. } => "UndefinedTrait",
            IssueKind::ParentNotFound => "ParentNotFound",
            IssueKind::InvalidStringClass { .. } => "InvalidStringClass",
            IssueKind::NotAnInterface { .. } => "NotAnInterface",
            IssueKind::NullArgument { .. } => "NullArgument",
            IssueKind::NullPropertyFetch { .. } => "NullPropertyFetch",
            IssueKind::NullMethodCall { .. } => "NullMethodCall",
            IssueKind::NullArrayAccess => "NullArrayAccess",
            IssueKind::PossiblyNullArgument { .. } => "PossiblyNullArgument",
            IssueKind::PossiblyInvalidArgument { .. } => "PossiblyInvalidArgument",
            IssueKind::PossiblyNullPropertyFetch { .. } => "PossiblyNullPropertyFetch",
            IssueKind::PossiblyNullMethodCall { .. } => "PossiblyNullMethodCall",
            IssueKind::PossiblyNullArrayAccess => "PossiblyNullArrayAccess",
            IssueKind::NullableReturnStatement { .. } => "NullableReturnStatement",
            IssueKind::InvalidReturnType { .. } => "InvalidReturnType",
            IssueKind::InvalidArgument { .. } => "InvalidArgument",
            IssueKind::InvalidScalarArgument { .. } => "InvalidScalarArgument",
            IssueKind::LessSpecificReturnStatement { .. } => "LessSpecificReturnStatement",
            IssueKind::TooFewArguments { .. } => "TooFewArguments",
            IssueKind::TooManyArguments { .. } => "TooManyArguments",
            IssueKind::InvalidNamedArgument { .. } => "InvalidNamedArgument",
            IssueKind::InvalidNamedArguments { .. } => "InvalidNamedArguments",
            IssueKind::InvalidPassByReference { .. } => "InvalidPassByReference",
            IssueKind::InvalidPropertyFetch { .. } => "InvalidPropertyFetch",
            IssueKind::InvalidMethodCall { .. } => "InvalidMethodCall",
            IssueKind::InvalidMemberName { .. } => "InvalidMemberName",
            IssueKind::NativeResourceType { .. } => "NativeResourceType",
            IssueKind::InvalidUnpack { .. } => "InvalidUnpack",
            IssueKind::InvalidArrayAccess { .. } => "InvalidArrayAccess",
            IssueKind::PossiblyInvalidArrayAccess { .. } => "PossiblyInvalidArrayAccess",
            IssueKind::InvalidArrayAssignment { .. } => "InvalidArrayAssignment",
            IssueKind::InvalidPropertyAssignment { .. } => "InvalidPropertyAssignment",
            IssueKind::PossiblyNullPropertyAssignmentValue { .. } => {
                "PossiblyNullPropertyAssignmentValue"
            }
            IssueKind::PossiblyFalsePropertyAssignmentValue { .. } => {
                "PossiblyFalsePropertyAssignmentValue"
            }
            IssueKind::PossiblyInvalidPropertyAssignmentValue { .. } => {
                "PossiblyInvalidPropertyAssignmentValue"
            }
            IssueKind::InvalidCast { .. } => "InvalidCast",
            IssueKind::InvalidStaticInvocation { .. } => "InvalidStaticInvocation",
            IssueKind::InvalidOperand { .. } => "InvalidOperand",
            IssueKind::PossiblyInvalidOperand { .. } => "PossiblyInvalidOperand",
            IssueKind::PossiblyNullOperand { .. } => "PossiblyNullOperand",
            IssueKind::DivisionByZero { .. } => "DivisionByZero",
            IssueKind::RawObjectIteration { .. } => "RawObjectIteration",
            IssueKind::PossiblyRawObjectIteration { .. } => "PossiblyRawObjectIteration",
            IssueKind::InvalidGeneratorIteration { .. } => "InvalidGeneratorIteration",
            IssueKind::MismatchingDocblockReturnType { .. } => "MismatchingDocblockReturnType",
            IssueKind::MismatchingDocblockParamType { .. } => "MismatchingDocblockParamType",
            IssueKind::TypeCheckMismatch { .. } => "TypeCheckMismatch",
            IssueKind::DocblockTypeContradiction { .. } => "DocblockTypeContradiction",
            IssueKind::ImpossibleIdenticalComparison { .. } => "ImpossibleIdenticalComparison",
            IssueKind::ImpossibleLooseComparison { .. } => "ImpossibleLooseComparison",
            IssueKind::UnevaluatedCode { .. } => "UnevaluatedCode",
            IssueKind::IfThisIsMismatch { .. } => "IfThisIsMismatch",
            IssueKind::Trace { .. } => "Trace",
            IssueKind::InvalidArrayOffset { .. } => "InvalidArrayOffset",
            IssueKind::NonExistentArrayOffset { .. } => "NonExistentArrayOffset",
            IssueKind::PossiblyInvalidArrayOffset { .. } => "PossiblyInvalidArrayOffset",
            IssueKind::DuplicateArrayKey { .. } => "DuplicateArrayKey",
            IssueKind::RedundantCondition { .. } => "RedundantCondition",
            IssueKind::RedundantCast { .. } => "RedundantCast",
            IssueKind::UnnecessaryVarAnnotation { .. } => "UnnecessaryVarAnnotation",
            IssueKind::TypeDoesNotContainType { .. } => "TypeDoesNotContainType",
            IssueKind::ParadoxicalCondition { .. } => "ParadoxicalCondition",
            IssueKind::UnhandledMatchCondition { .. } => "UnhandledMatchCondition",
            IssueKind::UnusedVariable { .. } => "UnusedVariable",
            IssueKind::UnusedParam { .. } => "UnusedParam",
            IssueKind::UnreachableCode => "UnreachableCode",
            IssueKind::UnusedMethod { .. } => "UnusedMethod",
            IssueKind::UnusedProperty { .. } => "UnusedProperty",
            IssueKind::UnusedFunction { .. } => "UnusedFunction",
            IssueKind::UnusedForeachValue { .. } => "UnusedForeachValue",
            IssueKind::UnusedClass { .. } => "UnusedClass",
            IssueKind::UnusedConstant { .. } => "UnusedConstant",
            IssueKind::UnusedSuppress { .. } => "UnusedSuppress",
            IssueKind::ArgumentTypeCoercion { .. } => "ArgumentTypeCoercion",
            IssueKind::PropertyTypeCoercion { .. } => "PropertyTypeCoercion",
            IssueKind::ImpurePropertyAssignment { .. } => "ImpurePropertyAssignment",
            IssueKind::ImpureMethodCall { .. } => "ImpureMethodCall",
            IssueKind::ImpureGlobalVariable { .. } => "ImpureGlobalVariable",
            IssueKind::ImpureStaticVariable { .. } => "ImpureStaticVariable",
            IssueKind::ImpureByRefAssignment { .. } => "ImpureByRefAssignment",
            IssueKind::ImpureStaticPropertyAssignment { .. } => "ImpureStaticPropertyAssignment",
            IssueKind::ImpureStaticPropertyAccess { .. } => "ImpureStaticPropertyAccess",
            IssueKind::ImpureFunctionCall { .. } => "ImpureFunctionCall",
            IssueKind::ImmutablePropertyModification { .. } => "ImmutablePropertyModification",
            IssueKind::UnsupportedReferenceUsage => "UnsupportedReferenceUsage",
            IssueKind::NoInterfaceProperties { .. } => "NoInterfaceProperties",
            IssueKind::UndefinedDocblockClass { .. } => "UndefinedDocblockClass",
            IssueKind::MissingConstructor { .. } => "MissingConstructor",
            IssueKind::PropertyPossiblyUninitialized { .. } => "PropertyPossiblyUninitialized",
            IssueKind::MixedFunctionCall => "MixedFunctionCall",
            IssueKind::MixedReturnStatement { .. } => "MixedReturnStatement",
            IssueKind::UnimplementedAbstractMethod { .. } => "UnimplementedAbstractMethod",
            IssueKind::UnimplementedInterfaceMethod { .. } => "UnimplementedInterfaceMethod",
            IssueKind::MethodSignatureMismatch { .. } => "MethodSignatureMismatch",
            IssueKind::OverriddenMethodAccess { .. } => "OverriddenMethodAccess",
            IssueKind::OverriddenPropertyAccess { .. } => "OverriddenPropertyAccess",
            IssueKind::PropertyTypeRedeclarationMismatch { .. } => {
                "PropertyTypeRedeclarationMismatch"
            }
            IssueKind::NonInvariantDocblockPropertyType { .. } => {
                "NonInvariantDocblockPropertyType"
            }
            IssueKind::ReadonlyPropertyRedeclarationMismatch { .. } => {
                "ReadonlyPropertyRedeclarationMismatch"
            }
            IssueKind::StaticPropertyRedeclarationMismatch { .. } => {
                "StaticPropertyRedeclarationMismatch"
            }
            IssueKind::ReadonlyClassExtendsMismatch { .. } => "ReadonlyClassExtendsMismatch",
            IssueKind::InvalidReadonlyPropertyDeclaration { .. } => {
                "InvalidReadonlyPropertyDeclaration"
            }
            IssueKind::BackedEnumCaseTypeMismatch { .. } => "BackedEnumCaseTypeMismatch",
            IssueKind::DuplicateEnumCaseValue { .. } => "DuplicateEnumCaseValue",
            IssueKind::InvalidExtendClass { .. } => "InvalidExtendClass",
            IssueKind::FinalMethodOverridden { .. } => "FinalMethodOverridden",
            IssueKind::AbstractInstantiation { .. } => "AbstractInstantiation",
            IssueKind::AbstractMethodCall { .. } => "AbstractMethodCall",
            IssueKind::InterfaceInstantiation { .. } => "InterfaceInstantiation",
            IssueKind::EnumInstantiation { .. } => "EnumInstantiation",
            IssueKind::TraitInstantiation { .. } => "TraitInstantiation",
            IssueKind::InvalidDynamicProperty { .. } => "InvalidDynamicProperty",
            IssueKind::InvalidOverride { .. } => "InvalidOverride",
            IssueKind::ReadonlyPropertyAssignment { .. } => "ReadonlyPropertyAssignment",
            IssueKind::ReadonlyPropertyAlreadyInitialized { .. } => {
                "ReadonlyPropertyAlreadyInitialized"
            }
            IssueKind::InvalidTemplateParam { .. } => "InvalidTemplateParam",
            IssueKind::ShadowedTemplateParam { .. } => "ShadowedTemplateParam",
            IssueKind::TaintedInput { .. } => "TaintedInput",
            IssueKind::TaintedHtml => "TaintedHtml",
            IssueKind::TaintedSql => "TaintedSql",
            IssueKind::TaintedShell => "TaintedShell",
            IssueKind::TaintedLlmPrompt => "TaintedLlmPrompt",
            IssueKind::TaintedHeader => "TaintedHeader",
            IssueKind::TaintedCookie => "TaintedCookie",
            IssueKind::TaintedSsrf => "TaintedSsrf",
            IssueKind::TaintedLdap => "TaintedLdap",
            IssueKind::TaintedXpath => "TaintedXpath",
            IssueKind::TaintedCallable => "TaintedCallable",
            IssueKind::TaintedFile => "TaintedFile",
            IssueKind::TaintedInclude => "TaintedInclude",
            IssueKind::TaintedEval => "TaintedEval",
            IssueKind::TaintedUnserialize => "TaintedUnserialize",
            IssueKind::TaintedMassAssignment { .. } => "TaintedMassAssignment",
            IssueKind::TaintedCommandArgument => "TaintedCommandArgument",
            IssueKind::QuotedShellEscape => "QuotedShellEscape",
            IssueKind::UnrestrictedFileUpload => "UnrestrictedFileUpload",
            IssueKind::HostHeaderInjection { .. } => "HostHeaderInjection",
            IssueKind::TaintedNoSql => "TaintedNoSql",
            IssueKind::TaintedRegex => "TaintedRegex",
            IssueKind::TaintedEnvironment => "TaintedEnvironment",
            IssueKind::UnescapedLikeWildcard => "UnescapedLikeWildcard",
            IssueKind::UnquotedSqlEscape => "UnquotedSqlEscape",
            IssueKind::InsufficientHtmlEscape => "InsufficientHtmlEscape",
            IssueKind::MissingAuthorizationCheck { .. } => "MissingAuthorizationCheck",
            IssueKind::UntracedTaint { .. } => "UntracedTaint",
            IssueKind::TaintedCsv => "TaintedCsv",
            IssueKind::TaintedLog => "TaintedLog",
            IssueKind::ResourceExhaustion { .. } => "ResourceExhaustion",
            IssueKind::SpoofableClientIp => "SpoofableClientIp",
            IssueKind::CodeAfterRedirect => "CodeAfterRedirect",
            IssueKind::InsecureCheckResult { .. } => "InsecureCheckResult",
            IssueKind::LdapAnonymousBind => "LdapAnonymousBind",
            IssueKind::InsecureFilePermissions { .. } => "InsecureFilePermissions",
            IssueKind::HardcodedCredential { .. } => "HardcodedCredential",
            IssueKind::InsecureCors => "InsecureCors",
            IssueKind::PredictableSeed { .. } => "PredictableSeed",
            IssueKind::ObfuscatedCode => "ObfuscatedCode",
            IssueKind::InsecureTls { .. } => "InsecureTls",
            IssueKind::TimingUnsafeComparison { .. } => "TimingUnsafeComparison",
            IssueKind::MissingSensitiveParameter { .. } => "MissingSensitiveParameter",
            IssueKind::UnserializeGadget { .. } => "UnserializeGadget",
            IssueKind::UnsafeUnserialize => "UnsafeUnserialize",
            IssueKind::TaintedXml => "TaintedXml",
            IssueKind::InsecureRandomness { .. } => "InsecureRandomness",
            IssueKind::InsecureSessionConfig { .. } => "InsecureSessionConfig",
            IssueKind::WeakCryptography { .. } => "WeakCryptography",
            IssueKind::InsecurePasswordHash { .. } => "InsecurePasswordHash",
            IssueKind::DeprecatedCall { .. } => "DeprecatedCall",
            IssueKind::DeprecatedProperty { .. } => "DeprecatedProperty",
            IssueKind::DeprecatedConstant { .. } => "DeprecatedConstant",
            IssueKind::DeprecatedInterface { .. } => "DeprecatedInterface",
            IssueKind::DeprecatedTrait { .. } => "DeprecatedTrait",
            IssueKind::DeprecatedMethodCall { .. } => "DeprecatedMethodCall",
            IssueKind::DeprecatedMethod { .. } => "DeprecatedMethod",
            IssueKind::DeprecatedClass { .. } => "DeprecatedClass",
            IssueKind::InternalMethod { .. } => "InternalMethod",
            IssueKind::OptionalParameterBeforeRequired { .. } => "OptionalParameterBeforeRequired",
            IssueKind::ImplicitlyNullableParameter { .. } => "ImplicitlyNullableParameter",
            IssueKind::DeprecatedSyntax { .. } => "DeprecatedSyntax",
            IssueKind::DynamicPropertyCreation { .. } => "DynamicPropertyCreation",
            IssueKind::MissingReturnType { .. } => "MissingReturnType",
            IssueKind::MissingClosureReturnType => "MissingClosureReturnType",
            IssueKind::MissingParamType { .. } => "MissingParamType",
            IssueKind::MissingPropertyType { .. } => "MissingPropertyType",
            IssueKind::InvalidThrow { .. } => "InvalidThrow",
            IssueKind::InvalidCatch { .. } => "InvalidCatch",
            IssueKind::UnreachableCatch { .. } => "UnreachableCatch",
            IssueKind::MissingThrowsDocblock { .. } => "MissingThrowsDocblock",
            IssueKind::ImplicitToStringCast { .. } => "ImplicitToStringCast",
            IssueKind::ImplicitFloatToIntCast { .. } => "ImplicitFloatToIntCast",
            IssueKind::ParseError { .. } => "ParseError",
            IssueKind::CompileError { .. } => "CompileError",
            IssueKind::InvalidDocblock { .. } => "InvalidDocblock",
            IssueKind::UndefinedThrowsDocblock { .. } => "UndefinedThrowsDocblock",
            IssueKind::InvalidDocblockType { .. } => "InvalidDocblockType",
            IssueKind::MixedArgument { .. } => "MixedArgument",
            IssueKind::MixedAssignment { .. } => "MixedAssignment",
            IssueKind::MixedMethodCall { .. } => "MixedMethodCall",
            IssueKind::MixedPropertyFetch { .. } => "MixedPropertyFetch",
            IssueKind::MixedPropertyAssignment { .. } => "MixedPropertyAssignment",
            IssueKind::MixedArrayAccess => "MixedArrayAccess",
            IssueKind::MixedArrayOffset => "MixedArrayOffset",
            IssueKind::MixedClone => "MixedClone",
            IssueKind::InvalidClone { .. } => "InvalidClone",
            IssueKind::PossiblyInvalidClone { .. } => "PossiblyInvalidClone",
            IssueKind::InvalidToString { .. } => "InvalidToString",
            IssueKind::CircularInheritance { .. } => "CircularInheritance",
            IssueKind::InvalidTraitUse { .. } => "InvalidTraitUse",
            IssueKind::ForbiddenCode { .. } => "ForbiddenCode",
            IssueKind::WrongCaseFunction { .. } => "WrongCaseFunction",
            IssueKind::WrongCaseMethod { .. } => "WrongCaseMethod",
            IssueKind::WrongCaseClass { .. } => "WrongCaseClass",
            IssueKind::InvalidAttribute { .. } => "InvalidAttribute",
            IssueKind::UndefinedAttributeClass { .. } => "UndefinedAttributeClass",
            IssueKind::DuplicateClass { .. } => "DuplicateClass",
            IssueKind::DuplicateInterface { .. } => "DuplicateInterface",
            IssueKind::DuplicateTrait { .. } => "DuplicateTrait",
            IssueKind::DuplicateEnum { .. } => "DuplicateEnum",
            IssueKind::DuplicateFunction { .. } => "DuplicateFunction",
            IssueKind::UseStatementHasNoEffect { .. } => "UseStatementHasNoEffect",
            IssueKind::PrivateFinalMethod { .. } => "PrivateFinalMethod",
            IssueKind::NonPublicMagicMethod { .. } => "NonPublicMagicMethod",
            IssueKind::NoDiscardReturnIgnored { .. } => "NoDiscardReturnIgnored",
            IssueKind::AnalyzerError { .. } => "AnalyzerError",
            IssueKind::PluginIssue { .. } => "PluginIssue",
        }
    }

    /// The symbol Psalm's `<referencedClass>`-style issue-handler filters match.
    pub fn referenced_symbol(&self) -> Option<String> {
        use IssueKind::*;
        Some(match self {
            UndefinedClass { name }
            | UndefinedFunction { name }
            | UndefinedConstant { name }
            | UndefinedTrait { name }
            | UnusedFunction { name }
            | DeprecatedCall { name, .. }
            | DeprecatedClass { name, .. }
            | DeprecatedInterface { name, .. }
            | DeprecatedTrait { name, .. } => name.clone(),
            UnusedClass { class } => class.clone(),
            UndefinedMethod { class, method }
            | PossiblyUndefinedMethod { class, method }
            | UnusedMethod { class, method }
            | InternalMethod { class, method }
            | DeprecatedMethod { class, method, .. }
            | DeprecatedMethodCall { class, method, .. } => format!("{class}::{method}"),
            UndefinedProperty { class, property }
            | InaccessibleProperty { class, property }
            | UnusedProperty { class, property }
            | DeprecatedProperty {
                class, property, ..
            } => format!("{class}::${property}"),
            InaccessibleClassConstant { class, constant }
            | UnusedConstant { class, constant }
            | DeprecatedConstant {
                class, constant, ..
            } => format!("{class}::{constant}"),
            UndefinedVariable { name }
            | PossiblyUndefinedVariable { name }
            | UnusedVariable { name } => format!("${name}"),
            _ => return None,
        })
    }

    /// Like [`IssueKind::name`], but for plugin-raised issues returns the
    /// plugin's own issue name. Use this for suppression / issue-handler
    /// matching so `@mir-suppress MyPluginIssue` works.
    pub fn display_name(&self) -> &str {
        match self {
            IssueKind::PluginIssue { name, .. } => name,
            other => other.name(),
        }
    }

    /// Human-readable message for this issue.
    pub fn message(&self) -> String {
        match self {
            IssueKind::NonStaticSelfCall { class, method } => {
                format!("Non-static method {class}::{method}() cannot be called statically")
            }
            IssueKind::DirectConstructorCall { class } => {
                format!("Cannot call constructor of {class} directly")
            }
            IssueKind::InvalidScope { in_class } => {
                if *in_class {
                    "$this cannot be used in a static method".to_string()
                } else {
                    "$this cannot be used outside of a class".to_string()
                }
            }
            IssueKind::UndefinedVariable { name } => format!("Variable ${name} is not defined"),
            IssueKind::UndefinedFunction { name } => format!("Function {name}() is not defined"),
            IssueKind::UndefinedMethod { class, method } => {
                format!("Method {class}::{method}() does not exist")
            }
            IssueKind::PossiblyUndefinedMethod { class, method } => {
                format!("Method {class}::{method}() might not exist")
            }
            IssueKind::UndefinedClass { name } => format!("Class {name} does not exist"),
            IssueKind::UndefinedProperty { class, property } => {
                format!("Property {class}::${property} does not exist")
            }
            IssueKind::UndefinedConstant { name } => format!("Constant {name} is not defined"),
            IssueKind::InaccessibleClassConstant { class, constant } => {
                format!("Cannot access constant {class}::{constant}")
            }
            IssueKind::InaccessibleProperty { class, property } => {
                format!("Cannot access property {class}::${property}")
            }
            IssueKind::PossiblyUndefinedVariable { name } => {
                format!("Variable ${name} might not be defined")
            }
            IssueKind::UndefinedTrait { name } => format!("Trait {name} does not exist"),
            IssueKind::TraitConstantAccessedDirectly {
                trait_name,
                constant,
            } => {
                format!("Cannot access trait constant {trait_name}::{constant} directly")
            }
            IssueKind::UndefinedTraitAliasMethod { trait_name, method } => match trait_name {
                Some(t) => {
                    format!("An alias was defined for {t}::{method} but this method does not exist")
                }
                None => format!("An alias was defined for {method} but this method does not exist"),
            },
            IssueKind::ParentNotFound => {
                "Cannot use parent:: when current class has no parent".to_string()
            }
            IssueKind::InvalidStringClass { actual } => {
                format!("Dynamic class instantiation requires string or class-string type, got '{actual}'")
            }
            IssueKind::NotAnInterface { name } => {
                format!("{name} is not an interface")
            }

            IssueKind::NullArgument { param, fn_name } => {
                format!("Argument ${param} of {fn_name}() cannot be null")
            }
            IssueKind::NullPropertyFetch { property } => {
                format!("Cannot access property ${property} on null")
            }
            IssueKind::NullMethodCall { method } => {
                format!("Cannot call method {method}() on null")
            }
            IssueKind::NullArrayAccess => "Cannot access array on null".to_string(),
            IssueKind::PossiblyNullArgument { param, fn_name } => {
                format!("Argument ${param} of {fn_name}() might be null")
            }
            IssueKind::PossiblyInvalidArgument {
                param,
                fn_name,
                expected,
                actual,
            } => {
                format!("Argument ${param} of {fn_name}() expects '{expected}', possibly different type '{actual}' provided")
            }
            IssueKind::PossiblyNullPropertyFetch { property } => {
                format!("Cannot access property ${property} on possibly null value")
            }
            IssueKind::PossiblyNullMethodCall { method } => {
                format!("Cannot call method {method}() on possibly null value")
            }
            IssueKind::PossiblyNullArrayAccess => {
                "Cannot access array on possibly null value".to_string()
            }
            IssueKind::NullableReturnStatement { expected, actual } => {
                format!("Return type '{actual}' is not compatible with declared '{expected}'")
            }

            IssueKind::InvalidReturnType { expected, actual } => {
                format!("Return type '{actual}' is not compatible with declared '{expected}'")
            }
            IssueKind::LessSpecificReturnStatement { expected, actual } => {
                format!("Return type '{actual}' is less specific than declared '{expected}'")
            }
            IssueKind::InvalidScalarArgument {
                param,
                fn_name,
                expected,
                actual,
            } => {
                format!("Argument ${param} of {fn_name}() expects '{expected}', got scalar '{actual}'")
            }
            IssueKind::InvalidArgument {
                param,
                fn_name,
                expected,
                actual,
            } => {
                format!("Argument ${param} of {fn_name}() expects '{expected}', got '{actual}'")
            }
            IssueKind::TooFewArguments {
                fn_name,
                expected,
                actual,
            } => {
                format!(
                    "Too few arguments for {}(): expected {}, got {}",
                    fn_name, expected, actual
                )
            }
            IssueKind::TooManyArguments {
                fn_name,
                expected,
                actual,
            } => {
                format!(
                    "Too many arguments for {}(): expected {}, got {}",
                    fn_name, expected, actual
                )
            }
            IssueKind::InvalidNamedArgument {
                fn_name,
                name,
                overwrites: true,
            } => {
                format!(
                    "{}() argument ${} overwrites a previous argument",
                    fn_name, name
                )
            }
            IssueKind::InvalidNamedArgument { fn_name, name, .. } => {
                format!("{}() has no parameter named ${}", fn_name, name)
            }
            IssueKind::InvalidNamedArguments { fn_name } => {
                format!("{}() does not accept named arguments", fn_name)
            }
            IssueKind::InvalidPassByReference { fn_name, param } => {
                format!(
                    "Argument ${} of {}() must be passed by reference",
                    param, fn_name
                )
            }
            IssueKind::InvalidPropertyFetch { ty } => {
                format!("Cannot fetch property on non-object type '{ty}'")
            }
            IssueKind::InvalidMethodCall { method, ty } => {
                format!("Cannot call method {method}() on non-object type '{ty}'")
            }
            IssueKind::InvalidMemberName { member, ty } if member == "method" => {
                format!("Method name must be a string, '{ty}' given")
            }
            IssueKind::InvalidMemberName { member, ty } => {
                format!("Object of type '{ty}' cannot be converted to a {member} name")
            }
            IssueKind::NativeResourceType { class } => {
                format!("'resource' is not a native type; PHP reads it as class '{class}', which no resource satisfies")
            }
            IssueKind::InvalidUnpack { ty } if ty.is_empty() => {
                "Only arrays and Traversables can be unpacked".to_string()
            }
            IssueKind::InvalidUnpack { ty } => {
                format!("Only arrays and Traversables can be unpacked, {ty} given")
            }
            IssueKind::InvalidArrayAccess { ty } => {
                format!("Cannot use [] operator on non-array type '{ty}'")
            }
            IssueKind::PossiblyInvalidArrayAccess { ty } => {
                format!("Possibly invalid array access: '{ty}' might not support []")
            }
            IssueKind::InvalidArrayAssignment { ty } => {
                format!("Cannot use [] assignment on non-array type '{ty}'")
            }
            IssueKind::InvalidPropertyAssignment {
                property,
                expected,
                actual,
            } => {
                format!("Property ${property} expects '{expected}', cannot assign '{actual}'")
            }
            IssueKind::PossiblyNullPropertyAssignmentValue {
                property,
                expected,
                actual,
            } => {
                format!("Property ${property} expects '{expected}', the assigned '{actual}' might be null")
            }
            IssueKind::PossiblyFalsePropertyAssignmentValue {
                property,
                expected,
                actual,
            } => {
                format!("Property ${property} expects '{expected}', the assigned '{actual}' might be false")
            }
            IssueKind::PossiblyInvalidPropertyAssignmentValue {
                property,
                expected,
                actual,
            } => {
                format!("Property ${property} expects '{expected}', the assigned '{actual}' might not match")
            }
            IssueKind::InvalidCast { from, to } => {
                format!("Cannot cast '{from}' to '{to}'")
            }
            IssueKind::InvalidStaticInvocation { class, method } => {
                format!("Non-static method {class}::{method}() cannot be called statically")
            }
            IssueKind::InvalidOperand { op, left, right } => {
                if right.is_empty() {
                    format!("Operator '{op}' not supported for operand of type '{left}'")
                } else {
                    format!("Operator '{op}' not supported between '{left}' and '{right}'")
                }
            }
            IssueKind::PossiblyInvalidOperand { op, left, right } => {
                format!("Operator '{op}' might not be supported between '{left}' and '{right}'")
            }
            IssueKind::PossiblyNullOperand { op, ty } => {
                format!("Operator '{op}' operand '{ty}' might be null")
            }
            IssueKind::DivisionByZero { op } => {
                format!("Division by zero: right operand of '{op}' is always 0")
            }
            IssueKind::RawObjectIteration { ty } => {
                format!("Cannot iterate over non-iterable object '{ty}'")
            }
            IssueKind::PossiblyRawObjectIteration { ty } => {
                format!("Cannot iterate over possibly non-iterable object '{ty}'")
            }
            IssueKind::InvalidGeneratorIteration { ty, send } => {
                format!("foreach sends null to '{ty}', but its send type is '{send}'")
            }
            IssueKind::MismatchingDocblockReturnType { declared, inferred } => {
                format!("Docblock return type '{declared}' does not match inferred '{inferred}'")
            }
            IssueKind::MismatchingDocblockParamType {
                param,
                declared,
                inferred,
            } => {
                format!(
                    "Docblock type '{declared}' for ${param} does not match inferred '{inferred}'"
                )
            }
            IssueKind::TypeCheckMismatch {
                var,
                expected,
                actual,
            } => {
                format!("Type of {var} is expected to be {expected}, got {actual}")
            }
            IssueKind::Trace {
                variable,
                type_info,
            } => {
                format!("Type of ${variable} is {type_info}")
            }

            IssueKind::InvalidArrayOffset { expected, actual } => {
                format!("Array offset expects '{expected}', got '{actual}'")
            }
            IssueKind::NonExistentArrayOffset { key } => {
                format!("Array offset '{key}' does not exist")
            }
            IssueKind::PossiblyInvalidArrayOffset { expected, actual } => {
                format!("Array offset might be invalid: expects '{expected}', got '{actual}'")
            }
            IssueKind::DuplicateArrayKey { key } => {
                format!("Array key {key} is duplicated — the earlier entry is silently overwritten")
            }

            IssueKind::RedundantCondition {
                always_true,
                unreachable,
            } => match unreachable {
                Some(branch) => {
                    format!("Condition is always {always_true}, so the {branch} is never reached")
                }
                None => format!("Condition is always {always_true}, so the check is redundant"),
            },
            IssueKind::RedundantCast { from, to } => {
                format!("Casting '{from}' to '{to}' is redundant")
            }
            IssueKind::UnnecessaryVarAnnotation { var } => {
                format!("@var annotation for ${var} is unnecessary")
            }
            IssueKind::TypeDoesNotContainType { left, right } => {
                format!("Type '{left}' can never contain type '{right}'")
            }
            IssueKind::ParadoxicalCondition { value } => {
                format!("Value {value} is duplicated; this branch can never be reached")
            }
            IssueKind::UnhandledMatchCondition { detail } => {
                format!("Unhandled match condition: {detail}")
            }
            IssueKind::DocblockTypeContradiction { expr, declared } => {
                format!("Type '{declared}' makes '{expr}' impossible — this can never hold")
            }
            IssueKind::ImpossibleIdenticalComparison { op, left, right } => {
                let result = if op == "===" { "false" } else { "true" };
                format!("'{op}' between '{left}' and '{right}' is always {result} — these types can never be identical")
            }
            IssueKind::ImpossibleLooseComparison { op, left, right } => {
                let result = if op == "==" { "false" } else { "true" };
                format!("'{op}' between '{left}' and '{right}' is always {result} — these types can never be loosely equal")
            }
            IssueKind::UnevaluatedCode { reason } => reason.clone(),
            IssueKind::IfThisIsMismatch {
                class,
                method,
                expected,
                actual,
            } => {
                format!(
                    "Cannot call {class}::{method}() — @if-this-is requires $this to be '{expected}', but it is '{actual}'"
                )
            }

            IssueKind::UnusedVariable { name } => format!("Variable ${name} is never read"),
            IssueKind::UnusedParam { name } => format!("Parameter ${name} is never used"),
            IssueKind::UnreachableCode => "Unreachable code detected".to_string(),
            IssueKind::UnusedMethod { class, method } => {
                format!("Private method {class}::{method}() is never called")
            }
            IssueKind::UnusedProperty { class, property } => {
                format!("Private property {class}::${property} is never read")
            }
            IssueKind::UnusedFunction { name } => {
                format!("Function {name}() is never called")
            }
            IssueKind::UnusedForeachValue { name } => {
                format!("Foreach value ${name} is never read")
            }
            IssueKind::UnusedClass { class } => {
                format!("Class {class} is never referenced")
            }
            IssueKind::UnusedConstant { class, constant } => {
                format!("Private constant {class}::{constant} is never used")
            }
            IssueKind::UnusedSuppress { kind } => {
                format!("Suppress annotation for '{kind}' is never used")
            }
            IssueKind::ArgumentTypeCoercion {
                param,
                fn_name,
                expected,
                actual,
            } => {
                format!("Argument ${param} of {fn_name}() expects '{expected}', got '{actual}' — coercion may fail at runtime")
            }
            IssueKind::PropertyTypeCoercion {
                property,
                expected,
                actual,
            } => {
                format!("Property ${property} expects '{expected}', cannot assign '{actual}' — coercion may fail at runtime")
            }
            IssueKind::ImpurePropertyAssignment { property } => {
                format!("Assigning to property {property} of a parameter in a pure or external-mutation-free context")
            }
            IssueKind::ImpureMethodCall { method } => {
                format!("Calling impure method {method}() in a pure or immutable context")
            }
            IssueKind::ImpureGlobalVariable { variable } => {
                format!("Using global variable ${variable} in a @pure function")
            }
            IssueKind::ImpureStaticVariable { variable } => {
                format!("Using static variable ${variable} in a @pure function")
            }
            IssueKind::ImpureByRefAssignment { variable } => {
                format!("Assigning to by-reference parameter ${variable} in a @pure function")
            }
            IssueKind::ImpureStaticPropertyAssignment { class, property } => {
                format!("Assigning to static property {class}::${property} in a @pure function")
            }
            IssueKind::ImpureStaticPropertyAccess { class, property } => {
                format!("Reading static property {class}::${property} in a @pure function")
            }
            IssueKind::ImpureFunctionCall { fn_name } => {
                format!("Calling impure function {fn_name}() in a @pure function")
            }
            IssueKind::ImmutablePropertyModification { receiver, property } => {
                format!("Assigning to property {property} of {receiver} in an immutable context (@psalm-immutable class or @psalm-mutation-free method)")
            }

            IssueKind::UnimplementedAbstractMethod { class, method } => {
                format!("Class {class} must implement abstract method {method}()")
            }
            IssueKind::UnimplementedInterfaceMethod {
                class,
                interface,
                method,
            } => {
                format!("Class {class} must implement {interface}::{method}() from interface")
            }
            IssueKind::MethodSignatureMismatch {
                class,
                method,
                detail,
            } => {
                format!("Method {class}::{method}() signature mismatch: {detail}")
            }
            IssueKind::OverriddenMethodAccess {
                class,
                method,
                parent,
                visibility,
            } => {
                let weaker = if visibility == "public" {
                    ""
                } else {
                    " or weaker"
                };
                format!("Access level to {class}::{method}() must be {visibility} (as in class {parent}){weaker}")
            }
            IssueKind::OverriddenPropertyAccess {
                class,
                property,
                parent,
                visibility,
            } => {
                let weaker = if visibility == "public" {
                    ""
                } else {
                    " or weaker"
                };
                format!("Access level to {class}::${property} must be {visibility} (as in class {parent}){weaker}")
            }
            IssueKind::PropertyTypeRedeclarationMismatch {
                class,
                property,
                parent,
                expected,
                covariant,
                before_php85,
            } => {
                if expected.is_empty() && *before_php85 {
                    format!(
                        "Type of {class}::${property} must not be defined (as in class {parent})"
                    )
                } else if expected.is_empty() {
                    format!(
                        "Type of {class}::${property} must be omitted to match the parent definition in class {parent}"
                    )
                } else {
                    let subtype = if *covariant { "subtype of " } else { "" };
                    format!(
                        "Type of {class}::${property} must be {subtype}{expected} (as in class {parent})"
                    )
                }
            }
            IssueKind::NonInvariantDocblockPropertyType {
                class,
                property,
                parent,
                expected,
                actual,
            } => format!(
                "Docblock type '{actual}' of {class}::${property} is not invariant with '{expected}' in class {parent}"
            ),
            IssueKind::ReadonlyPropertyRedeclarationMismatch {
                parent_class,
                class,
                property,
                parent_readonly,
            } => {
                if *parent_readonly {
                    format!(
                        "Cannot redeclare readonly property {parent_class}::${property} as non-readonly {class}::${property}"
                    )
                } else {
                    format!(
                        "Cannot redeclare non-readonly property {parent_class}::${property} as readonly {class}::${property}"
                    )
                }
            }
            IssueKind::StaticPropertyRedeclarationMismatch {
                parent_class,
                class,
                property,
                parent_static,
            } => {
                if *parent_static {
                    format!(
                        "Cannot redeclare static property {parent_class}::${property} as non-static {class}::${property}"
                    )
                } else {
                    format!(
                        "Cannot redeclare non-static property {parent_class}::${property} as static {class}::${property}"
                    )
                }
            }
            IssueKind::BackedEnumCaseTypeMismatch {
                expected, actual, ..
            } => format!("Enum case type {actual} does not match enum backing type {expected}"),
            IssueKind::DuplicateEnumCaseValue {
                enum_name,
                first_case,
                case_name,
            } => {
                format!(
                    "Duplicate value in enum {enum_name} for cases {first_case} and {case_name}"
                )
            }
            IssueKind::ReadonlyClassExtendsMismatch {
                parent,
                child,
                parent_readonly,
            } => {
                if *parent_readonly {
                    format!("Non-readonly class {child} cannot extend readonly class {parent}")
                } else {
                    format!("Readonly class {child} cannot extend non-readonly class {parent}")
                }
            }
            IssueKind::InvalidReadonlyPropertyDeclaration { class, property } => {
                format!("Readonly property {class}::${property} cannot have default value")
            }
            IssueKind::ReadonlyPropertyAssignment {
                class,
                property,
                unset: true,
            } => format!("Cannot unset readonly property {class}::${property}"),
            IssueKind::ReadonlyPropertyAssignment {
                class, property, ..
            } => {
                format!(
                    "Cannot assign to readonly property {class}::${property} outside of constructor"
                )
            }
            IssueKind::ReadonlyPropertyAlreadyInitialized { class, property } => {
                format!(
                    "Cannot modify readonly property {class}::${property} — already initialized"
                )
            }
            IssueKind::InvalidExtendClass {
                parent,
                child,
                reason,
            } => match reason {
                Some(reason) => reason.clone(),
                None => format!("Class {child} cannot extend final class {parent}"),
            },
            IssueKind::InvalidTemplateParam {
                name,
                expected_bound,
                actual,
            } => {
                if actual.split('|').any(|part| part == "false") {
                    format!(
                        "Template type '{name}' inferred as '{actual}' can be false and therefore does not satisfy bound '{expected_bound}'"
                    )
                } else {
                    format!(
                        "Template type '{name}' inferred as '{actual}' does not satisfy bound '{expected_bound}'"
                    )
                }
            }
            IssueKind::ShadowedTemplateParam { name } => {
                format!(
                    "Method template parameter '{name}' shadows class-level template parameter with the same name"
                )
            }
            IssueKind::FinalMethodOverridden {
                class,
                method,
                parent,
            } => {
                format!("Method {class}::{method}() cannot override final method from {parent}")
            }
            IssueKind::AbstractInstantiation { class } => {
                format!("Cannot instantiate abstract class {class}")
            }
            IssueKind::AbstractMethodCall { class, method } => {
                format!("Cannot call abstract method {class}::{method}()")
            }
            IssueKind::InterfaceInstantiation { class } => {
                format!("Cannot instantiate interface {class}")
            }
            IssueKind::EnumInstantiation { class } => format!("Cannot instantiate enum {class}"),
            IssueKind::TraitInstantiation { class } => format!("Cannot instantiate trait {class}"),
            IssueKind::InvalidDynamicProperty { class, property } => {
                format!("Cannot create dynamic property {class}::${property}")
            }
            IssueKind::DynamicPropertyCreation { class, property } => {
                format!("Creation of dynamic property {class}::${property} is deprecated")
            }
            IssueKind::InvalidOverride { class, member } => {
                let kind = if member.starts_with('$') {
                    "property"
                } else if member.ends_with("()") {
                    "method"
                } else {
                    "constant"
                };
                format!(
                    "{class}::{member} has #[\\Override] attribute, but no matching parent {kind} exists"
                )
            }

            IssueKind::TaintedInput { sink } => format!("Tainted input reaching sink '{sink}'"),
            IssueKind::TaintedHtml => "Tainted HTML output — possible XSS".to_string(),
            IssueKind::TaintedSql => "Tainted SQL query — possible SQL injection".to_string(),
            IssueKind::TaintedShell => {
                "Tainted shell command — possible command injection".to_string()
            }
            IssueKind::TaintedLlmPrompt => {
                "Tainted LLM prompt — possible prompt injection".to_string()
            }
            IssueKind::TaintedHeader => {
                "Tainted HTTP header — possible header injection or open redirect".to_string()
            }
            IssueKind::TaintedCookie => "Tainted cookie — possible cookie injection".to_string(),
            IssueKind::TaintedSsrf => {
                "Tainted URL — possible server-side request forgery".to_string()
            }
            IssueKind::TaintedLdap => "Tainted LDAP query — possible LDAP injection".to_string(),
            IssueKind::TaintedXpath => "Tainted XPath query — possible XPath injection".to_string(),
            IssueKind::TaintedCallable => {
                "Tainted callable — user input chooses the code that runs".to_string()
            }
            IssueKind::TaintedFile => "Tainted file path — possible path traversal".to_string(),
            IssueKind::TaintedInclude => {
                "Tainted include path — possible file inclusion".to_string()
            }
            IssueKind::TaintedEval => "Tainted code — possible code injection".to_string(),
            IssueKind::TaintedUnserialize => {
                "Tainted unserialize() payload — possible object injection".to_string()
            }
            IssueKind::TaintedMassAssignment { target } => format!("Tainted {target} — user input chooses what gets overwritten (mass assignment)"),
            IssueKind::TaintedCommandArgument => "Tainted command argument can start with '-' — possible argument injection".to_string(),
            IssueKind::QuotedShellEscape => "escapeshellarg() result placed inside quotes — its own quotes close them, so the value runs unquoted".to_string(),
            IssueKind::UnrestrictedFileUpload => "Uploaded file saved under the client's file name with no extension check — possible web shell upload".to_string(),
            IssueKind::HostHeaderInjection { target } => format!("{target} built from the request's Host header — the client can point it at their own server"),
            IssueKind::TaintedNoSql => "Tainted NoSQL query — possible NoSQL injection".to_string(),
            IssueKind::TaintedRegex => "Tainted regular expression — possible ReDoS or regex injection".to_string(),
            IssueKind::TaintedEnvironment => "Tainted environment or PHP setting — the client can switch the app's environment, inject LD_PRELOAD or change PHP's configuration".to_string(),
            IssueKind::UnescapedLikeWildcard => "Request data in a LIKE pattern without escaping % and _ — the client can match every row or force a slow scan".to_string(),
            IssueKind::UnquotedSqlEscape => "Quote-escaped request data placed in SQL outside quotes — escaping quotes doesn't stop injection there".to_string(),
            IssueKind::InsufficientHtmlEscape => "HTML-escaped request data placed where the escaping doesn't protect it — possible XSS".to_string(),
            IssueKind::MissingAuthorizationCheck { handler, missing, who } => format!("{handler} changes site state without {missing} — {who} can trigger it"),
            IssueKind::UntracedTaint { call, reason } => format!("Tainted data is passed to {call}, which can't be resolved because {reason}, so the sinks behind it aren't checked"),
            IssueKind::TaintedCsv => "Tainted CSV field — possible spreadsheet formula injection".to_string(),
            IssueKind::TaintedLog => "Tainted log message — possible log injection".to_string(),
            IssueKind::ResourceExhaustion { function } => format!("{function}() takes its size, count or duration straight from the request — possible denial of service"),
            IssueKind::SpoofableClientIp => "Client IP from a header the client can forge decides a check — possible IP allowlist bypass".to_string(),
            IssueKind::CodeAfterRedirect => "Location redirect isn't followed by exit — the code after it still runs".to_string(),
            IssueKind::InsecureCheckResult { reason } => format!("Insecure check: {reason}"),
            IssueKind::LdapAnonymousBind => "ldap_bind() with a request password that may be empty — an empty password is an anonymous bind, which succeeds".to_string(),
            IssueKind::InsecureFilePermissions { reason } => format!("Insecure file permissions: {reason}"),
            IssueKind::HardcodedCredential { what } => format!("Hard-coded credential: {what} is written in the source"),
            IssueKind::InsecureCors => "CORS reflects the request's Origin while allowing credentials — any site can read authenticated responses".to_string(),
            IssueKind::PredictableSeed { function } => format!("{function}() seeds the generator with a guessable value, so every mt_rand() and rand() result after it is predictable"),
            IssueKind::ObfuscatedCode => "Code run from decoded data — the shape of a web shell or backdoor".to_string(),
            IssueKind::InsecureTls { reason } => format!("TLS verification disabled: {reason} and anyone on the network can intercept the connection"),
            IssueKind::TimingUnsafeComparison { what } => format!("{what}, which returns sooner the fewer leading characters match; use hash_equals()"),
            IssueKind::MissingSensitiveParameter { param } => format!("Parameter ${param} looks like a secret but lacks #[\\SensitiveParameter], so its value can appear in stack traces and logs"),
            IssueKind::UnserializeGadget { class, method } => format!("{class}::{method}() makes a call an unserialized object controls: a dangerous call on its property, a method of any class, or any function"),
            IssueKind::UnsafeUnserialize => "unserialize() of non-literal data without allowed_classes can instantiate any class".to_string(),
            IssueKind::TaintedXml => "Tainted XML parsed with entity expansion, DTD loading or huge documents enabled — possible XXE or XML denial of service".to_string(),
            IssueKind::InsecureRandomness { context } => format!("Insecure randomness: {context} comes from a non-cryptographic generator; use random_bytes() or random_int()"),
            IssueKind::InsecureSessionConfig { reason } => format!("Insecure session handling: {reason}"),
            IssueKind::WeakCryptography { reason } => format!("Weak cryptography: {reason}"),
            IssueKind::InsecurePasswordHash { reason } => format!("Insecure password hashing: {reason}"),

            IssueKind::DeprecatedCall { name, message } => {
                let base = format!("Call to deprecated function {name}");
                append_deprecation_message(base, message)
            }
            IssueKind::DeprecatedProperty {
                class,
                property,
                message,
            } => {
                let base = format!("Property {class}::${property} is deprecated");
                append_deprecation_message(base, message)
            }
            IssueKind::DeprecatedConstant {
                class,
                constant,
                message,
            } => {
                let base = format!("Constant {class}::{constant} is deprecated");
                append_deprecation_message(base, message)
            }
            IssueKind::OptionalParameterBeforeRequired { message }
            | IssueKind::ImplicitlyNullableParameter { message }
            | IssueKind::DeprecatedSyntax { message } => message.clone(),
            IssueKind::DeprecatedInterface { name, message } => {
                let base = format!("Interface {name} is deprecated");
                append_deprecation_message(base, message)
            }
            IssueKind::DeprecatedTrait { name, message } => {
                let base = format!("Trait {name} is deprecated");
                append_deprecation_message(base, message)
            }
            IssueKind::DeprecatedMethodCall {
                class,
                method,
                message,
            } => {
                let base = format!("Call to deprecated method {class}::{method}");
                append_deprecation_message(base, message)
            }
            IssueKind::DeprecatedMethod {
                class,
                method,
                message,
            } => {
                let base = format!("Method {class}::{method}() is deprecated");
                append_deprecation_message(base, message)
            }
            IssueKind::DeprecatedClass { name, message } => {
                let base = format!("Class {name} is deprecated");
                append_deprecation_message(base, message)
            }
            IssueKind::InternalMethod { class, method } => {
                format!("Method {class}::{method}() is marked @internal")
            }
            IssueKind::MissingReturnType { fn_name } => {
                format!("Function {fn_name}() has no return type annotation")
            }
            IssueKind::MissingClosureReturnType => {
                "Closure has no return type annotation".to_string()
            }
            IssueKind::MissingParamType { fn_name, param } => {
                format!("Parameter ${param} of {fn_name}() has no type annotation")
            }
            IssueKind::MissingPropertyType { class, property } => {
                format!("Property {class}::${property} has no type annotation")
            }
            IssueKind::InvalidThrow { ty } => {
                format!("Thrown type '{ty}' does not extend Throwable")
            }
            IssueKind::InvalidCatch { ty } => {
                format!("Caught type '{ty}' does not extend Throwable")
            }
            IssueKind::UnreachableCatch { ty, shadowed_by } => {
                format!("Catch block for '{ty}' is unreachable — already caught by '{shadowed_by}'")
            }
            IssueKind::MissingThrowsDocblock { class } => {
                format!("Exception {class} is thrown but not declared in @throws")
            }
            IssueKind::ImplicitToStringCast { class } => {
                format!("Class {class} is implicitly cast to string")
            }
            IssueKind::ImplicitFloatToIntCast { from } => {
                format!("Implicit cast from {from} to int truncates the fractional part")
            }
            IssueKind::ParseError { message, code } => format!("{message} [{code}]"),
            IssueKind::CompileError { message, code } => {
                format!("{message} [{code}]")
            }
            IssueKind::InvalidDocblock { message } => message.clone(),
            IssueKind::UndefinedThrowsDocblock { name } => {
                format!("@throws class '{name}' does not exist")
            }
            IssueKind::InvalidDocblockType { message } => message.clone(),
            IssueKind::MixedArgument { param, fn_name } => {
                format!("Argument ${param} of {fn_name}() is mixed")
            }
            IssueKind::MixedAssignment { var } => {
                format!("Variable ${var} is assigned a mixed type")
            }
            IssueKind::MixedMethodCall { method } => {
                format!("Method {method}() called on mixed type")
            }
            IssueKind::UnsupportedReferenceUsage => {
                "Reference assignment is not supported".to_string()
            }
            IssueKind::NoInterfaceProperties { property } => {
                format!("Property ${property} is not defined on this interface")
            }
            IssueKind::UndefinedDocblockClass { name } => {
                format!("Docblock type '{name}' does not exist")
            }
            IssueKind::MissingConstructor { class } => {
                format!("Class {class} has uninitialized properties but no constructor")
            }
            IssueKind::PropertyPossiblyUninitialized { class, property } => {
                format!(
                    "Property {class}::${property} may be left uninitialized by the constructor"
                )
            }
            IssueKind::MixedFunctionCall => "Cannot call mixed type as a function".to_string(),
            IssueKind::MixedReturnStatement { declared } => {
                format!("Cannot return a mixed type from function with declared return type '{declared}'")
            }
            IssueKind::MixedPropertyFetch { property } => {
                format!("Property ${property} fetched on mixed type")
            }
            IssueKind::MixedPropertyAssignment { property } => {
                format!("Property ${property} assigned on mixed type")
            }
            IssueKind::MixedArrayAccess => "Array access on mixed type".to_string(),
            IssueKind::MixedArrayOffset => "Mixed type used as array offset".to_string(),
            IssueKind::MixedClone => "cannot clone mixed".to_string(),
            IssueKind::InvalidClone { ty, reason } => match reason {
                CloneFailure::NonObject => format!("cannot clone non-object {ty}"),
                CloneFailure::Enum => {
                    format!("Trying to clone an uncloneable object of class {ty}")
                }
                CloneFailure::PrivateMethod { owner, scope } => match scope {
                    Some(scope) => {
                        format!("Call to private method {owner}::__clone() from scope {scope}")
                    }
                    None => format!("Call to private method {owner}::__clone() from global scope"),
                },
            },
            IssueKind::PossiblyInvalidClone { ty } => {
                format!("cannot clone possibly non-object {ty}")
            }
            IssueKind::InvalidToString { class } => {
                format!("Method {class}::__toString() must return a string")
            }
            IssueKind::CircularInheritance { class } => {
                format!("Class {class} has a circular inheritance chain")
            }
            IssueKind::InvalidTraitUse { trait_name, reason } => {
                format!("Trait {trait_name} used incorrectly: {reason}")
            }
            IssueKind::WrongCaseFunction { used, canonical } => {
                format!("Function name '{used}' has incorrect casing; use '{canonical}'")
            }
            IssueKind::WrongCaseMethod {
                class,
                used,
                canonical,
            } => {
                format!("Method name '{class}::{used}' has incorrect casing; use '{canonical}'")
            }
            IssueKind::WrongCaseClass { used, canonical } => {
                format!("Class name '{used}' has incorrect casing; use '{canonical}'")
            }
            IssueKind::InvalidAttribute { message } => message.clone(),
            IssueKind::UndefinedAttributeClass { name } => {
                format!("Attribute class {name} does not exist")
            }
            IssueKind::ForbiddenCode { message } => message.clone(),
            IssueKind::DuplicateClass { name } => {
                format!("Class {name} has already been defined")
            }
            IssueKind::DuplicateInterface { name } => {
                format!("Interface {name} has already been defined")
            }
            IssueKind::DuplicateTrait { name } => {
                format!("Trait {name} has already been defined")
            }
            IssueKind::DuplicateEnum { name } => {
                format!("Enum {name} has already been defined")
            }
            IssueKind::DuplicateFunction { name } => {
                format!("Function {name}() has already been defined")
            }
            IssueKind::UseStatementHasNoEffect { name } => {
                format!("The use statement with non-compound name '{name}' has no effect")
            }
            IssueKind::PrivateFinalMethod { class, method } => {
                format!("Private method {class}::{method}() cannot be final as it is never overridden by other classes")
            }
            IssueKind::NoDiscardReturnIgnored { callee, message } => {
                let reason = message.as_deref().map(|m| format!(", {m}")).unwrap_or_default();
                format!("The return value of {callee}() should either be used or intentionally ignored by casting it as (void){reason}")
            }
            IssueKind::NonPublicMagicMethod { class, method } => {
                format!("The magic method {class}::{method}() must have public visibility")
            }
            IssueKind::AnalyzerError { message } => {
                format!("mir failed to analyze this file ({message}); please report it")
            }
            IssueKind::PluginIssue { message, .. } => message.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Issue
// ---------------------------------------------------------------------------

/// One hop of user-controlled data on its way to a taint sink.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaintStep {
    /// Source text of the expression holding the data at this hop.
    pub label: String,
    pub location: Location,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub kind: IssueKind,
    pub severity: Severity,
    pub location: Location,
    pub snippet: Option<String>,
    pub suppressed: bool,
    /// Where a taint issue's data came from, source first.
    #[serde(default)]
    pub taint_trace: Option<Box<[TaintStep]>>,
}

impl Issue {
    pub fn new(kind: IssueKind, location: Location) -> Self {
        let severity = kind.default_severity();
        Self {
            severity,
            kind,
            location,
            snippet: None,
            suppressed: false,
            taint_trace: None,
        }
    }

    pub fn with_snippet(mut self, snippet: impl Into<String>) -> Self {
        self.snippet = Some(snippet.into());
        self
    }

    pub fn suppress(mut self) -> Self {
        self.suppressed = true;
        self
    }
}

// ---------------------------------------------------------------------------
// IssueBuffer — collects issues for a single file pass
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct IssueBuffer {
    issues: Vec<Issue>,
    seen: HashSet<(&'static str, Arc<str>, u32, u16)>,
    /// Issue names suppressed at the file level (from `@psalm-suppress` / `@suppress` on the file docblock)
    file_suppressions: Vec<String>,
    discard: bool,
}

impl IssueBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn discarding(mut self) -> Self {
        self.discard = true;
        self
    }

    pub fn is_discarding(&self) -> bool {
        self.discard
    }

    pub fn add(&mut self, issue: Issue) {
        if self.discard {
            return;
        }
        let key = (
            issue.kind.name(),
            issue.location.file.clone(),
            issue.location.line,
            issue.location.col_start,
        );
        if self.seen.insert(key) {
            self.issues.push(issue);
        }
    }

    /// Whether an issue collected so far satisfies `pred`.
    pub fn any(&self, pred: impl Fn(&Issue) -> bool) -> bool {
        self.issues.iter().any(pred)
    }

    /// True when an issue that already explains a constant condition (an
    /// impossible comparison) starts inside `span`.
    pub fn has_impossible_comparison_within(&self, span: &Location) -> bool {
        self.issues.iter().any(|i| {
            matches!(
                i.kind,
                IssueKind::ImpossibleIdenticalComparison { .. }
                    | IssueKind::ImpossibleLooseComparison { .. }
                    | IssueKind::DocblockTypeContradiction { .. }
                    | IssueKind::TypeDoesNotContainType { .. }
            ) && i.location.file == span.file
                && (i.location.line, i.location.col_start) >= (span.line, span.col_start)
                && (i.location.line, i.location.col_start) < (span.line_end, span.col_end)
        })
    }

    pub fn add_suppression(&mut self, name: impl Into<String>) {
        self.file_suppressions.push(name.into());
    }

    /// Consume the buffer and return unsuppressed issues.
    pub fn into_issues(self) -> Vec<Issue> {
        self.issues
            .into_iter()
            .filter(|i| !i.suppressed)
            .filter(|i| {
                !self
                    .file_suppressions
                    .iter()
                    .any(|s| s == i.kind.display_name())
            })
            .collect()
    }

    /// Like `into_issues` but keeps suppressed issues (with `suppressed = true`)
    /// so callers that need to detect unused suppressions can see which issues
    /// were silenced. File-level suppressions are also marked `suppressed = true`
    /// rather than dropped.
    pub fn into_all_issues(self) -> Vec<Issue> {
        self.issues
            .into_iter()
            .map(|mut i| {
                if self
                    .file_suppressions
                    .iter()
                    .any(|s| s == i.kind.display_name())
                {
                    i.suppressed = true;
                }
                i
            })
            .collect()
    }

    /// Mark all issues added since index `from` as suppressed if their issue
    /// name appears in `suppressions`. Used for `@psalm-suppress` / `@suppress` on statements.
    pub fn suppress_range(&mut self, from: usize, suppressions: &[String]) {
        if suppressions.is_empty() {
            return;
        }
        for issue in self.issues[from..].iter_mut() {
            if suppressions.iter().any(|s| s == issue.kind.display_name()) {
                issue.suppressed = true;
            }
        }
    }

    /// Mark issues added since index `from` as suppressed when `pred` holds.
    pub fn suppress_range_where(&mut self, from: usize, pred: impl Fn(&Issue) -> bool) {
        for issue in self.issues[from..].iter_mut().filter(|i| pred(i)) {
            issue.suppressed = true;
        }
    }

    /// Current number of buffered issues. Use before analyzing a statement to
    /// get the `from` index for `suppress_range`.
    pub fn issue_count(&self) -> usize {
        self.issues.len()
    }

    /// Discard every issue added since index `mark`, un-marking their
    /// locations as `seen` so a later `add()` at the same spot isn't silently
    /// deduplicated away. Used to roll back a speculative analysis pass (e.g.
    /// an unstabilized loop fixed-point iteration) whose diagnostics were
    /// provisional and must not leak into the final result.
    pub fn truncate_to(&mut self, mark: usize) {
        for issue in self.issues.drain(mark..) {
            let key = (
                issue.kind.name(),
                issue.location.file.clone(),
                issue.location.line,
                issue.location.col_start,
            );
            self.seen.remove(&key);
        }
    }

    /// Remove and return the issues added since `mark` whose kind satisfies `pred`.
    pub fn take_since(&mut self, mark: usize, pred: impl Fn(&IssueKind) -> bool) -> Vec<Issue> {
        self.take_range(mark, self.issues.len(), pred)
    }

    /// Like `take_since`, limited to issues before index `end`.
    pub fn take_range(
        &mut self,
        mark: usize,
        mut end: usize,
        pred: impl Fn(&IssueKind) -> bool,
    ) -> Vec<Issue> {
        let mut taken = Vec::new();
        let mut i = mark;
        while i < end {
            if pred(&self.issues[i].kind) {
                let issue = self.issues.remove(i);
                self.seen.remove(&(
                    issue.kind.name(),
                    issue.location.file.clone(),
                    issue.location.line,
                    issue.location.col_start,
                ));
                end -= 1;
                taken.push(issue);
            } else {
                i += 1;
            }
        }
        taken
    }

    pub fn is_empty(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn len(&self) -> usize {
        self.issues.len()
    }

    pub fn error_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| !i.suppressed && i.severity == Severity::Error)
            .count()
    }

    pub fn warning_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| !i.suppressed && i.severity == Severity::Warning)
            .count()
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use std::collections::HashSet;

    /// Returns one instance of every `IssueKind` variant.
    ///
    /// Updating `IssueKind` without updating this list will compile (it's a
    /// regular `Vec`), but `codes_cover_every_variant` will catch the omission
    /// — the test below asserts the count matches the exhaustive `code()` arm.
    fn one_of_each() -> Vec<IssueKind> {
        let s = || String::new();
        vec![
            IssueKind::InvalidScope { in_class: false },
            IssueKind::NonStaticSelfCall {
                class: s(),
                method: s(),
            },
            IssueKind::DirectConstructorCall { class: s() },
            IssueKind::UndefinedVariable { name: s() },
            IssueKind::UndefinedFunction { name: s() },
            IssueKind::UndefinedMethod {
                class: s(),
                method: s(),
            },
            IssueKind::PossiblyUndefinedMethod {
                class: s(),
                method: s(),
            },
            IssueKind::UndefinedClass { name: s() },
            IssueKind::NotAnInterface { name: s() },
            IssueKind::UndefinedProperty {
                class: s(),
                property: s(),
            },
            IssueKind::UndefinedConstant { name: s() },
            IssueKind::InaccessibleClassConstant {
                class: s(),
                constant: s(),
            },
            IssueKind::InaccessibleProperty {
                class: s(),
                property: s(),
            },
            IssueKind::PossiblyUndefinedVariable { name: s() },
            IssueKind::UndefinedTrait { name: s() },
            IssueKind::TraitConstantAccessedDirectly {
                trait_name: s(),
                constant: s(),
            },
            IssueKind::UndefinedTraitAliasMethod {
                trait_name: Some(s()),
                method: s(),
            },
            IssueKind::ParentNotFound,
            IssueKind::NullArgument {
                param: s(),
                fn_name: s(),
            },
            IssueKind::NullPropertyFetch { property: s() },
            IssueKind::NullMethodCall { method: s() },
            IssueKind::NullArrayAccess,
            IssueKind::PossiblyNullArgument {
                param: s(),
                fn_name: s(),
            },
            IssueKind::PossiblyInvalidArgument {
                param: s(),
                fn_name: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::PossiblyNullPropertyFetch { property: s() },
            IssueKind::PossiblyNullMethodCall { method: s() },
            IssueKind::PossiblyNullArrayAccess,
            IssueKind::NullableReturnStatement {
                expected: s(),
                actual: s(),
            },
            IssueKind::InvalidReturnType {
                expected: s(),
                actual: s(),
            },
            IssueKind::LessSpecificReturnStatement {
                expected: s(),
                actual: s(),
            },
            IssueKind::InvalidArgument {
                param: s(),
                fn_name: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::InvalidScalarArgument {
                param: s(),
                fn_name: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::TooFewArguments {
                fn_name: s(),
                expected: 0,
                actual: 0,
            },
            IssueKind::TooManyArguments {
                fn_name: s(),
                expected: 0,
                actual: 0,
            },
            IssueKind::InvalidNamedArgument {
                fn_name: s(),
                name: s(),
                overwrites: false,
            },
            IssueKind::InvalidNamedArguments { fn_name: s() },
            IssueKind::InvalidPassByReference {
                fn_name: s(),
                param: s(),
            },
            IssueKind::InvalidPropertyFetch { ty: s() },
            IssueKind::InvalidMethodCall {
                method: s(),
                ty: s(),
            },
            IssueKind::InvalidMemberName {
                member: s(),
                ty: s(),
            },
            IssueKind::NativeResourceType { class: s() },
            IssueKind::InvalidUnpack { ty: s() },
            IssueKind::InvalidArrayAccess { ty: s() },
            IssueKind::PossiblyInvalidArrayAccess { ty: s() },
            IssueKind::InvalidArrayAssignment { ty: s() },
            IssueKind::InvalidPropertyAssignment {
                property: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::PossiblyNullPropertyAssignmentValue {
                property: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::PossiblyFalsePropertyAssignmentValue {
                property: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::PossiblyInvalidPropertyAssignmentValue {
                property: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::InvalidCast { from: s(), to: s() },
            IssueKind::InvalidStaticInvocation {
                class: s(),
                method: s(),
            },
            IssueKind::InvalidOperand {
                op: s(),
                left: s(),
                right: s(),
            },
            IssueKind::PossiblyInvalidOperand {
                op: s(),
                left: s(),
                right: s(),
            },
            IssueKind::PossiblyNullOperand { op: s(), ty: s() },
            IssueKind::DivisionByZero { op: s() },
            IssueKind::RawObjectIteration { ty: s() },
            IssueKind::PossiblyRawObjectIteration { ty: s() },
            IssueKind::InvalidGeneratorIteration { ty: s(), send: s() },
            IssueKind::MismatchingDocblockReturnType {
                declared: s(),
                inferred: s(),
            },
            IssueKind::MismatchingDocblockParamType {
                param: s(),
                declared: s(),
                inferred: s(),
            },
            IssueKind::TypeCheckMismatch {
                var: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::Trace {
                variable: s(),
                type_info: s(),
            },
            IssueKind::InvalidArrayOffset {
                expected: s(),
                actual: s(),
            },
            IssueKind::NonExistentArrayOffset { key: s() },
            IssueKind::PossiblyInvalidArrayOffset {
                expected: s(),
                actual: s(),
            },
            IssueKind::DuplicateArrayKey { key: s() },
            IssueKind::RedundantCondition {
                always_true: true,
                unreachable: None,
            },
            IssueKind::RedundantCast { from: s(), to: s() },
            IssueKind::UnnecessaryVarAnnotation { var: s() },
            IssueKind::TypeDoesNotContainType {
                left: s(),
                right: s(),
            },
            IssueKind::UnusedVariable { name: s() },
            IssueKind::UnusedParam { name: s() },
            IssueKind::UnreachableCode,
            IssueKind::UnhandledMatchCondition { detail: s() },
            IssueKind::UnusedMethod {
                class: s(),
                method: s(),
            },
            IssueKind::UnusedProperty {
                class: s(),
                property: s(),
            },
            IssueKind::UnusedFunction { name: s() },
            IssueKind::UnusedForeachValue { name: s() },
            IssueKind::UnusedClass { class: s() },
            IssueKind::UnusedConstant {
                class: s(),
                constant: s(),
            },
            IssueKind::UnusedSuppress { kind: s() },
            IssueKind::ArgumentTypeCoercion {
                param: s(),
                fn_name: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::PropertyTypeCoercion {
                property: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::ImpurePropertyAssignment { property: s() },
            IssueKind::ImpureMethodCall { method: s() },
            IssueKind::ImpureGlobalVariable { variable: s() },
            IssueKind::ImpureStaticVariable { variable: s() },
            IssueKind::ImpureByRefAssignment { variable: s() },
            IssueKind::ImpureStaticPropertyAssignment {
                class: s(),
                property: s(),
            },
            IssueKind::ImpureStaticPropertyAccess {
                class: s(),
                property: s(),
            },
            IssueKind::ImpureFunctionCall { fn_name: s() },
            IssueKind::ImmutablePropertyModification {
                receiver: s(),
                property: s(),
            },
            IssueKind::ReadonlyPropertyAssignment {
                class: s(),
                property: s(),
                unset: false,
            },
            IssueKind::ReadonlyPropertyAlreadyInitialized {
                class: s(),
                property: s(),
            },
            IssueKind::UnimplementedAbstractMethod {
                class: s(),
                method: s(),
            },
            IssueKind::UnimplementedInterfaceMethod {
                class: s(),
                interface: s(),
                method: s(),
            },
            IssueKind::MethodSignatureMismatch {
                class: s(),
                method: s(),
                detail: s(),
            },
            IssueKind::OverriddenMethodAccess {
                class: s(),
                method: s(),
                parent: s(),
                visibility: s(),
            },
            IssueKind::OverriddenPropertyAccess {
                class: s(),
                property: s(),
                parent: s(),
                visibility: s(),
            },
            IssueKind::PropertyTypeRedeclarationMismatch {
                class: s(),
                property: s(),
                parent: s(),
                expected: s(),
                covariant: false,
                before_php85: false,
            },
            IssueKind::NonInvariantDocblockPropertyType {
                class: s(),
                property: s(),
                parent: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::ReadonlyPropertyRedeclarationMismatch {
                parent_class: s(),
                class: s(),
                property: s(),
                parent_readonly: true,
            },
            IssueKind::StaticPropertyRedeclarationMismatch {
                parent_class: s(),
                class: s(),
                property: s(),
                parent_static: true,
            },
            IssueKind::ReadonlyClassExtendsMismatch {
                parent: s(),
                child: s(),
                parent_readonly: true,
            },
            IssueKind::InvalidReadonlyPropertyDeclaration {
                class: s(),
                property: s(),
            },
            IssueKind::BackedEnumCaseTypeMismatch {
                enum_name: s(),
                case_name: s(),
                expected: s(),
                actual: s(),
            },
            IssueKind::DuplicateEnumCaseValue {
                enum_name: s(),
                first_case: s(),
                case_name: s(),
            },
            IssueKind::InvalidExtendClass {
                parent: s(),
                child: s(),
                reason: None,
            },
            IssueKind::FinalMethodOverridden {
                class: s(),
                method: s(),
                parent: s(),
            },
            IssueKind::AbstractInstantiation { class: s() },
            IssueKind::AbstractMethodCall {
                class: s(),
                method: s(),
            },
            IssueKind::InterfaceInstantiation { class: s() },
            IssueKind::EnumInstantiation { class: s() },
            IssueKind::TraitInstantiation { class: s() },
            IssueKind::InvalidDynamicProperty {
                class: s(),
                property: s(),
            },
            IssueKind::DynamicPropertyCreation {
                class: s(),
                property: s(),
            },
            IssueKind::InvalidOverride {
                class: s(),
                member: s(),
            },
            IssueKind::CircularInheritance { class: s() },
            IssueKind::TaintedInput { sink: s() },
            IssueKind::TaintedHtml,
            IssueKind::TaintedSql,
            IssueKind::TaintedShell,
            IssueKind::TaintedLlmPrompt,
            IssueKind::TaintedHeader,
            IssueKind::TaintedCookie,
            IssueKind::TaintedSsrf,
            IssueKind::TaintedLdap,
            IssueKind::TaintedXpath,
            IssueKind::TaintedCallable,
            IssueKind::TaintedFile,
            IssueKind::TaintedInclude,
            IssueKind::TaintedEval,
            IssueKind::TaintedUnserialize,
            IssueKind::InsecurePasswordHash { reason: s() },
            IssueKind::WeakCryptography { reason: s() },
            IssueKind::InsecureSessionConfig { reason: s() },
            IssueKind::InsecureRandomness { context: s() },
            IssueKind::TaintedXml,
            IssueKind::UnsafeUnserialize,
            IssueKind::UnserializeGadget {
                class: s(),
                method: s(),
            },
            IssueKind::MissingSensitiveParameter { param: s() },
            IssueKind::ObfuscatedCode,
            IssueKind::InsecureTls { reason: s() },
            IssueKind::TimingUnsafeComparison { what: s() },
            IssueKind::PredictableSeed { function: s() },
            IssueKind::InsecureCors,
            IssueKind::HardcodedCredential { what: s() },
            IssueKind::InsecureFilePermissions { reason: s() },
            IssueKind::LdapAnonymousBind,
            IssueKind::InsecureCheckResult { reason: s() },
            IssueKind::CodeAfterRedirect,
            IssueKind::SpoofableClientIp,
            IssueKind::ResourceExhaustion { function: s() },
            IssueKind::TaintedLog,
            IssueKind::TaintedCsv,
            IssueKind::TaintedNoSql,
            IssueKind::TaintedRegex,
            IssueKind::TaintedEnvironment,
            IssueKind::UnescapedLikeWildcard,
            IssueKind::UnquotedSqlEscape,
            IssueKind::InsufficientHtmlEscape,
            IssueKind::MissingAuthorizationCheck {
                handler: s(),
                missing: s(),
                who: s(),
            },
            IssueKind::UntracedTaint {
                call: s(),
                reason: s(),
            },
            IssueKind::HostHeaderInjection { target: s() },
            IssueKind::UnrestrictedFileUpload,
            IssueKind::QuotedShellEscape,
            IssueKind::TaintedCommandArgument,
            IssueKind::TaintedMassAssignment { target: s() },
            IssueKind::InvalidTemplateParam {
                name: s(),
                expected_bound: s(),
                actual: s(),
            },
            IssueKind::ShadowedTemplateParam { name: s() },
            IssueKind::DeprecatedCall {
                name: s(),
                message: None,
            },
            IssueKind::DeprecatedProperty {
                class: s(),
                property: s(),
                message: None,
            },
            IssueKind::DeprecatedConstant {
                class: s(),
                constant: s(),
                message: None,
            },
            IssueKind::OptionalParameterBeforeRequired { message: s() },
            IssueKind::ImplicitlyNullableParameter { message: s() },
            IssueKind::DeprecatedSyntax { message: s() },
            IssueKind::DeprecatedInterface {
                name: s(),
                message: None,
            },
            IssueKind::DeprecatedTrait {
                name: s(),
                message: None,
            },
            IssueKind::DeprecatedMethodCall {
                class: s(),
                method: s(),
                message: None,
            },
            IssueKind::DeprecatedMethod {
                class: s(),
                method: s(),
                message: None,
            },
            IssueKind::DeprecatedClass {
                name: s(),
                message: None,
            },
            IssueKind::InternalMethod {
                class: s(),
                method: s(),
            },
            IssueKind::MissingReturnType { fn_name: s() },
            IssueKind::MissingClosureReturnType,
            IssueKind::MissingParamType {
                fn_name: s(),
                param: s(),
            },
            IssueKind::MissingPropertyType {
                class: s(),
                property: s(),
            },
            IssueKind::MissingThrowsDocblock { class: s() },
            IssueKind::InvalidDocblock { message: s() },
            IssueKind::UndefinedThrowsDocblock { name: s() },
            IssueKind::InvalidDocblockType { message: s() },
            IssueKind::MixedArgument {
                param: s(),
                fn_name: s(),
            },
            IssueKind::MixedAssignment { var: s() },
            IssueKind::MixedMethodCall { method: s() },
            IssueKind::UnsupportedReferenceUsage,
            IssueKind::NoInterfaceProperties { property: s() },
            IssueKind::UndefinedDocblockClass { name: s() },
            IssueKind::MissingConstructor { class: s() },
            IssueKind::PropertyPossiblyUninitialized {
                class: s(),
                property: s(),
            },
            IssueKind::MixedFunctionCall,
            IssueKind::MixedReturnStatement { declared: s() },
            IssueKind::MixedPropertyFetch { property: s() },
            IssueKind::MixedPropertyAssignment { property: s() },
            IssueKind::MixedArrayAccess,
            IssueKind::MixedArrayOffset,
            IssueKind::MixedClone,
            IssueKind::InvalidClone {
                ty: s(),
                reason: CloneFailure::NonObject,
            },
            IssueKind::PossiblyInvalidClone { ty: s() },
            IssueKind::InvalidToString { class: s() },
            IssueKind::InvalidTraitUse {
                trait_name: s(),
                reason: s(),
            },
            IssueKind::ParseError {
                message: s(),
                code: s(),
            },
            IssueKind::CompileError {
                message: s(),
                code: s(),
            },
            IssueKind::InvalidThrow { ty: s() },
            IssueKind::InvalidCatch { ty: s() },
            IssueKind::UnreachableCatch {
                ty: s(),
                shadowed_by: s(),
            },
            IssueKind::ImplicitToStringCast { class: s() },
            IssueKind::ImplicitFloatToIntCast { from: s() },
            IssueKind::WrongCaseFunction {
                used: s(),
                canonical: s(),
            },
            IssueKind::WrongCaseMethod {
                class: s(),
                used: s(),
                canonical: s(),
            },
            IssueKind::WrongCaseClass {
                used: s(),
                canonical: s(),
            },
            IssueKind::InvalidAttribute { message: s() },
            IssueKind::UndefinedAttributeClass { name: s() },
            IssueKind::ForbiddenCode { message: s() },
            IssueKind::DuplicateClass { name: s() },
            IssueKind::DuplicateInterface { name: s() },
            IssueKind::DuplicateTrait { name: s() },
            IssueKind::DuplicateEnum { name: s() },
            IssueKind::DuplicateFunction { name: s() },
            IssueKind::UseStatementHasNoEffect { name: s() },
            IssueKind::PrivateFinalMethod {
                class: s(),
                method: s(),
            },
            IssueKind::NonPublicMagicMethod {
                class: s(),
                method: s(),
            },
            IssueKind::NoDiscardReturnIgnored {
                callee: s(),
                message: None,
            },
            IssueKind::AnalyzerError { message: s() },
        ]
    }

    #[test]
    fn codes_have_expected_shape() {
        for kind in one_of_each() {
            let code = kind.code();
            assert!(
                code.len() == 7
                    && code.starts_with("MIR")
                    && code[3..].chars().all(|c| c.is_ascii_digit()),
                "code {code:?} for {} does not match MIR####",
                kind.name(),
            );
        }
    }

    #[test]
    fn codes_are_unique() {
        let kinds = one_of_each();
        let mut seen: HashSet<&'static str> = HashSet::new();
        for kind in &kinds {
            assert!(
                seen.insert(kind.code()),
                "duplicate code {} (variant {})",
                kind.code(),
                kind.name(),
            );
        }
    }

    #[test]
    fn default_severity_for_code_round_trips() {
        for kind in one_of_each() {
            let code = kind.code();
            assert_eq!(
                IssueKind::default_severity_for_code(code),
                Some(kind.default_severity()),
                "severity mismatch for {code} (variant {})",
                kind.name(),
            );
        }
    }

    #[test]
    fn default_severity_for_code_unknown_returns_none() {
        assert_eq!(IssueKind::default_severity_for_code("MIR9999"), None);
        assert_eq!(IssueKind::default_severity_for_code(""), None);
        assert_eq!(IssueKind::default_severity_for_code("mir0001"), None);
    }

    /// Guards against forgetting to add a new variant to `one_of_each()`.
    /// If you add a variant, add it to `one_of_each()` *and* bump this count.
    #[test]
    fn one_of_each_has_every_variant() {
        // If this assertion fires after you added a new variant, also add it
        // to `one_of_each()` so the uniqueness and shape tests cover it.
        assert_eq!(one_of_each().len(), 232);
    }
}
