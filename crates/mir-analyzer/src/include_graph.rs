//! Include closure: the files reachable from a set of seeds through statically
//! resolvable `require`/`include` targets.

use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::NameBareExt as _;
use php_ast::ast::{BinaryOp, MagicConstKind};
use php_ast::owned::visitor::OwnedVisitor;
use php_ast::owned::{Expr, ExprKind, Stmt, StmtKind};
use std::ops::ControlFlow;
use std::path::{Component, Path, PathBuf};

use crate::file_extensions::PhpFileExtensions;

/// Whether include targets under a `vendor` directory join the closure.
///
/// Project walks [`Skip`](Self::Skip) them: composer autoloading already
/// reaches vendor code, and re-adding it would index it as project code.
/// A closure seeded from vendor files themselves (a files-autoload bootstrap's
/// sibling requires) must [`Follow`](Self::Follow), since every target lives
/// inside `vendor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VendorTargets {
    Skip,
    Follow,
}

/// Returns `seeds` plus every file reachable from them through `require`/`include`
/// targets that resolve to a real file with a PHP extension in `extensions`,
/// recursing since a newly-added file may itself reach further files. Only
/// statically-resolvable target shapes are followed: a literal string, and
/// `__DIR__` / `dirname(__FILE__)` concatenated with a literal string, the common
/// manual-bootstrap idiom (e.g. `require_once __DIR__ . '/../legacy/bootstrap.php'`).
/// A bare literal with no `__DIR__` resolves relative to the including file's
/// own directory.
pub fn include_closure(
    seeds: Vec<PathBuf>,
    vendor: VendorTargets,
    extensions: &PhpFileExtensions,
) -> Vec<PathBuf> {
    let mut out = seeds;
    let mut seen: rustc_hash::FxHashSet<PathBuf> = out.iter().cloned().collect();
    let mut queue: Vec<PathBuf> = out.clone();
    while let Some(file) = queue.pop() {
        let Ok(text) = crate::read_php_source(&file) else {
            continue;
        };
        if !may_include(&text) {
            continue;
        }
        let parsed = php_rs_parser::parse(&text);
        for resolved in static_include_paths(&parsed.program, &file) {
            if !extensions.is_php_source(&resolved) {
                continue;
            }
            if vendor == VendorTargets::Skip
                && resolved.components().any(|c| c.as_os_str() == "vendor")
            {
                continue;
            }
            if !resolved.is_file() {
                continue;
            }
            if seen.insert(resolved.clone()) {
                out.push(resolved.clone());
                queue.push(resolved);
            }
        }
    }
    out
}

/// Cheap bailout: the (common) majority of files don't even mention require/include.
pub(crate) fn may_include(text: &str) -> bool {
    has_keyword(text, "require") || has_keyword(text, "include")
}

/// Cheap pre-check for a `global $var` statement or a `$GLOBALS` read; may over-match.
pub(crate) fn may_read_globals(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.contains("$GLOBALS")
        || text.match_indices("global").any(|(at, _)| {
            let after = &bytes[at + "global".len()..];
            let spaces = after.iter().take_while(|b| b.is_ascii_whitespace()).count();
            (at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_'))
                && spaces > 0
                && after.get(spaces) == Some(&b'$')
        })
}

/// `keyword` or `keyword_once` as a whole word, so `required` and `$included` don't match.
fn has_keyword(text: &str, keyword: &str) -> bool {
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    let bytes = text.as_bytes();
    text.match_indices(keyword).any(|(at, _)| {
        if at > 0 && is_word(bytes[at - 1]) {
            return false;
        }
        let rest = &text[at + keyword.len()..];
        let rest = rest.strip_prefix("_once").unwrap_or(rest);
        !rest.bytes().next().is_some_and(is_word)
    })
}

/// Paths the statically resolvable `require`/`include` targets in `program`
/// name, a relative one taken from `file`'s directory.
pub(crate) fn static_include_paths(program: &php_ast::owned::Program, file: &Path) -> Vec<PathBuf> {
    include_sites(program, file)
        .into_iter()
        .map(|site| site.path)
        .collect()
}

/// [`static_include_paths`], each with the lowest `PHP_VERSION_ID` the `if`
/// conditions around the include guarantee (0 when none do).
pub(crate) fn guarded_include_paths(
    program: &php_ast::owned::Program,
    file: &Path,
) -> Vec<(PathBuf, u32)> {
    include_sites(program, file)
        .into_iter()
        .map(|site| (site.path, site.min_version_id))
        .collect()
}

/// One file an include expression may load.
pub(crate) struct IncludeSite {
    /// Start offset of the `include`/`require` expression.
    pub(crate) offset: u32,
    pub(crate) path: PathBuf,
    pub(crate) min_version_id: u32,
}

/// Every file each statically resolvable include in `program` may load. A target built from a
/// top-level variable or a `define()`d constant yields one site per literal value it can hold.
pub(crate) fn include_sites(program: &php_ast::owned::Program, file: &Path) -> Vec<IncludeSite> {
    let Some(dir) = file.parent() else {
        return Vec::new();
    };
    let mut strings = TopLevelStrings::default();
    strings.collect(&program.stmts);
    let mut scanner = IncludeTargetScanner {
        file,
        min_version_id: 0,
        strings: &strings,
        nested: 0,
        targets: Vec::new(),
    };
    let _ = scanner.visit_program(program);
    scanner
        .targets
        .into_iter()
        .map(|(offset, target, min_version_id)| {
            let resolved = if target.from_file || Path::new(&target.path).is_absolute() {
                PathBuf::from(target.path)
            } else {
                dir.join(target.path)
            };
            IncludeSite {
                offset,
                path: lexically_normalize(&resolved),
                min_version_id,
            }
        })
        .collect()
}

/// The analyzed files PHP never loads at `version_id`: every include of them
/// among `files` sits under a `PHP_VERSION_ID` check above it.
pub(crate) fn files_loaded_only_above<
    'f,
    P: Fn() -> std::sync::Arc<crate::recursion::GuardedParse> + Sync,
>(
    files: impl Iterator<Item = (&'f std::sync::Arc<str>, &'f str, P)>,
    version_id: u32,
) -> rustc_hash::FxHashSet<std::sync::Arc<str>> {
    use rayon::prelude::*;
    let files: Vec<_> = files.collect();
    let by_path: rustc_hash::FxHashMap<PathBuf, &std::sync::Arc<str>> = files
        .iter()
        .map(|(file, _, _)| (lexically_normalize(Path::new(file.as_ref())), *file))
        .collect();
    let includes: Vec<Vec<(PathBuf, u32)>> = files
        .par_iter()
        .filter(|(_, source, _)| may_include(source))
        .map(|(file, _, program)| {
            guarded_include_paths(&program().program, Path::new(file.as_ref()))
        })
        .collect();
    let mut loaded_only_above: rustc_hash::FxHashMap<&std::sync::Arc<str>, bool> =
        Default::default();
    for (path, min_version_id) in includes.into_iter().flatten() {
        if let Some(target) = by_path.get(&path) {
            *loaded_only_above.entry(target).or_insert(true) &= min_version_id > version_id;
        }
    }
    loaded_only_above
        .into_iter()
        .filter(|(_, only_above)| *only_above)
        .map(|(file, _)| file.clone())
        .collect()
}

/// Collapses `.`/`..` components lexically instead of relying on the OS to
/// resolve them, since a `__DIR__`-derived base can be a Windows verbatim
/// (`\\?\`-prefixed) path — those disable `..` resolution by the OS, so a
/// naively-concatenated `\\?\C:\...\src/../legacy/helpers.php` would never
/// resolve to a real file even though the target genuinely exists.
fn lexically_normalize(path: &Path) -> PathBuf {
    let mut components = path.components().peekable();
    let mut ret = if let Some(c @ Component::Prefix(_)) = components.peek().copied() {
        components.next();
        PathBuf::from(c.as_os_str())
    } else {
        PathBuf::new()
    };

    for component in components {
        match component {
            Component::Prefix(_) => unreachable!(),
            Component::RootDir => ret.push(component.as_os_str()),
            // A leading `./` stays: analyzed files are keyed by the path as given.
            Component::CurDir => ret.push(component.as_os_str()),
            Component::ParentDir => {
                ret.pop();
            }
            Component::Normal(c) => ret.push(c),
        }
    }
    ret
}

struct IncludeTargetScanner<'a> {
    file: &'a Path,
    /// The lowest `PHP_VERSION_ID` the enclosing `if` branches guarantee.
    min_version_id: u32,
    strings: &'a TopLevelStrings,
    /// Depth of function, class and closure bodies around the current node.
    nested: u32,
    targets: Vec<(u32, IncludeTarget, u32)>,
}

/// Most literal values one include target is expanded to.
const MAX_TARGET_CANDIDATES: usize = 16;

/// String literals the top-level code of a file stores in variables and `define()`s, so an
/// include target built from them resolves: `require ROOT . "source/{$file}";`.
#[derive(Default)]
struct TopLevelStrings {
    /// `None` once a constant is defined twice with different values.
    constants: rustc_hash::FxHashMap<String, Option<String>>,
    /// `None` once a variable is written anything but a string literal.
    vars: rustc_hash::FxHashMap<String, Option<Vec<String>>>,
}

impl TopLevelStrings {
    fn collect(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            let _ = self.visit_stmt(stmt);
        }
    }

    fn constant(&self, name: &str) -> Option<&str> {
        self.constants.get(name)?.as_deref()
    }

    fn var(&self, name: &str) -> Option<&[String]> {
        self.vars.get(name)?.as_deref()
    }

    fn write(&mut self, target: &Expr, value: Option<String>) {
        match &target.kind {
            ExprKind::Variable(name) => {
                let entry = self
                    .vars
                    .entry(name.to_string())
                    .or_insert_with(|| Some(Vec::new()));
                match (entry.as_mut(), value) {
                    (Some(values), Some(value)) => {
                        if !values.contains(&value) {
                            values.push(value);
                        }
                    }
                    _ => *entry = None,
                }
            }
            ExprKind::Array(items) => {
                for item in items.iter() {
                    self.write(item.value(), None);
                }
            }
            _ => {}
        }
    }
}

impl OwnedVisitor for TopLevelStrings {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        match &stmt.kind {
            StmtKind::Function(_)
            | StmtKind::Class(_)
            | StmtKind::Interface(_)
            | StmtKind::Trait(_)
            | StmtKind::Enum(_) => ControlFlow::Continue(()),
            StmtKind::Foreach(foreach) => {
                if let Some(key) = &foreach.key {
                    self.write(key, None);
                }
                self.write(&foreach.value, None);
                crate::recursion::walk_stmt(self, stmt)
            }
            StmtKind::Global(vars) | StmtKind::Unset(vars) => {
                for var in vars.iter() {
                    self.write(var, None);
                }
                ControlFlow::Continue(())
            }
            StmtKind::StaticVar(_) => ControlFlow::Continue(()),
            _ => crate::recursion::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match &expr.kind {
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) | ExprKind::AnonymousClass(_) => {
                return ControlFlow::Continue(());
            }
            ExprKind::Assign(assign) => {
                let value = match (&assign.op, &assign.value.kind, assign.by_ref) {
                    (php_ast::ast::AssignOp::Assign, ExprKind::String(s), false) => {
                        Some(s.as_str().to_string())
                    }
                    _ => None,
                };
                self.write(&assign.target, value);
            }
            ExprKind::UnaryPrefix(php_ast::owned::UnaryPrefixExpr { operand, .. })
            | ExprKind::UnaryPostfix(php_ast::owned::UnaryPostfixExpr { operand, .. }) => {
                self.write(operand, None);
            }
            ExprKind::FunctionCall(call) => {
                let name = call.name.kind.name_bare();
                if name.is_some_and(|n| n.eq_ignore_ascii_case("define")) {
                    let arg = |i: usize| call.args.get(i).and_then(|a| a.value());
                    if let (Some(ExprKind::String(name)), value) =
                        (arg(0).map(|e| &e.kind), arg(1).map(|e| &e.kind))
                    {
                        let value = match value {
                            Some(ExprKind::String(v)) => Some(v.as_str().to_string()),
                            _ => None,
                        };
                        let name = name.as_str().trim_start_matches('\\').to_string();
                        match self.constants.get(&name) {
                            Some(old) if *old != value => {
                                self.constants.insert(name, None);
                            }
                            _ => {
                                self.constants.insert(name, value);
                            }
                        }
                    }
                } else if name.is_some_and(|n| {
                    n.eq_ignore_ascii_case("extract") || n.eq_ignore_ascii_case("parse_str")
                }) {
                    // Writes variables the program can't name statically.
                    self.vars.values_mut().for_each(|v| *v = None);
                }
                // A by-reference parameter may write any variable argument.
                for arg in call.args.iter() {
                    if let Some(value) = arg.value() {
                        if matches!(value.kind, ExprKind::Variable(_)) {
                            self.write(value, None);
                        }
                    }
                }
            }
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}

impl IncludeTargetScanner<'_> {
    fn guarded(
        &mut self,
        min_version_id: u32,
        visit: impl FnOnce(&mut Self) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let outer = self.min_version_id;
        self.min_version_id = outer.max(min_version_id);
        let flow = visit(self);
        self.min_version_id = outer;
        flow
    }
}

impl OwnedVisitor for IncludeTargetScanner<'_> {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &Stmt) -> ControlFlow<()> {
        if matches!(
            stmt.kind,
            StmtKind::Function(_)
                | StmtKind::Class(_)
                | StmtKind::Interface(_)
                | StmtKind::Trait(_)
                | StmtKind::Enum(_)
        ) {
            self.nested += 1;
            let flow = crate::recursion::walk_stmt(self, stmt);
            self.nested -= 1;
            return flow;
        }
        let StmtKind::If(if_stmt) = &stmt.kind else {
            return crate::recursion::walk_stmt(self, stmt);
        };
        self.visit_expr(&if_stmt.condition)?;
        self.guarded(implied_min_version_id(&if_stmt.condition, true), |s| {
            s.visit_stmt(&if_stmt.then_branch)
        })?;
        // Each later branch runs only once every earlier condition was false.
        let mut all_false = implied_min_version_id(&if_stmt.condition, false);
        for branch in if_stmt.elseif_branches.iter() {
            let then = all_false.max(implied_min_version_id(&branch.condition, true));
            self.guarded(all_false, |s| s.visit_expr(&branch.condition))?;
            self.guarded(then, |s| s.visit_stmt(&branch.body))?;
            all_false = all_false.max(implied_min_version_id(&branch.condition, false));
        }
        match &if_stmt.else_branch {
            Some(else_branch) => self.guarded(all_false, |s| s.visit_stmt(else_branch)),
            None => ControlFlow::Continue(()),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if matches!(
            expr.kind,
            ExprKind::Closure(_) | ExprKind::ArrowFunction(_) | ExprKind::AnonymousClass(_)
        ) {
            self.nested += 1;
            let flow = crate::recursion::walk_expr(self, expr);
            self.nested -= 1;
            return flow;
        }
        if let ExprKind::Include(_, inner) = &expr.kind {
            let vars = (self.nested == 0).then_some(self.strings);
            let env = TargetEnv {
                file: self.file,
                constants: self.strings,
                vars,
            };
            for target in env.resolve(inner).unwrap_or_default() {
                self.targets
                    .push((expr.span.start, target, self.min_version_id));
            }
        }
        crate::recursion::walk_expr(self, expr)
    }
}

/// The lowest `PHP_VERSION_ID` that `condition` evaluating to `is_true`
/// guarantees, from comparisons of `PHP_VERSION_ID` with an integer; 0 for none.
pub(crate) fn implied_min_version_id(condition: &Expr, is_true: bool) -> u32 {
    use php_ast::ast::UnaryPrefixOp;
    match &condition.kind {
        ExprKind::Parenthesized(inner) => implied_min_version_id(inner, is_true),
        ExprKind::UnaryPrefix(u) if u.op == UnaryPrefixOp::BooleanNot => {
            implied_min_version_id(&u.operand, !is_true)
        }
        ExprKind::Binary(b) => {
            let both = || {
                (
                    implied_min_version_id(&b.left, is_true),
                    implied_min_version_id(&b.right, is_true),
                )
            };
            match b.op {
                BinaryOp::BooleanAnd | BinaryOp::LogicalAnd if is_true => {
                    let (l, r) = both();
                    l.max(r)
                }
                BinaryOp::BooleanAnd | BinaryOp::LogicalAnd => {
                    let (l, r) = both();
                    l.min(r)
                }
                BinaryOp::BooleanOr | BinaryOp::LogicalOr if is_true => {
                    let (l, r) = both();
                    l.min(r)
                }
                BinaryOp::BooleanOr | BinaryOp::LogicalOr => {
                    let (l, r) = both();
                    l.max(r)
                }
                _ => version_comparison_min(b.op, &b.left, &b.right, is_true).unwrap_or(0),
            }
        }
        _ => 0,
    }
}

/// [`implied_min_version_id`] of `left op right` comparing `PHP_VERSION_ID` with an integer.
fn version_comparison_min(op: BinaryOp, left: &Expr, right: &Expr, is_true: bool) -> Option<u32> {
    let is_version_id = |e: &Expr| {
        e.kind
            .name_bare()
            .is_some_and(|name| name == "PHP_VERSION_ID")
    };
    let int = |e: &Expr| match e.kind {
        ExprKind::Int(n) => u32::try_from(n).ok(),
        _ => None,
    };
    // Normalized to `PHP_VERSION_ID op n`.
    let (op, n) = if is_version_id(left) {
        (op, int(right)?)
    } else if is_version_id(right) {
        let flipped = match op {
            BinaryOp::Less => BinaryOp::Greater,
            BinaryOp::LessOrEqual => BinaryOp::GreaterOrEqual,
            BinaryOp::Greater => BinaryOp::Less,
            BinaryOp::GreaterOrEqual => BinaryOp::LessOrEqual,
            other => other,
        };
        (flipped, int(left)?)
    } else {
        return None;
    };
    match (op, is_true) {
        (BinaryOp::GreaterOrEqual, true) | (BinaryOp::Less, false) => Some(n),
        (BinaryOp::Greater, true) | (BinaryOp::LessOrEqual, false) => n.checked_add(1),
        _ => None,
    }
}

#[derive(Clone)]
struct IncludeTarget {
    path: String,
    /// Built from `__DIR__`/`__FILE__`, so already relative to where `file` is, not to its directory.
    from_file: bool,
}

/// Statically evaluates the include-target shapes real code uses: a literal string, `__DIR__`,
/// `__FILE__`, `dirname()` of those, `.` concatenations and interpolation, and the
/// `define()`d constants and top-level variables [`TopLevelStrings`] resolves.
struct TargetEnv<'a> {
    file: &'a Path,
    constants: &'a TopLevelStrings,
    /// Top-level variables, when the include runs in top-level code.
    vars: Option<&'a TopLevelStrings>,
}

impl TargetEnv<'_> {
    fn resolve(&self, expr: &Expr) -> Option<Vec<IncludeTarget>> {
        let literal = |path: &str| {
            Some(vec![IncludeTarget {
                path: path.to_string(),
                from_file: false,
            }])
        };
        let anchored = |path: String| {
            Some(vec![IncludeTarget {
                path,
                from_file: true,
            }])
        };
        match &expr.kind {
            ExprKind::String(s) => literal(s.as_str()),
            ExprKind::MagicConst(MagicConstKind::File) => {
                anchored(self.file.to_string_lossy().into_owned())
            }
            ExprKind::MagicConst(MagicConstKind::Dir) => {
                anchored(self.file.parent()?.to_string_lossy().into_owned())
            }
            ExprKind::Parenthesized(inner) => self.resolve(inner),
            ExprKind::Name(_) => literal(self.constants.constant(expr.kind.name_bare()?)?),
            ExprKind::Variable(name) => {
                let values = self.vars?.var(name)?;
                (!values.is_empty() && values.len() <= MAX_TARGET_CANDIDATES).then(|| {
                    values
                        .iter()
                        .map(|path| IncludeTarget {
                            path: path.clone(),
                            from_file: false,
                        })
                        .collect()
                })
            }
            ExprKind::Binary(b) if b.op == BinaryOp::Concat => {
                concat(self.resolve(&b.left)?, &self.resolve(&b.right)?)
            }
            ExprKind::InterpolatedString(parts) => {
                let mut out = vec![IncludeTarget {
                    path: String::new(),
                    from_file: false,
                }];
                for part in parts.iter() {
                    let next = match part {
                        php_ast::owned::StringPart::Literal(l) => literal(l.as_str())?,
                        php_ast::owned::StringPart::Expr(e) => self.resolve(e)?,
                        _ => return None,
                    };
                    out = concat(out, &next)?;
                }
                Some(out)
            }
            ExprKind::FunctionCall(call) => {
                let name = call.name.kind.name_bare()?;
                if !name.eq_ignore_ascii_case("dirname") || call.args.len() > 2 {
                    return None;
                }
                let targets = self.resolve(call.args.first()?.value()?)?;
                let levels = match call.args.get(1) {
                    None => 1,
                    Some(arg) => match arg.value()?.kind {
                        ExprKind::Int(n) if n >= 1 => n,
                        _ => return None,
                    },
                };
                targets
                    .into_iter()
                    .map(|target| {
                        let mut path = Path::new(&target.path);
                        for _ in 0..levels {
                            path = path.parent()?;
                        }
                        // `dirname('pkg')` is `.` in PHP.
                        let path = match path.to_string_lossy() {
                            dir if dir.is_empty() => ".".to_string(),
                            dir => dir.into_owned(),
                        };
                        Some(IncludeTarget {
                            path,
                            from_file: target.from_file,
                        })
                    })
                    .collect()
            }
            _ => None,
        }
    }
}

/// Every `left` value followed by every `right` value, or `None` past [`MAX_TARGET_CANDIDATES`].
fn concat(left: Vec<IncludeTarget>, right: &[IncludeTarget]) -> Option<Vec<IncludeTarget>> {
    if left.len() * right.len() > MAX_TARGET_CANDIDATES {
        return None;
    }
    Some(
        left.iter()
            .flat_map(|l| {
                right.iter().map(move |r| IncludeTarget {
                    path: format!("{}{}", l.path, r.path),
                    from_file: l.from_file,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn includes(file: &str, code: &str) -> Vec<(PathBuf, u32)> {
        let parsed = php_rs_parser::parse(code);
        guarded_include_paths(&parsed.program, Path::new(file))
    }

    #[test]
    fn may_include_needs_the_keyword_as_a_whole_word() {
        for text in [
            "require 'a.php';",
            "require_once 'a.php';",
            "include('a.php');",
            "include_once'a.php';",
            "<?php\nrequire\n'a.php';",
            "if ($x) include 'a.php';",
        ] {
            assert!(may_include(text), "{text}");
        }
        for text in [
            "$required = 1;",
            "$include = 1;",
            "function _require() {}",
            "class Includes {}",
            "required",
            "include_once_more",
            "éinclude",
        ] {
            assert!(!may_include(text), "{text}");
        }
    }

    #[test]
    fn may_read_globals_needs_a_global_statement_or_superglobal() {
        for text in [
            "global $wpdb;",
            "<?php\n\tglobal\n$a, $b;",
            "{global $x;}",
            "return $GLOBALS['x'];",
        ] {
            assert!(may_read_globals(text), "{text}");
        }
        for text in [
            "// a global setting",
            "@global WP_Query $wp_query",
            "$global = 1;",
            "function myglobal $x",
            "global_function($x);",
            "$GLOBAL['x']",
        ] {
            assert!(!may_read_globals(text), "{text}");
        }
    }

    #[test]
    fn dir_relative_targets_keep_a_relative_file_path() {
        let found = includes(
            "./pkg/bootstrap80.php",
            "<?php if (\\PHP_VERSION_ID >= 80500) { require __DIR__.'/bootstrap85.php'; }
            require __FILE__;
            require dirname(__DIR__).'/autoload.php';
            require dirname(__FILE__, 2).'/up.php';
            require 'sibling.php';",
        );
        assert_eq!(
            found,
            vec![
                (PathBuf::from("./pkg/bootstrap85.php"), 80500),
                (PathBuf::from("./pkg/bootstrap80.php"), 0),
                (PathBuf::from("./autoload.php"), 0),
                (PathBuf::from("./up.php"), 0),
                (PathBuf::from("./pkg/sibling.php"), 0),
            ]
        );
    }

    #[test]
    fn targets_from_literal_variables_and_constants() {
        let found = includes(
            "app/index.php",
            "<?php define('ROOT', '../');
            switch ($level) { case 'a': $f = 'a.php'; break; default: $f = 'b.php'; }
            require ROOT . \"src/{$f}\";
            $g = 'g.php'; $g .= '.bak'; require $g;
            $h = 'h.php'; foo($h); require $h;
            function f() { $f = 'x.php'; require $f; require ROOT . 'lib.php'; }",
        );
        assert_eq!(
            found,
            vec![
                (PathBuf::from("src/a.php"), 0),
                (PathBuf::from("src/b.php"), 0),
                (PathBuf::from("lib.php"), 0),
            ]
        );
    }

    #[test]
    fn a_constant_defined_twice_differently_is_unresolved() {
        let found = includes(
            "a.php",
            "<?php define('D', 'x/'); define('D', 'y/'); require D . 'f.php';",
        );
        assert!(found.is_empty());
    }

    #[test]
    fn dir_relative_targets_keep_a_bare_relative_file_path() {
        let found = includes("pkg/a.php", "<?php require __DIR__.'/b.php';");
        assert_eq!(found, vec![(PathBuf::from("pkg/b.php"), 0)]);
    }

    #[test]
    fn dir_relative_targets_keep_an_absolute_file_path() {
        let found = includes(
            "/app/pkg/a.php",
            "<?php require __DIR__.'/../b.php'; require 'c.php'; require '/etc/d.php';",
        );
        assert_eq!(
            found,
            vec![
                (PathBuf::from("/app/b.php"), 0),
                (PathBuf::from("/app/pkg/c.php"), 0),
                (PathBuf::from("/etc/d.php"), 0),
            ]
        );
    }
}
