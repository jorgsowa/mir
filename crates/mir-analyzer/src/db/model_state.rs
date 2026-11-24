//! Joomla list model state keys a model's `populateState()` fills from filtered request reads.

use std::sync::Arc;

use mir_types::Name;
use php_ast::owned::{ClassMemberKind, Expr, ExprKind, StmtKind};
use rustc_hash::FxHashMap;

use crate::ast_ext::ByteStringExt as _;
use crate::db::{MirDatabase, SourceFile};

/// For each class of the file, the state keys every `$this->setState('key', $value)` in its
/// `populateState()` sets to a filtered request read: `getUserStateFromRequest()` with an
/// `int` or `cmd` type, an `$input->getInt()`-style getter, or an `(int)` cast.
#[salsa::tracked]
pub(crate) fn file_filtered_model_state(
    db: &dyn MirDatabase,
    file: SourceFile,
) -> Arc<FxHashMap<Name, Arc<[Arc<str>]>>> {
    let path = Arc::clone(file.path(db));
    let version = crate::db::queries::db_php_version(db);
    let text = &file.text(db);
    let parsed = db.batch_parse(&path, text, version).unwrap_or_else(|| {
        Arc::new(crate::recursion::parse_for_file(
            &path,
            text.as_ref(),
            version,
        ))
    });
    let mut out = FxHashMap::default();
    crate::body_analysis::for_each_file_scope_decl(&parsed.program.stmts, &mut |stmt| {
        let StmtKind::Class(decl) = &stmt.kind else {
            return;
        };
        let Some(name) = decl.name.as_ref().and_then(|n| n.as_str()) else {
            return;
        };
        let populate = decl
            .body
            .members
            .iter()
            .find_map(|member| match &member.kind {
                ClassMemberKind::Method(m)
                    if m.name
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("populateState")) =>
                {
                    m.body.as_ref()
                }
                _ => None,
            });
        let Some(body) = populate else {
            return;
        };
        let mut filtered_vars: Vec<&str> = Vec::new();
        let mut keys: Vec<(Arc<str>, bool)> = Vec::new();
        for stmt in body.stmts.iter() {
            let StmtKind::Expression(e) = &stmt.kind else {
                continue;
            };
            match &e.kind {
                ExprKind::Assign(a) => {
                    if let ExprKind::Variable(var) = &a.target.kind {
                        let var = var.trim_start_matches('$');
                        filtered_vars.retain(|v| *v != var);
                        if is_filtered_read(&a.value, &filtered_vars) {
                            filtered_vars.push(var);
                        }
                    }
                }
                ExprKind::MethodCall(mc) => {
                    let set_state = matches!(&mc.object.kind, ExprKind::Variable(v) if v.trim_start_matches('$') == "this")
                        && matches!(&mc.method.kind, ExprKind::Identifier(m) if m.eq_ignore_ascii_case("setState"));
                    let (Some(key), Some(value)) = (
                        mc.args.first().and_then(|a| a.value()),
                        mc.args.get(1).and_then(|a| a.value()),
                    ) else {
                        continue;
                    };
                    let ExprKind::String(key) = &key.kind else {
                        continue;
                    };
                    if set_state {
                        keys.push((
                            Arc::from(key.as_str().to_ascii_lowercase()),
                            is_filtered_read(value, &filtered_vars),
                        ));
                    }
                }
                _ => {}
            }
        }
        let mut filtered: Vec<Arc<str>> = Vec::new();
        for (key, _) in keys.iter().filter(|(_, ok)| *ok) {
            if keys.iter().all(|(k, ok)| k != key || *ok) && !filtered.contains(key) {
                filtered.push(Arc::clone(key));
            }
        }
        if !filtered.is_empty() {
            let class = Name::new(&crate::db::prefix_file_namespace(db, &path, name));
            out.insert(class, Arc::from(filtered));
        }
    });
    Arc::new(out)
}

fn is_filtered_read(value: &Expr, filtered_vars: &[&str]) -> bool {
    use php_ast::ast::CastKind;
    match &value.kind {
        ExprKind::Parenthesized(inner) => is_filtered_read(inner, filtered_vars),
        ExprKind::Variable(v) => filtered_vars.contains(&v.trim_start_matches('$')),
        ExprKind::Cast(CastKind::Int | CastKind::Float | CastKind::Bool, _) => true,
        ExprKind::MethodCall(mc) => {
            let ExprKind::Identifier(method) = &mc.method.kind else {
                return false;
            };
            let method = crate::util::php_ident_lowercase(method);
            match method.as_str() {
                "getuserstatefromrequest" => matches!(
                    mc.args.get(3).and_then(|a| a.value()).map(|v| &v.kind),
                    Some(ExprKind::String(filter)) if crate::taint::is_filtering_input_type(filter.as_str())
                ),
                "getint" | "getuint" | "getfloat" | "getbool" | "getcmd" | "getword"
                | "getalnum" => true,
                _ => false,
            }
        }
        _ => false,
    }
}
