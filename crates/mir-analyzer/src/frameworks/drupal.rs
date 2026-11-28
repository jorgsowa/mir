//! Drupal render arrays: keys starting with `#` are properties, any other key is a child element.

use php_ast::owned::{Expr, ExprKind};

use crate::ast_ext::NameResolveExt as _;
use crate::db::MirDatabase;
use crate::flow_state::{FlowState, LiteralValues};

const ELEMENT: &str = "Drupal\\Core\\Render\\Element";

/// The element label key standing for every child of a parameter's render array.
pub(crate) fn children_key() -> mir_types::Name {
    mir_types::Name::new("\u{0}children")
}

/// A key of a render array that names a child element rather than a property.
pub(crate) fn is_child_key(key: &str) -> bool {
    !key.starts_with('#')
}

/// `Element::children($a)` or `Element::getVisibleChildren($a)`, or a variable holding its result.
pub(crate) fn lists_child_keys(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
    file: &str,
) -> bool {
    match &expr.kind {
        ExprKind::Parenthesized(inner) => lists_child_keys(inner, ctx, db, file),
        ExprKind::Variable(name) => matches!(
            ctx.literal_values
                .get(&mir_types::Name::from(name.trim_start_matches('$'))),
            Some(LiteralValues::ChildKeys)
        ),
        ExprKind::StaticMethodCall(smc) => {
            let ExprKind::Identifier(method) = &smc.method.kind else {
                return false;
            };
            (method.eq_ignore_ascii_case("children")
                || method.eq_ignore_ascii_case("getVisibleChildren"))
                && smc
                    .class
                    .kind
                    .resolve_name_ref(db, file)
                    .is_some_and(|class| class.trim_start_matches('\\') == ELEMENT)
        }
        _ => false,
    }
}

/// A key variable that holds one of a render array's child keys.
pub(crate) fn is_child_key_var(index: Option<&Expr>, ctx: &FlowState) -> bool {
    let Some(ExprKind::Variable(name)) = index.map(|e| &e.kind) else {
        return false;
    };
    matches!(
        ctx.literal_values
            .get(&mir_types::Name::from(name.trim_start_matches('$'))),
        Some(LiteralValues::ChildKey)
    )
}
