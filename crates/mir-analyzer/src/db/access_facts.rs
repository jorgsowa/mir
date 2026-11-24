//! Per declaration: whether a body changes site state, checks the user's capability or a
//! nonce, and which of the program's own functions and methods it calls. WordPress hook
//! handlers are judged on these, followed through calls.

use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameResolveExt as _;
use std::ops::ControlFlow;
use std::sync::Arc;

use mir_types::Name;
use php_ast::owned::visitor::OwnedVisitor;
use php_ast::owned::{Block, ClassMemberKind, Expr, ExprKind, StmtKind};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::db::{MirDatabase, SourceFile};

/// Functions that change options, content, users, roles or files.
const STATE_WRITERS: &[&str] = &[
    "update_option",
    "add_option",
    "delete_option",
    "update_site_option",
    "add_site_option",
    "delete_site_option",
    "update_network_option",
    "delete_network_option",
    "update_user_option",
    "delete_user_option",
    "update_metadata",
    "add_metadata",
    "delete_metadata",
    "update_post_meta",
    "add_post_meta",
    "delete_post_meta",
    "update_user_meta",
    "add_user_meta",
    "delete_user_meta",
    "update_term_meta",
    "add_term_meta",
    "delete_term_meta",
    "update_comment_meta",
    "add_comment_meta",
    "delete_comment_meta",
    "wp_insert_post",
    "wp_update_post",
    "wp_delete_post",
    "wp_trash_post",
    "wp_publish_post",
    "wp_insert_attachment",
    "wp_delete_attachment",
    "wp_insert_user",
    "wp_update_user",
    "wp_create_user",
    "wp_delete_user",
    "wp_set_password",
    "wp_insert_term",
    "wp_update_term",
    "wp_delete_term",
    "wp_set_object_terms",
    "wp_set_post_terms",
    "wp_insert_comment",
    "wp_update_comment",
    "wp_delete_comment",
    "set_theme_mod",
    "remove_theme_mod",
    "switch_theme",
    "activate_plugin",
    "activate_plugins",
    "deactivate_plugins",
    "delete_plugins",
    "file_put_contents",
    "unlink",
    "rename",
    "copy",
    "move_uploaded_file",
    "wp_handle_upload",
    "wp_delete_file",
];

/// Writers a handler for visitors who aren't logged in has no business calling: site options,
/// accounts, plugins, themes and files.
const PRIVILEGED_WRITERS: &[&str] = &[
    "update_option",
    "add_option",
    "delete_option",
    "update_site_option",
    "add_site_option",
    "delete_site_option",
    "update_network_option",
    "delete_network_option",
    "update_user_option",
    "update_user_meta",
    "wp_insert_user",
    "wp_update_user",
    "wp_create_user",
    "wp_delete_user",
    "wp_set_password",
    "switch_theme",
    "activate_plugin",
    "activate_plugins",
    "deactivate_plugins",
    "delete_plugins",
    "file_put_contents",
    "unlink",
    "rename",
    "copy",
];

/// Methods that change a user's role or capabilities.
const ROLE_WRITERS: &[&str] = &[
    "set_role",
    "add_role",
    "remove_role",
    "add_cap",
    "remove_cap",
];

/// `$wpdb` methods that write to the database.
const WPDB_WRITERS: &[&str] = &["insert", "update", "delete", "replace", "query"];

/// Checks of what the current user may do. `is_admin()` only says the request is for an admin
/// page, which every `admin-ajax.php` request is.
const CAPABILITY_CHECKS: &[&str] = &[
    "current_user_can",
    "current_user_can_for_blog",
    "current_user_can_for_site",
    "user_can",
    "author_can",
    "is_super_admin",
];

const NONCE_CHECKS: &[&str] = &[
    "check_ajax_referer",
    "check_admin_referer",
    "wp_verify_nonce",
];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Callee {
    Function(Name),
    /// A class and a lowercased method name.
    Method(Name, Name),
}

/// What one body does, before following its calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AccessFacts {
    pub(crate) writes_state: bool,
    /// Writes options, accounts, roles, plugins, themes or files.
    pub(crate) writes_privileged: bool,
    pub(crate) checks_capability: bool,
    pub(crate) checks_nonce: bool,
    callees: Vec<Callee>,
}

impl AccessFacts {
    fn merge(&mut self, other: &AccessFacts) {
        self.writes_state |= other.writes_state;
        self.writes_privileged |= other.writes_privileged;
        self.checks_capability |= other.checks_capability;
        self.checks_nonce |= other.checks_nonce;
    }
}

/// A function's FQN, or a class and its lowercased method name.
type DeclKey = (Name, Option<Name>);

#[salsa::tracked]
pub(crate) fn file_access_facts(
    db: &dyn MirDatabase,
    file: SourceFile,
) -> Arc<FxHashMap<DeclKey, AccessFacts>> {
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
        let _scope = crate::db::ns_scope::enter(db, &path, stmt.span.start);
        let resolve = |name: &str| Name::new(&crate::db::prefix_file_namespace(db, &path, name));
        let mut methods = |fqcn: Name, members: &[php_ast::owned::ClassMember]| {
            for member in members {
                if let ClassMemberKind::Method(m) = &member.kind {
                    if let (Some(body), Some(name)) = (&m.body, m.name.as_str()) {
                        let facts = scan_block(db, &path, Some(fqcn), body);
                        let method = Name::new(&crate::util::php_ident_lowercase(name));
                        out.insert((fqcn, Some(method)), facts);
                    }
                }
            }
        };
        match &stmt.kind {
            StmtKind::Function(decl) => {
                let fqn = resolve(decl.name.as_str().unwrap_or(""));
                out.insert((fqn, None), scan_block(db, &path, None, &decl.body));
            }
            StmtKind::Class(decl) => {
                if let Some(name) = decl.name.as_ref().and_then(|n| n.as_str()) {
                    methods(resolve(name), &decl.body.members);
                }
            }
            StmtKind::Trait(decl) => {
                methods(
                    resolve(decl.name.as_str().unwrap_or("")),
                    &decl.body.members,
                );
            }
            _ => {}
        }
    });
    Arc::new(out)
}

fn scan_block(db: &dyn MirDatabase, path: &str, class: Option<Name>, block: &Block) -> AccessFacts {
    let mut scan = Scan {
        db,
        path,
        class,
        facts: AccessFacts::default(),
    };
    let _ = crate::recursion::walk_block(&mut scan, block);
    scan.facts
}

/// [`AccessFacts`] of a closure or arrow function body written at a hook registration.
pub(crate) fn closure_access_facts(
    db: &dyn MirDatabase,
    path: &str,
    class: Option<&str>,
    callback: &Expr,
) -> Option<AccessFacts> {
    let mut scan = Scan {
        db,
        path,
        class: class.map(Name::new),
        facts: AccessFacts::default(),
    };
    match &callback.kind {
        ExprKind::Closure(c) => {
            let _ = crate::recursion::walk_block(&mut scan, &c.body);
        }
        ExprKind::ArrowFunction(af) => {
            let _ = scan.visit_expr(&af.body);
        }
        _ => return None,
    }
    Some(scan.facts)
}

struct Scan<'a> {
    db: &'a dyn MirDatabase,
    path: &'a str,
    class: Option<Name>,
    facts: AccessFacts,
}

impl Scan<'_> {
    fn push(&mut self, callee: Callee) {
        if !self.facts.callees.contains(&callee) {
            self.facts.callees.push(callee);
        }
    }

    fn own_class(&self, class: &Expr) -> Option<Name> {
        let name = class.kind.resolve_name_ref(self.db, self.path)?;
        match name.to_ascii_lowercase().as_str() {
            "self" | "static" => self.class,
            _ => None,
        }
    }
}

fn is_wpdb(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Variable(name) => name.as_ref() == "wpdb",
        ExprKind::PropertyAccess(pa) => {
            matches!(&pa.property.kind, ExprKind::Identifier(p) if p.as_ref() == "wpdb")
        }
        ExprKind::ArrayAccess(aa) => {
            matches!(&aa.array.kind, ExprKind::Variable(g) if g.as_ref() == "GLOBALS")
                && matches!(aa.index.as_ref().map(|i| &i.kind), Some(ExprKind::String(k)) if k.as_str() == "wpdb")
        }
        _ => false,
    }
}

impl OwnedVisitor for Scan<'_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &php_ast::owned::Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Function(_) | StmtKind::Class(_) => ControlFlow::Continue(()),
            _ => crate::recursion::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::FunctionCall(fc) => {
                if let Some(name) = fc.name.kind.function_ref(self.db, self.path) {
                    let lower =
                        crate::util::php_ident_lowercase(name.global.unwrap_or(&name.qualified));
                    if CAPABILITY_CHECKS.contains(&lower.as_str()) {
                        self.facts.checks_capability = true;
                    } else if NONCE_CHECKS.contains(&lower.as_str()) {
                        self.facts.checks_nonce = true;
                    } else if STATE_WRITERS.contains(&lower.as_str()) {
                        self.facts.writes_state = true;
                        self.facts.writes_privileged |=
                            PRIVILEGED_WRITERS.contains(&lower.as_str());
                    } else if !crate::stubs::is_builtin_function(&lower) {
                        self.push(Callee::Function(Name::new(&name.qualified)));
                    }
                }
            }
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
                if let ExprKind::Identifier(method) = &mc.method.kind {
                    let lower = method.to_ascii_lowercase();
                    if lower == "has_cap" {
                        self.facts.checks_capability = true;
                    } else if ROLE_WRITERS.contains(&lower.as_str()) {
                        self.facts.writes_state = true;
                        self.facts.writes_privileged = true;
                    } else if WPDB_WRITERS.contains(&lower.as_str()) && is_wpdb(&mc.object) {
                        self.facts.writes_state = true;
                    } else if let (ExprKind::Variable(var), Some(class)) =
                        (&mc.object.kind, self.class)
                    {
                        if var.as_ref() == "this" {
                            self.push(Callee::Method(class, Name::new(&lower)));
                        }
                    }
                }
            }
            ExprKind::StaticMethodCall(sc) => {
                if let (ExprKind::Identifier(method), Some(class)) =
                    (&sc.method.kind, self.own_class(&sc.class))
                {
                    self.push(Callee::Method(
                        class,
                        Name::new(&method.to_ascii_lowercase()),
                    ));
                }
            }
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}

/// Most declarations followed from one handler.
const MAX_FOLLOWED: usize = 64;

/// How many calls deep a handler is followed: what a handler changes or checks is in its own
/// body or a helper it calls; a deeper write is usually framework plumbing on another path.
const MAX_DEPTH: usize = 2;

/// What a handler does, merged over the program's own functions and methods it calls.
pub(crate) fn reachable_access(
    db: &dyn MirDatabase,
    from: &str,
    start: AccessFacts,
) -> AccessFacts {
    let mut merged = start.clone();
    let mut queue: std::collections::VecDeque<(Callee, usize)> =
        start.callees.iter().map(|c| (c.clone(), 1)).collect();
    let mut seen: FxHashSet<Callee> = start.callees.iter().cloned().collect();
    let mut followed = 0;
    while let Some((callee, depth)) = queue.pop_front() {
        if followed == MAX_FOLLOWED {
            break;
        }
        followed += 1;
        let Some((file, key)) = callee_decl(db, from, &callee) else {
            continue;
        };
        let facts = file_access_facts(db, file);
        let Some(decl) = facts.get(&key) else {
            continue;
        };
        merged.merge(decl);
        if depth == MAX_DEPTH {
            continue;
        }
        for next in &decl.callees {
            if seen.insert(next.clone()) {
                queue.push_back((next.clone(), depth + 1));
            }
        }
    }
    merged
}

/// The facts of a named function or method handler, followed through its calls.
pub(crate) fn handler_access(
    db: &dyn MirDatabase,
    from: &str,
    class: Option<&str>,
    name: &str,
) -> Option<AccessFacts> {
    let callee = match class {
        Some(class) => Callee::Method(Name::new(class), Name::new(&name.to_ascii_lowercase())),
        None => Callee::Function(Name::new(name.trim_start_matches('\\'))),
    };
    let (file, key) = callee_decl(db, from, &callee)?;
    let start = file_access_facts(db, file).get(&key)?.clone();
    Some(reachable_access(db, from, start))
}

fn callee_decl(db: &dyn MirDatabase, from: &str, callee: &Callee) -> Option<(SourceFile, DeclKey)> {
    match callee {
        Callee::Function(name) => {
            let name = name.as_str();
            [name, name.rsplit('\\').next().unwrap_or(name)]
                .iter()
                .find_map(|candidate| {
                    let here = crate::db::Fqcn::from_str(db, candidate);
                    let def = crate::db::find_function_from(db, from, here)?;
                    let file = crate::db::function_loc_from(db, from, here)?.file();
                    Some((file, (Name::new(def.fqn.as_ref()), None)))
                })
        }
        Callee::Method(class, method) => {
            let (owner, _) = crate::db::find_method_respecting_precedence(
                db,
                crate::db::Fqcn::from_str(db, class.as_str()),
                method.as_str(),
            )?;
            let file =
                crate::db::class_like_loc(db, crate::db::Fqcn::from_str(db, owner.as_ref()))?
                    .file();
            Some((file, (Name::new(owner.as_ref()), Some(*method))))
        }
    }
}
