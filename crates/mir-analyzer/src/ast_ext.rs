use php_ast::owned::{Arg, ArgKind};

pub(crate) trait ArgExt {
    fn unpack(&self) -> bool;
}

impl ArgExt for Arg {
    fn unpack(&self) -> bool {
        matches!(self.kind, ArgKind::Spread(_) | ArgKind::SpreadPlaceholder)
    }
}

pub(crate) trait ByteStringExt {
    fn as_str(&self) -> &str;
    /// Distinct non-UTF-8 values stay distinct (each invalid byte maps to a private-use char).
    fn to_text(&self) -> std::borrow::Cow<'_, str>;
}

impl ByteStringExt for php_ast::owned::ByteString {
    fn as_str(&self) -> &str {
        self.to_str().unwrap_or("\u{fffd}")
    }

    fn to_text(&self) -> std::borrow::Cow<'_, str> {
        match self.to_str() {
            Some(s) => std::borrow::Cow::Borrowed(s),
            None => {
                let mut text = String::with_capacity(self.as_bytes().len());
                for chunk in self.as_bytes().utf8_chunks() {
                    text.push_str(chunk.valid());
                    text.extend(
                        chunk
                            .invalid()
                            .iter()
                            .filter_map(|&b| char::from_u32(0xF700 + u32::from(b))),
                    );
                }
                std::borrow::Cow::Owned(text)
            }
        }
    }
}

pub(crate) trait StringPartsExt {
    /// The parts of an interpolated string, heredoc or shell command.
    fn string_parts(&self) -> &[php_ast::owned::StringPart];
}

impl StringPartsExt for php_ast::owned::ExprKind {
    fn string_parts(&self) -> &[php_ast::owned::StringPart] {
        use php_ast::owned::ExprKind;
        match self {
            ExprKind::InterpolatedString(parts) | ExprKind::ShellExec(parts) => parts,
            ExprKind::Heredoc(heredoc) => &heredoc.parts,
            _ => &[],
        }
    }
}

pub(crate) trait NameRefExt {
    /// A function, class or constant reference as written, without the leading
    /// backslash of a fully qualified name (`namespace\` stays on a relative one).
    fn name_text(&self) -> Option<std::borrow::Cow<'_, str>>;
    /// Whether `name_text()` would be `Some`, without building the text.
    fn is_name_ref(&self) -> bool;
}

impl NameRefExt for php_ast::owned::ExprKind {
    fn name_text(&self) -> Option<std::borrow::Cow<'_, str>> {
        use php_ast::ast::NameKind;
        use php_ast::owned::ExprKind;
        match self {
            ExprKind::Name(n) => Some(match n.kind {
                NameKind::Error => return None,
                NameKind::Relative => std::borrow::Cow::Owned(format!("namespace\\{}", n.as_str())),
                _ => std::borrow::Cow::Borrowed(n.as_str()),
            }),
            _ => None,
        }
    }

    fn is_name_ref(&self) -> bool {
        use php_ast::ast::NameKind;
        use php_ast::owned::ExprKind;
        matches!(self, ExprKind::Name(n) if n.kind != NameKind::Error)
    }
}

pub(crate) trait NameBareExt {
    /// A single-segment reference without its leading backslash; `None` for
    /// namespaced ones.
    fn name_bare(&self) -> Option<&str>;
}

impl NameBareExt for php_ast::owned::ExprKind {
    fn name_bare(&self) -> Option<&str> {
        use php_ast::ast::NameKind;
        use php_ast::owned::ExprKind;
        match self {
            ExprKind::Name(n) => match n.kind {
                NameKind::Unqualified | NameKind::FullyQualified if n.part_count() == 1 => {
                    Some(n.as_str())
                }
                _ => None,
            },
            _ => None,
        }
    }
}

pub(crate) trait NameResolveExt {
    /// The fully qualified name a function, class or constant reference resolves to.
    fn resolve_name_ref(&self, db: &dyn crate::db::MirDatabase, file: &str) -> Option<String>;
}

impl NameResolveExt for php_ast::owned::ExprKind {
    fn resolve_name_ref(&self, db: &dyn crate::db::MirDatabase, file: &str) -> Option<String> {
        match self {
            php_ast::owned::ExprKind::Name(n) if n.kind != php_ast::ast::NameKind::Error => {
                Some(resolve_ast_name(n, db, file))
            }
            _ => None,
        }
    }
}

/// The fully qualified name a name in code resolves to; `self` / `static` / `parent` resolve to the lowercase keyword.
pub(crate) fn resolve_ast_name(
    n: &php_ast::owned::Name,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> String {
    use php_ast::ast::NameKind;
    match n.kind {
        NameKind::Error => String::new(),
        NameKind::FullyQualified => {
            let name = n.as_str();
            crate::frameworks::laravel::resolve_alias(db, name)
                .unwrap_or(name)
                .to_string()
        }
        NameKind::Relative => crate::db::prefix_file_namespace(db, file, n.as_str()),
        _ => match n.as_str().split_once('\\') {
            Some((first, rest)) => crate::db::resolve_qualified_name(db, file, first, rest),
            None if n.as_str().is_empty() => String::new(),
            None => crate::db::resolve_name(db, file, n.as_str()),
        },
    }
}

/// A function reference resolved the way PHP resolves a call.
pub(crate) struct FunctionRef<'a> {
    /// The namespaced, imported or fully qualified name, tried first.
    pub qualified: std::borrow::Cow<'a, str>,
    /// The global name an unqualified call in a namespace falls back to.
    pub global: Option<&'a str>,
}

impl<'a> FunctionRef<'a> {
    /// A string callable, which never goes through the namespace or imports.
    pub fn from_text(text: &'a str) -> Self {
        Self {
            qualified: std::borrow::Cow::Borrowed(text.strip_prefix('\\').unwrap_or(text)),
            global: None,
        }
    }

    pub fn find(
        &self,
        db: &dyn crate::db::MirDatabase,
        file: &str,
    ) -> Option<(&str, std::sync::Arc<mir_codebase::definitions::FunctionDef>)> {
        let find = |name: &str| {
            crate::db::find_function_from(db, file, crate::db::Fqcn::from_str(db, name))
        };
        if let Some(f) = find(&self.qualified) {
            return Some((&self.qualified, f));
        }
        let global = self.global?;
        find(global).map(|f| (global, f))
    }

    /// The name the call resolves to; the qualified one when neither is declared.
    pub fn resolve(&self, db: &dyn crate::db::MirDatabase, file: &str) -> &str {
        self.find(db, file)
            .map_or(&self.qualified, |(name, _)| name)
    }

    /// The global function this call names, unless a namespaced function shadows it.
    pub fn global_name(&self, db: &dyn crate::db::MirDatabase, file: &str) -> Option<&str> {
        match self.global {
            Some(global) => crate::db::find_function_from(
                db,
                file,
                crate::db::Fqcn::from_str(db, &self.qualified),
            )
            .is_none()
            .then_some(global),
            None => (!self.qualified.contains('\\')).then_some(&*self.qualified),
        }
    }
}

pub(crate) trait FunctionRefExt {
    fn function_ref(&self, db: &dyn crate::db::MirDatabase, file: &str) -> Option<FunctionRef<'_>>;
}

impl FunctionRefExt for php_ast::owned::ExprKind {
    fn function_ref(&self, db: &dyn crate::db::MirDatabase, file: &str) -> Option<FunctionRef<'_>> {
        use php_ast::ast::NameKind;
        use std::borrow::Cow;
        let php_ast::owned::ExprKind::Name(n) = self else {
            return None;
        };
        let name = n.as_str();
        let (qualified, global) = match n.kind {
            NameKind::Error => return None,
            NameKind::FullyQualified => (Cow::Borrowed(name), None),
            NameKind::Relative => (
                Cow::Owned(crate::db::prefix_file_namespace(db, file, name)),
                None,
            ),
            NameKind::Unqualified => match imported_function(db, file, name) {
                Some(imported) => (Cow::Owned(imported), None),
                None => match db.file_namespace(file) {
                    Some(ns) => (Cow::Owned(format!("{ns}\\{name}")), Some(name)),
                    None => (Cow::Borrowed(name), None),
                },
            },
            _ => (Cow::Owned(resolve_ast_name(n, db, file)), None),
        };
        Some(FunctionRef { qualified, global })
    }
}

/// The target of a `use const` alias for `name`.
pub(crate) fn imported_constant(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    name: &str,
) -> Option<String> {
    let imports = db.file_const_imports(file);
    if imports.is_empty() {
        return None;
    }
    imports
        .get(&mir_types::Name::new(name))
        .map(|target| target.as_str().to_string())
}

/// The target of a `use function` alias for `name`, matched case-insensitively like PHP.
fn imported_function(db: &dyn crate::db::MirDatabase, file: &str, name: &str) -> Option<String> {
    let imports = db.file_function_imports(file);
    if imports.is_empty() {
        return None;
    }
    imports
        .get(&mir_types::Name::new(name))
        .or_else(|| {
            imports
                .iter()
                .find(|(alias, _)| alias.as_str().eq_ignore_ascii_case(name))
                .map(|(_, target)| target)
        })
        .map(|target| target.as_str().to_string())
}
