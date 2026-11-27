use std::sync::Arc;

use super::helpers::extract_simple_var;
use super::ExpressionAnalyzer;
use crate::ast_ext::NameResolveExt as _;
use crate::db::MirDatabase;
use crate::flow_state::FlowState;
use crate::symbol::ReferenceKind;
use mir_issues::{IssueKind, Severity};
use mir_types::{Atomic, Type};
use php_ast::ast::NameKind;
use php_ast::owned::{Expr, ExprKind, Name};

impl<'a> ExpressionAnalyzer<'a> {
    pub(super) fn analyze_variable(
        &mut self,
        name: &str,
        expr: &Expr,
        ctx: &mut FlowState,
    ) -> Type {
        let name_str = name.trim_start_matches('$');
        // Interned once: this runs for every `$var` read, and each string-keyed
        // FlowState call would re-hash + lock the global interner.
        let sym = mir_types::Name::from(name_str);
        // View template files (blade templates and files under resources/views/) have
        // variables injected from the calling scope, so undefined-variable diagnostics
        // are false positives there.
        if !ctx.var_is_defined_sym(sym)
            && !self.in_existence_check
            && !ctx.has_dynamic_var_def
            && !crate::diagnostics::is_view_template_path(&self.file)
        {
            if ctx.var_possibly_defined_sym(sym) {
                self.emit(
                    IssueKind::PossiblyUndefinedVariable {
                        name: name_str.to_string(),
                    },
                    Severity::Warning,
                    expr.span,
                );
            } else if name_str == "this" {
                self.emit(
                    IssueKind::InvalidScope {
                        in_class: ctx.self_fqcn.is_some(),
                    },
                    Severity::Error,
                    expr.span,
                );
            } else {
                self.emit(
                    IssueKind::UndefinedVariable {
                        name: name_str.to_string(),
                    },
                    Severity::Error,
                    expr.span,
                );
            }
        }
        // Purity check: a bare (whole-array) superglobal read (`return
        // $_SERVER;`) reaches the same external mutable state as
        // `$_SERVER['x']`, already checked in arrays.rs::analyze_array_access
        // — but only for the indexed-access shape. Skipped when THIS read is
        // itself that check's own array-access base (`in_array_access_base`),
        // since that call site already emits its own check for the whole
        // expression; without the guard this would double-report the same
        // access at two different spans.
        if ctx.is_in_pure_fn
            && !self.in_array_access_base
            && crate::util::is_superglobal_name(name_str)
        {
            self.emit(
                IssueKind::ImpureGlobalVariable {
                    variable: name_str.to_string(),
                },
                Severity::Warning,
                expr.span,
            );
        }
        ctx.mark_read(sym);
        ctx.mark_consumed_sym(sym);
        let ty = if name_str == "this" && !ctx.var_is_defined_sym(sym) {
            Type::never()
        } else {
            let ty = ctx.get_var_sym(sym);
            // At file scope a variable no statement here assigned is the global itself.
            if ty.is_mixed() && !ctx.in_function_like && !ctx.assigned_vars.contains(&sym) {
                self.db.global_var_type(name_str).unwrap_or(ty)
            } else {
                ty
            }
        };
        if self.collect_symbols || self.collect_resolved_navigation_facts {
            self.record_symbol(
                expr.span,
                ReferenceKind::Variable(Arc::from(name_str)),
                ty.clone(),
            );
        }
        ty
    }

    pub(super) fn analyze_variable_variable(&mut self, inner: &Expr, ctx: &mut FlowState) -> Type {
        let inner_ty = self.analyze(inner, ctx);
        // `$$name` where `$name` holds a known literal string (or union of
        // them) resolves to that variable's OWN real type. A non-literal-string `$name`
        // (or no `$name` at all) stays `mixed`: the accessed variable is
        // genuinely unknown.
        let mut result = Type::empty();
        if let Some(var_name) = extract_simple_var(inner) {
            ctx.mark_read(mir_types::Name::from(var_name));
            for atomic in &inner_ty.types {
                if let Atomic::TLiteralString(accessed_var_name) = atomic {
                    ctx.mark_read(mir_types::Name::from(accessed_var_name.as_ref()));
                    result.merge_with(&ctx.get_var(accessed_var_name.as_ref()));
                }
            }
        }
        if result.is_empty() {
            Type::mixed()
        } else {
            result
        }
    }

    pub(super) fn analyze_constant(
        &mut self,
        name: &Name,
        expr: &Expr,
        ctx: &mut FlowState,
    ) -> Type {
        let GlobalConstantLookup {
            name_str,
            ns_qualified,
            resolved,
        } = lookup_global_constant(self.db, &self.file, name);

        if let Some((fqn, ty)) = resolved {
            let ty = if crate::stubs::is_builtin_constant(&fqn) {
                builtin_constant_text(ty)
            } else {
                ty
            };
            self.record_global_constant_ref(&fqn, expr.span);
            self.record_symbol(
                expr.span,
                ReferenceKind::GlobalConstant(Arc::from(fqn.as_str())),
                ty.clone(),
            );
            ty
        } else if ctx.defined_guards.contains(name_str.as_str())
            || ns_qualified
                .as_deref()
                .is_some_and(|q| ctx.defined_guards.contains(q))
        {
            // Guarded by `defined('NAME')` — the constant is defined at runtime.
            Type::mixed()
        } else {
            self.emit(
                IssueKind::UndefinedConstant {
                    name: name_str.to_string(),
                },
                Severity::Error,
                expr.span,
            );
            Type::mixed()
        }
    }
}

/// A predefined string constant such as `DIRECTORY_SEPARATOR` or `PHP_OS_FAMILY` is fixed by
/// the platform, never by input, so it counts as literal text.
fn builtin_constant_text(ty: Type) -> Type {
    let runtime_string = |a: &mir_types::Atomic| {
        matches!(
            a,
            mir_types::Atomic::TString
                | mir_types::Atomic::TNonEmptyString
                | mir_types::Atomic::TNonFalsyString
        )
    };
    if ty.types.is_empty() || !ty.types.iter().all(runtime_string) {
        return ty;
    }
    let non_empty = ty
        .types
        .iter()
        .all(|a| !matches!(a, mir_types::Atomic::TString));
    crate::expr::helpers::literal_string(non_empty)
}

struct GlobalConstantLookup {
    name_str: String,
    ns_qualified: Option<String>,
    resolved: Option<(String, Type)>,
}

fn lookup_global_constant(db: &dyn MirDatabase, file: &str, name: &Name) -> GlobalConstantLookup {
    let joined = name.as_str();
    let namespace = db.file_namespace(file);
    let in_namespace = |n: &str| namespace.as_ref().map(|ns| format!("{ns}\\{n}"));
    // Only unqualified names fall back to the global constant.
    let exact = match name.kind {
        NameKind::FullyQualified => Some(joined.to_string()),
        NameKind::Relative => Some(in_namespace(joined).unwrap_or_else(|| joined.to_string())),
        NameKind::Qualified => Some(crate::ast_ext::resolve_ast_name(name, db, file)),
        _ => None,
    };
    let name_str: &str = exact.as_deref().unwrap_or(joined);
    let ns_qualified = if exact.is_some() {
        None
    } else {
        in_namespace(name_str)
    };

    let resolve_pull = |fqn: &str| -> Option<mir_types::Type> {
        let here = crate::db::Fqcn::from_str(db, fqn);
        crate::db::find_global_constant(db, here).map(|arc_union| (*arc_union).clone())
    };

    let imported = (name.kind == NameKind::Unqualified)
        .then(|| crate::ast_ext::imported_constant(db, file, name_str))
        .flatten();

    let resolved = imported
        .as_deref()
        .and_then(|fqn| resolve_pull(fqn).map(|ty| (fqn.to_string(), ty)))
        .or_else(|| {
            ns_qualified
                .as_deref()
                .and_then(|fqn| resolve_pull(fqn).map(|ty| (fqn.to_string(), ty)))
        })
        .or_else(|| resolve_pull(name_str).map(|ty| (name_str.to_string(), ty)));

    GlobalConstantLookup {
        name_str: name_str.to_string(),
        ns_qualified,
        resolved,
    }
}

/// The declared value of `NAME`, `self::NAME` or `Foo::NAME`; `static::` can be overridden.
pub(crate) fn constant_expr_type(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> Option<Type> {
    match &expr.kind {
        ExprKind::Parenthesized(inner) => constant_expr_type(inner, ctx, db, file),
        ExprKind::Name(name) if name.kind != NameKind::Error => {
            lookup_global_constant(db, file, name)
                .resolved
                .map(|(_, ty)| ty)
        }
        ExprKind::ClassConstAccess(cca) => {
            let class = cca.class.kind.resolve_name_ref(db, file)?;
            let class = match class.as_str() {
                "self" => ctx.self_fqcn.as_deref()?,
                "parent" => ctx.parent_fqcn.as_deref()?,
                "static" => return None,
                named => named,
            };
            let ExprKind::Identifier(member) = &cca.member.kind else {
                return None;
            };
            let here = crate::db::Fqcn::from_str(db, class);
            let (_, def) = crate::db::find_class_constant_in_chain(db, here, member)?;
            Some(def.literal_value.unwrap_or(def.ty))
        }
        _ => None,
    }
}
