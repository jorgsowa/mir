//! Raw output in Blade and Twig templates, checked where a controller renders one with data:
//! `view('post', ['body' => $x])` with `{!! $body !!}`, or `$this->render('post.html.twig', ...)`
//! with `{{ body|raw }}`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;
use php_ast::owned::{Expr, ExprKind, StmtKind};
use rustc_hash::FxHashMap;

use super::Taint;
use crate::ast_ext::ByteStringExt as _;
use crate::flow_state::FlowState;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    Blade,
    Twig,
}

/// A template construct that prints raw or binds a name, in source order.
#[derive(Debug)]
enum Node {
    /// `{!! expr !!}`, `{{ expr|raw }}`, or `{{ expr }}` under `{% autoescape false %}`.
    Raw { line: u32, text: String },
    /// `@foreach ($items as $item)`, `{% for item in items %}` or `{% set item = expr %}`.
    Bind { name: String, source: String },
    /// `@include('name', [...])`, `@extends('name')`, `{% include 'name' %}`; `args` is the PHP
    /// array of extra data a Blade include passes.
    Include { name: String, args: Option<String> },
    /// `@each('view', $items, 'item')`: `view` with `name` bound to each of `source`.
    Each {
        view: String,
        source: String,
        name: String,
    },
}

#[derive(Debug)]
struct Template {
    nodes: Vec<Node>,
}

/// The data a render call passes: each name with its taint, type and value, and the taint of any
/// other name.
pub struct Bindings<'e> {
    pub names: Vec<(String, Taint, mir_types::Type, Option<&'e Expr>)>,
    pub rest: Taint,
}

/// The first raw output of `name` (or a template it includes) that prints tainted HTML.
pub struct RawHit {
    pub via: String,
    pub value: Option<usize>,
}

/// Where the template `name` rendered by a call in `caller` lives, if it can be found.
pub fn resolve(engine: Engine, caller: &str, name: &str) -> Option<PathBuf> {
    if name.contains("::") || name.starts_with('@') || name.contains("..") {
        return None;
    }
    let root = project_root(engine, Path::new(caller))?;
    // Joined one segment at a time so the path uses the platform separator, as analyzed files do.
    let mut path = match engine {
        Engine::Blade => root.join("resources").join("views"),
        Engine::Twig => root.join("templates"),
    };
    match engine {
        Engine::Blade => {
            let mut segments: Vec<&str> =
                name.split(['.', '/']).filter(|s| !s.is_empty()).collect();
            let file = segments.pop()?;
            path.extend(segments);
            path.push(format!("{file}.blade.php"));
        }
        Engine::Twig => path.extend(name.split('/').filter(|s| !s.is_empty())),
    }
    path.is_file().then_some(path)
}

fn project_root(engine: Engine, caller: &Path) -> Option<PathBuf> {
    type Roots = FxHashMap<(PathBuf, bool), Option<PathBuf>>;
    static ROOTS: Mutex<Option<Roots>> = Mutex::new(None);
    let start = caller.parent()?.to_path_buf();
    let key = (start.clone(), engine == Engine::Blade);
    if let Some(found) = ROOTS
        .lock()
        .get_or_insert_with(FxHashMap::default)
        .get(&key)
    {
        return found.clone();
    }
    let marker = match engine {
        Engine::Blade => "resources/views",
        Engine::Twig => "templates",
    };
    let found = start
        .ancestors()
        .take(8)
        .find(|dir| dir.join(marker).is_dir())
        .map(Path::to_path_buf);
    ROOTS
        .lock()
        .get_or_insert_with(FxHashMap::default)
        .insert(key, found.clone());
    found
}

/// The parsed template at `path`, reparsed when the file changes.
fn load(engine: Engine, path: &Path) -> Option<Arc<Template>> {
    type Cache = FxHashMap<PathBuf, (std::time::SystemTime, u64, Arc<Template>)>;
    static TEMPLATES: Mutex<Option<Cache>> = Mutex::new(None);
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.modified().ok()?, meta.len());
    if let Some((modified, len, template)) = TEMPLATES
        .lock()
        .get_or_insert_with(FxHashMap::default)
        .get(path)
    {
        if (*modified, *len) == stamp {
            return Some(Arc::clone(template));
        }
    }
    let text = std::fs::read_to_string(path).ok()?;
    let template = Arc::new(match engine {
        Engine::Blade => parse_blade(&text),
        Engine::Twig => parse_twig(&text),
    });
    TEMPLATES
        .lock()
        .get_or_insert_with(FxHashMap::default)
        .insert(
            path.to_path_buf(),
            (stamp.0, stamp.1, Arc::clone(&template)),
        );
    Some(template)
}

/// The first raw output reached from the template at `path` that prints tainted HTML. With
/// `own_sources_reported`, a Blade output tainted without the call's data is left out: the
/// template's own analysis reports it.
pub fn first_tainted_raw_output(
    engine: Engine,
    path: &Path,
    bindings: &Bindings<'_>,
    db: &dyn crate::db::MirDatabase,
    caller: &str,
) -> Option<RawHit> {
    let mut ctx = FlowState::new();
    for (name, taint, ty, _) in &bindings.names {
        ctx.set_var(name, ty.clone());
        if !taint.is_empty() {
            ctx.taint_var(name, *taint);
        }
    }
    let walk = Walk {
        engine,
        db,
        caller,
        rest: bindings.rest,
    };
    let mut visited = Vec::new();
    let hit = walk.template(path, ctx, FlowState::new(), 0, &mut visited)?;
    let value = bindings.names.iter().position(|(name, taint, _, value)| {
        value.is_some() && taint.intersects(Taint::HTML) && mentions(engine, &hit.1, name)
    });
    Some(RawHit { via: hit.0, value })
}

struct Walk<'a> {
    engine: Engine,
    db: &'a dyn crate::db::MirDatabase,
    caller: &'a str,
    rest: Taint,
}

impl Walk<'_> {
    /// `(description, expression text)` of the first tainted raw output.
    fn template(
        &self,
        path: &Path,
        mut ctx: FlowState,
        mut own: FlowState,
        depth: usize,
        visited: &mut Vec<PathBuf>,
    ) -> Option<(String, String)> {
        if depth > 6 || visited.iter().any(|p| p == path) {
            return None;
        }
        visited.push(path.to_path_buf());
        let template = load(self.engine, path)?;
        // A Blade template the analysis already covers reports its own sources.
        let analyzed = self.engine == Engine::Blade
            && self
                .db
                .lookup_source_file(path.to_string_lossy().as_ref())
                .is_some();
        for node in &template.nodes {
            match node {
                Node::Raw { line, text } => {
                    let taint = self.taint(text, &ctx);
                    let tainted = taint.intersects(Taint::HTML)
                        && !(analyzed && self.own_taint(text, &own).intersects(Taint::HTML));
                    if tainted {
                        let shown = match self.engine {
                            Engine::Blade => format!("{{!! {} !!}}", text.trim()),
                            Engine::Twig => format!("{{{{ {} }}}}", text.trim()),
                        };
                        return Some((
                            format!("`{shown}` in {}:{line}", self.display(path)),
                            text.clone(),
                        ));
                    }
                }
                Node::Bind { name, source } => {
                    let taint = self.taint(source, &ctx);
                    ctx.set_var(name, mir_types::Type::mixed());
                    ctx.taint_var(name, taint);
                    let own_taint = self.own_taint(source, &own);
                    own.set_var(name, mir_types::Type::mixed());
                    own.taint_var(name, own_taint);
                }
                Node::Include { name, args } => {
                    let Some(target) = resolve(self.engine, self.caller, name) else {
                        continue;
                    };
                    let mut inner = ctx.clone();
                    if let Some(args) = args {
                        self.bind_array(args, &ctx, &mut inner);
                    }
                    if let Some(hit) =
                        self.template(&target, inner, own.clone(), depth + 1, visited)
                    {
                        return Some(hit);
                    }
                }
                Node::Each { view, source, name } => {
                    let Some(target) = resolve(self.engine, self.caller, view) else {
                        continue;
                    };
                    let mut inner = FlowState::new();
                    inner.taint_var(name, self.taint(source, &ctx));
                    if let Some(hit) =
                        self.template(&target, inner, FlowState::new(), depth + 1, visited)
                    {
                        return Some(hit);
                    }
                }
            }
        }
        None
    }

    fn taint(&self, text: &str, ctx: &FlowState) -> Taint {
        match self.engine {
            Engine::Blade => self.blade_taint(text, ctx, self.rest),
            Engine::Twig => self.twig_taint(text, ctx),
        }
    }

    /// Taint the template's own analysis sees: the caller's unkeyed data isn't bound there.
    fn own_taint(&self, text: &str, own: &FlowState) -> Taint {
        match self.engine {
            Engine::Blade => self.blade_taint(text, own, Taint::NONE),
            Engine::Twig => self.twig_taint(text, own),
        }
    }

    fn blade_taint(&self, text: &str, ctx: &FlowState, rest: Taint) -> Taint {
        let snippet = format!("<?php ({});", text);
        let parsed = crate::recursion::parse(&snippet);
        if !parsed.errors.is_empty() {
            return Taint::NONE;
        }
        let [stmt] = &parsed.program.stmts[..] else {
            return Taint::NONE;
        };
        let StmtKind::Expression(expr) = &stmt.kind else {
            return Taint::NONE;
        };
        let mut ctx = ctx.clone();
        if !rest.is_empty() {
            for name in php_variables(text) {
                if !ctx.var_is_defined(&name) {
                    ctx.taint_var(&name, rest);
                }
            }
        }
        super::value_taint(expr, &ctx, self.db, self.caller)
    }

    fn twig_taint(&self, text: &str, ctx: &FlowState) -> Taint {
        let mut taint = Taint::NONE;
        for path in twig_paths(text) {
            let mut parts = path.split('.');
            let root = parts.next().unwrap_or_default();
            taint |= match (root, parts.next()) {
                ("app", Some("request")) => Taint::ALL,
                ("app", Some("session" | "flashes" | "user")) if self.db.stored_taint() => {
                    Taint::ALL
                }
                ("app" | "_self" | "loop", _) => Taint::NONE,
                (root, _) if ctx.var_is_defined(root) => ctx.var_taint(root),
                _ => self.rest,
            };
        }
        taint
    }

    /// Bind each key of the PHP array literal `args` in `inner`, its value read in `ctx`.
    fn bind_array(&self, args: &str, ctx: &FlowState, inner: &mut FlowState) {
        let snippet = format!("<?php ({});", args);
        let parsed = crate::recursion::parse(&snippet);
        let Some(StmtKind::Expression(expr)) = parsed.program.stmts.first().map(|s| &s.kind) else {
            return;
        };
        let ExprKind::Array(items) = &super::unwrap_parens(expr).kind else {
            return;
        };
        for item in items.iter() {
            if let Some(ExprKind::String(key)) = item.key.as_ref().map(|k| &k.kind) {
                let taint = super::value_taint(item.value(), ctx, self.db, self.caller);
                inner.set_var(key.as_str(), mir_types::Type::mixed());
                inner.taint_var(key.as_str(), taint);
            }
        }
    }

    fn display(&self, path: &Path) -> String {
        let marker = match self.engine {
            Engine::Blade => "resources/views/",
            Engine::Twig => "templates/",
        };
        let text = path.to_string_lossy();
        match text.rfind(marker) {
            Some(at) => text[at..].to_string(),
            None => text.into_owned(),
        }
    }
}

/// Whether the template expression `text` reads the bound name `name`.
fn mentions(engine: Engine, text: &str, name: &str) -> bool {
    match engine {
        Engine::Blade => php_variables(text).iter().any(|v| v == name),
        Engine::Twig => twig_paths(text)
            .iter()
            .any(|p| p.split('.').next() == Some(name)),
    }
}

/// Names of the `$variables` in PHP source text, outside string literals.
fn php_variables(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let bytes = text.as_bytes();
    let mut quote = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(_) if c == b'\\' => i += 1,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'\'' || c == b'"' => quote = Some(c),
            None if c == b'$' => {
                let end = text[i + 1..]
                    .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                    .map_or(text.len(), |n| i + 1 + n);
                if end > i + 1 {
                    names.push(text[i + 1..end].to_string());
                }
                i = end;
                continue;
            }
            None => {}
        }
        i += 1;
    }
    names
}

/// The variable paths a Twig expression reads (`post.title`, `app.request.query`), outside
/// string literals and filter or function names.
fn twig_paths(text: &str) -> Vec<String> {
    const KEYWORDS: &[&str] = &[
        "and", "or", "not", "in", "is", "true", "false", "null", "none", "b-and", "b-or", "b-xor",
        "matches", "starts", "ends", "with", "if", "else",
    ];
    let mut paths = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut after_pipe = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' || c == '"' {
            i += 1;
            while i < chars.len() && chars[i] != c {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        if c == '|' {
            after_pipe = true;
            i += 1;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let word = word.trim_end_matches('.');
            let preceded_by_dot = start > 0 && chars[start - 1] == '.';
            let is_call = chars.get(i) == Some(&'(') && !word.contains('.');
            if !after_pipe && !preceded_by_dot && !is_call && !KEYWORDS.contains(&word) {
                paths.push(word.to_string());
            }
            after_pipe = false;
            continue;
        }
        if !c.is_whitespace() {
            after_pipe = false;
        }
        i += 1;
    }
    paths
}

fn line_at(text: &str, offset: usize) -> u32 {
    text[..offset].bytes().filter(|b| *b == b'\n').count() as u32 + 1
}

/// The text between the `(` at `open` and its matching `)`, and the offset after it.
fn balanced(text: &str, open: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let (mut depth, mut quote) = (0usize, None);
    let mut i = open;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(_) if c == b'\\' => i += 1,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                b'\'' | b'"' => quote = Some(c),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((&text[open + 1..i], i + 1));
                    }
                }
                _ => {}
            },
        }
        i += 1;
    }
    None
}

/// The first quoted string in `text`.
fn first_literal(text: &str) -> Option<String> {
    let start = text.find(['\'', '"'])?;
    let quote = text.as_bytes()[start] as char;
    let end = text[start + 1..].find(quote)?;
    Some(text[start + 1..start + 1 + end].to_string())
}

/// `$items as $key => $item` split into the iterated source and the element's name.
fn split_loop(header: &str) -> Option<(String, String)> {
    let lower = header.to_ascii_lowercase();
    let at = lower.rfind(" as ")?;
    let target = header[at + 4..].trim();
    let value = target.rsplit("=>").next()?.trim();
    let name = value.strip_prefix('$')?;
    name.chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then(|| (header[..at].trim().to_string(), name.to_string()))
}

/// Split a Blade include's arguments into the view name and any data array after it.
fn split_include(args: &str) -> Option<(String, Option<String>)> {
    let name = first_literal(args)?;
    let after_name = args.find(&*name).map(|at| at + name.len() + 1)?;
    let rest = args.get(after_name..)?.trim_start();
    let data = rest
        .strip_prefix(',')
        .map(str::trim)
        .filter(|d| d.starts_with('['))
        .map(str::to_string);
    Some((name, data))
}

fn parse_blade(text: &str) -> Template {
    let mut nodes = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with("{{--") {
            i += rest.find("--}}").map_or(rest.len(), |n| n + 4);
            continue;
        }
        if rest.starts_with("{!!") && !text[..i].ends_with('@') {
            if let Some(end) = rest[3..].find("!!}") {
                let inner = &rest[3..3 + end];
                if !inner.trim().is_empty() {
                    nodes.push(Node::Raw {
                        line: line_at(text, i),
                        text: inner.trim().to_string(),
                    });
                }
                i += 3 + end + 3;
                continue;
            }
        }
        if rest.starts_with('@') && !text[..i].ends_with('@') {
            let word_len = rest[1..]
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len() - 1);
            let directive = rest[1..1 + word_len].to_ascii_lowercase();
            let paren =
                1 + word_len + rest[1 + word_len..].len() - rest[1 + word_len..].trim_start().len();
            if let Some((args, after)) = balanced(rest, paren) {
                match directive.as_str() {
                    "foreach" | "forelse" => {
                        if let Some((source, name)) = split_loop(args) {
                            nodes.push(Node::Bind { name, source });
                        }
                    }
                    "include" | "includeif" | "includefirst" | "includewhen" | "includeunless"
                    | "extends" | "component" => {
                        if let Some((name, data)) = split_include(args) {
                            nodes.push(Node::Include { name, args: data });
                        }
                    }
                    "each" => {
                        let parsed = crate::recursion::parse(&format!("<?php f({args});"));
                        let call = parsed.program.stmts.first().and_then(|s| match &s.kind {
                            StmtKind::Expression(e) => match &e.kind {
                                ExprKind::FunctionCall(fc) => Some(fc),
                                _ => None,
                            },
                            _ => None,
                        });
                        let literal = |e: Option<&Expr>| match e.map(|e| &e.kind) {
                            Some(ExprKind::String(s)) => Some(s.as_str().to_string()),
                            _ => None,
                        };
                        if let Some(fc) = call {
                            let arg = |n: usize| fc.args.get(n).and_then(|a| a.value());
                            if let (Some(view), Some(source), Some(name)) =
                                (literal(arg(0)), arg(1), literal(arg(2)))
                            {
                                let span = source.span;
                                let start = span.start as usize - "<?php f(".len();
                                let end = span.end as usize - "<?php f(".len();
                                if let Some(source) = args.get(start..end) {
                                    nodes.push(Node::Each {
                                        view,
                                        source: source.to_string(),
                                        name,
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
                i += after;
                continue;
            }
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    Template { nodes }
}

/// Filters after which a Twig value no longer carries the markup it held.
const TWIG_ESCAPING_FILTERS: &[&str] = &[
    "e",
    "escape",
    "striptags",
    "length",
    "abs",
    "round",
    "number_format",
    "date",
    "json_encode",
    "url_encode",
];

fn parse_twig(text: &str) -> Template {
    let mut nodes = Vec::new();
    let mut autoescape_off = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with("{#") {
            i += rest.find("#}").map_or(rest.len(), |n| n + 2);
            continue;
        }
        if rest.starts_with("{{") {
            let Some(end) = rest.find("}}") else {
                break;
            };
            let inner = rest[2..end].trim_matches(|c: char| c.is_whitespace() || c == '-');
            let mut parts = split_filters(inner);
            let value = parts.remove(0);
            let filters: Vec<String> = parts
                .iter()
                .map(|f| {
                    f.split('(')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase()
                })
                .collect();
            let raw = filters.iter().any(|f| f == "raw") || autoescape_off.last() == Some(&true);
            let escaped = filters
                .iter()
                .any(|f| TWIG_ESCAPING_FILTERS.contains(&f.as_str()));
            let include = value.trim_start().starts_with("include(");
            if include {
                if let Some(name) = first_literal(value) {
                    nodes.push(Node::Include { name, args: None });
                }
            } else if raw && !escaped && !value.trim().is_empty() {
                nodes.push(Node::Raw {
                    line: line_at(text, i),
                    text: value.trim().to_string(),
                });
            }
            i += end + 2;
            continue;
        }
        if rest.starts_with("{%") {
            let Some(end) = rest.find("%}") else {
                break;
            };
            let tag = rest[2..end].trim_matches(|c: char| c.is_whitespace() || c == '-');
            let (word, args) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
            match word {
                "autoescape" => autoescape_off.push(args.trim() == "false"),
                "endautoescape" => {
                    autoescape_off.pop();
                }
                "for" => {
                    if let Some((names, source)) = args.split_once(" in ") {
                        let name = names.rsplit(',').next().unwrap_or_default().trim();
                        nodes.push(Node::Bind {
                            name: name.to_string(),
                            source: source.trim().to_string(),
                        });
                    }
                }
                "set" => {
                    if let Some((name, source)) = args.split_once('=') {
                        nodes.push(Node::Bind {
                            name: name.trim().to_string(),
                            source: source.trim().to_string(),
                        });
                    }
                }
                "include" | "extends" | "embed" => {
                    if let Some(name) = first_literal(args) {
                        nodes.push(Node::Include { name, args: None });
                    }
                }
                _ => {}
            }
            i += end + 2;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    Template { nodes }
}

/// A Twig expression split at its top-level `|` filters.
fn split_filters(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut quote, mut start) = (0i32, None, 0);
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '\'' | '"' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                '|' if depth == 0 && !text[i + 1..].starts_with('|') => {
                    parts.push(&text[start..i]);
                    start = i + 1;
                }
                _ => {}
            },
        }
    }
    parts.push(&text[start..]);
    parts
}

/// A fingerprint of the templates under `root`, so cached results of the code rendering them go
/// stale when one changes.
pub fn templates_fingerprint(root: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    let mut stack = vec![root.join("resources/views"), root.join("templates")];
    let mut entries = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if let Ok(modified) = meta.modified() {
                entries.push((path, meta.len(), modified));
            }
        }
    }
    entries.sort();
    entries.hash(&mut hasher);
    hasher.finish()
}

const SYMFONY_CONTROLLER: &str = "Symfony\\Bundle\\FrameworkBundle\\Controller\\AbstractController";

/// Laravel's `view('name', $data)`.
pub fn check_function_template_render(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fn_name_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    if fn_name_lower == "view" && crate::frameworks::laravel::active(ea.db) {
        check_render(
            ea,
            Engine::Blade,
            arg(args, 0),
            Data::Array(arg(args, 1)),
            ctx,
            span,
        );
    }
}

/// `View::make('name', $data)` through Laravel's facade.
pub fn check_static_template_render(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fqcn: &str,
    method_lower: &str,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let facade = matches!(
        fqcn.trim_start_matches('\\'),
        "Illuminate\\Support\\Facades\\View" | "View"
    );
    if facade && method_lower == "make" {
        check_render(
            ea,
            Engine::Blade,
            arg(args, 0),
            Data::Array(arg(args, 1)),
            ctx,
            span,
        );
    }
}

/// Symfony's `$this->render()` and `renderView()`, Twig's `Environment::render()`, Laravel's
/// `response()->view()`, `view()->make()` and `view('name')->with(...)`.
pub fn check_method_template_render(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    fqcn: &str,
    method_lower: &str,
    object: &Expr,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    span: php_ast::Span,
) {
    let is_a = |class: &str| {
        fqcn.eq_ignore_ascii_case(class) || crate::db::extends_or_implements(ea.db, fqcn, class)
    };
    let (engine, name, data) = match method_lower {
        "render" | "renderview" | "stream" if is_a(SYMFONY_CONTROLLER) => {
            (Engine::Twig, arg(args, 0), Data::Array(arg(args, 1)))
        }
        "render" | "display" if is_a("Twig\\Environment") => {
            (Engine::Twig, arg(args, 0), Data::Array(arg(args, 1)))
        }
        "view" if is_a("Illuminate\\Contracts\\Routing\\ResponseFactory") => {
            (Engine::Blade, arg(args, 0), Data::Array(arg(args, 1)))
        }
        "make" if is_a("Illuminate\\Contracts\\View\\Factory") => {
            (Engine::Blade, arg(args, 0), Data::Array(arg(args, 1)))
        }
        "with" if is_a("Illuminate\\Contracts\\View\\View") => {
            let ExprKind::FunctionCall(view) = &super::unwrap_parens(object).kind else {
                return;
            };
            let is_view_helper = crate::ast_ext::NameBareExt::name_bare(&view.name.kind)
                .is_some_and(|n| n.eq_ignore_ascii_case("view"));
            if !is_view_helper {
                return;
            }
            let data = match (arg(args, 0), arg(args, 1)) {
                (Some(key), Some(value)) => Data::Pair(key, value),
                (data, None) => Data::Array(data),
                _ => return,
            };
            (Engine::Blade, arg(&view.args, 0), data)
        }
        _ => return,
    };
    check_render(ea, engine, name, data, ctx, span);
}

fn arg(args: &[php_ast::owned::Arg], index: usize) -> Option<&Expr> {
    crate::taint_guard::positional_arg(args, index)
}

/// The data a render call passes: an array, or one `with('key', $value)` pair.
enum Data<'e> {
    Array(Option<&'e Expr>),
    Pair(&'e Expr, &'e Expr),
}

fn check_render(
    ea: &mut crate::expr::ExpressionAnalyzer<'_>,
    engine: Engine,
    name: Option<&Expr>,
    data: Data<'_>,
    ctx: &FlowState,
    span: php_ast::Span,
) {
    if !ea.db.taint_analysis() || ctx.summarizing_taint {
        return;
    }
    let Some(name_expr) = name else {
        return;
    };
    let ExprKind::String(name) = &super::unwrap_parens(name_expr).kind else {
        return;
    };
    let Some(path) = resolve(engine, &ea.file, name.as_str()) else {
        return;
    };
    let bindings = bindings(data, ctx, ea.db, &ea.file);
    let Some(hit) = first_tainted_raw_output(engine, &path, &bindings, ea.db, &ea.file) else {
        return;
    };
    let value = hit
        .value
        .and_then(|i| bindings.names[i].3)
        .unwrap_or(name_expr);
    ea.emit_taint_via(
        mir_issues::IssueKind::TaintedHtml,
        span,
        value,
        Taint::HTML,
        ctx,
        Some(&hit.via),
    );
}

fn bindings<'e>(
    data: Data<'e>,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Bindings<'e> {
    let entry = |key: &str, value: &'e Expr| {
        let ty = match &super::unwrap_parens(value).kind {
            ExprKind::Variable(var) => ctx.get_var(var),
            _ => mir_types::Type::mixed(),
        };
        (
            key.to_string(),
            super::value_taint(value, ctx, db, file),
            ty,
            Some(value),
        )
    };
    let mut out = Bindings {
        names: Vec::new(),
        rest: Taint::NONE,
    };
    let data = match data {
        Data::Pair(key, value) => {
            match &super::unwrap_parens(key).kind {
                ExprKind::String(key) => out.names.push(entry(key.as_str(), value)),
                _ => out.rest = super::value_taint(value, ctx, db, file),
            }
            return out;
        }
        Data::Array(None) => return out,
        Data::Array(Some(data)) => super::unwrap_parens(data),
    };
    match &data.kind {
        ExprKind::Array(items) => {
            for item in items.iter() {
                match item.key.as_ref().map(|k| &k.kind) {
                    Some(ExprKind::String(key)) => {
                        out.names.push(entry(key.as_str(), item.value()))
                    }
                    _ => out.rest |= super::value_taint(item.value(), ctx, db, file),
                }
            }
        }
        ExprKind::FunctionCall(fc)
            if crate::ast_ext::NameBareExt::name_bare(&fc.name.kind)
                .is_some_and(|n| n.eq_ignore_ascii_case("compact")) =>
        {
            for arg in fc.args.iter() {
                match arg.value().map(|v| &v.kind) {
                    Some(ExprKind::String(var)) => out.names.push((
                        var.as_str().to_string(),
                        ctx.var_taint(var.as_str()),
                        ctx.get_var(var.as_str()),
                        None,
                    )),
                    _ => out.rest = Taint::ALL,
                }
            }
        }
        ExprKind::Variable(var) => match ctx.key_taints(var) {
            Some(keys) => {
                for (key, taint) in &keys.keys {
                    out.names
                        .push((key.to_string(), *taint, mir_types::Type::mixed(), None));
                }
                out.rest = keys.rest;
            }
            None => out.rest = super::value_taint(data, ctx, db, file),
        },
        _ => out.rest = super::value_taint(data, ctx, db, file),
    }
    out
}
