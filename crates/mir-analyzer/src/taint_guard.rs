//! Validation guards that prove a value's characters: `ctype_digit($x)`, or
//! `preg_match('/^[a-z0-9_]+$/', $x)`. A sink kind is safe once none of the
//! characters it needs to break out can appear.

use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::ast_ext::NameResolveExt as _;
use mir_types::Name;
use php_ast::ast::{BinaryOp, CastKind};
use php_ast::owned::{Arg, Expr, ExprKind};

use crate::db::MirDatabase;
use crate::flow_state::FlowState;
use crate::taint::Taint;
use std::borrow::Cow;

/// A set of ASCII characters, plus whether any non-ASCII one may appear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CharSet {
    ascii: u128,
    non_ascii: bool,
}

impl CharSet {
    fn of(chars: &str) -> CharSet {
        let mut set = CharSet::default();
        for c in chars.chars() {
            set.add(c);
        }
        set
    }

    fn range(from: char, to: char) -> CharSet {
        let mut set = CharSet::default();
        for c in from..=to {
            set.add(c);
        }
        set
    }

    fn add(&mut self, c: char) {
        if c.is_ascii() {
            self.ascii |= 1 << (c as u32);
        } else {
            self.non_ascii = true;
        }
    }

    fn union(self, other: CharSet) -> CharSet {
        CharSet {
            ascii: self.ascii | other.ascii,
            non_ascii: self.non_ascii || other.non_ascii,
        }
    }

    fn intersects(self, other: CharSet) -> bool {
        self.ascii & other.ascii != 0 || (self.non_ascii && other.non_ascii)
    }

    fn with_other_case(self) -> CharSet {
        let mut set = self;
        for c in 'a'..='z' {
            let upper = c.to_ascii_uppercase();
            if self.ascii & (1 << (c as u32)) != 0 || self.ascii & (1 << (upper as u32)) != 0 {
                set.add(c);
                set.add(upper);
            }
        }
        set
    }
}

fn digits() -> CharSet {
    CharSet::range('0', '9')
}

fn hex_digits() -> CharSet {
    digits()
        .union(CharSet::range('a', 'f'))
        .union(CharSet::range('A', 'F'))
}

fn letters() -> CharSet {
    CharSet::range('a', 'z').union(CharSet::range('A', 'Z'))
}

fn word() -> CharSet {
    letters().union(digits()).union(CharSet::of("_"))
}

fn space() -> CharSet {
    CharSet::of(" \t\n\r\x0b\x0c")
}

/// Kinds a value restricted to `allowed` can no longer break out of.
fn safe_kinds(allowed: CharSet) -> Taint {
    let rules: [(Taint, &str); 11] = [
        (Taint::HTML, "<>\"'&"),
        (Taint::SQL, "'\"\\`;()#/*= \t\n\r"),
        (Taint::SHELL, ";|&$`\\\"'<>(){}[]*?!~#% \t\n\r^"),
        (Taint::HEADER, "\r\n"),
        (Taint::COOKIE, "\r\n;, "),
        (Taint::FILE, "/\\.:"),
        (Taint::UNSERIALIZE, ":;{\""),
        (Taint::EVAL, "();$'\"`"),
        (Taint::LDAP, "*()\\&|!=<>~"),
        (Taint::XPATH, "'\"[]()/=@*|<>"),
        (Taint::REGEX, ".\\+*?[]^$(){}=!<>|:-#/"),
    ];
    let mut safe = Taint::NONE;
    for (kind, dangerous) in rules {
        let mut dangerous = CharSet::of(dangerous);
        // A NUL byte breaks nothing out of markup, headers or cookies.
        if !(Taint::HTML | Taint::HEADER | Taint::COOKIE).intersects(kind) {
            dangerous.add('\0');
        }
        if !allowed.intersects(dangerous) {
            safe |= kind;
        }
    }
    // A function or class name needs a letter or an underscore.
    if !allowed.intersects(letters().union(CharSet::of("_\\"))) && !allowed.non_ascii {
        safe |= Taint::CALLABLE;
    }
    safe
}

/// Splits `/body/flags` into its body and modifiers.
fn split_pattern(pattern: &str) -> Option<(&str, &str)> {
    let delimiter = pattern.chars().next()?;
    if delimiter.is_alphanumeric() || delimiter == '\\' || delimiter.is_whitespace() {
        return None;
    }
    let closing = match delimiter {
        '(' => ')',
        '{' => '}',
        '[' => ']',
        '<' => '>',
        other => other,
    };
    let end = pattern.rfind(closing).filter(|&i| i > 0)?;
    Some((
        &pattern[delimiter.len_utf8()..end],
        &pattern[end + closing.len_utf8()..],
    ))
}

/// Characters every string accepted by the fully anchored `pattern` is made of.
fn pattern_chars(pattern: &str) -> Option<CharSet> {
    let (body, modifiers) = split_pattern(pattern)?;
    if modifiers.contains(['m', 'x', 's']) {
        return None;
    }
    let body = body
        .strip_prefix('^')
        .or_else(|| body.strip_prefix("\\A"))?;
    let (body, trailing_newline) = if let Some(b) = body.strip_suffix("\\z") {
        (b, false)
    } else if let Some(b) = body.strip_suffix("\\Z") {
        (b, true)
    } else {
        let b = body.strip_suffix('$')?;
        (b, !modifiers.contains('D'))
    };
    if b_ends_with_escape(body) {
        return None;
    }
    let mut set = body_chars(body)?;
    if trailing_newline {
        set.add('\n');
    }
    if modifiers.contains('i') {
        set = set.with_other_case();
    }
    Some(set)
}

/// Kinds that stay out of what `preg_replace($pattern, $replacement, $subject)` returns when the
/// pattern is one character class and the replacement a plain literal: whatever the class
/// matches is replaced, so only the other characters, or the replacement's own, can remain.
pub fn replace_safe_kinds(args: &[Arg]) -> Option<Taint> {
    if args.len() > 3 || args.iter().any(|a| a.name.is_some() || a.unpack()) {
        return None;
    }
    let replacement = string_arg(args, 1)?;
    // `$1` and `\1` copy the matched text back in.
    if replacement.contains(['$', '\\']) {
        return None;
    }
    let mut remaining = survivors(string_arg(args, 0)?)?;
    for c in replacement.chars() {
        remaining.add(c);
    }
    let safe = safe_kinds(remaining);
    (!safe.is_empty()).then_some(safe)
}

/// Characters a replaced `pattern` leaves in the subject: one whose alternatives include a
/// single class, since every alternative only removes text and that one removes all the rest.
fn survivors(pattern: &str) -> Option<CharSet> {
    let (body, modifiers) = split_pattern(pattern)?;
    // `x` skips whitespace, `A` anchors the match, `e` evaluates the replacement.
    if modifiers.contains(|c| !"imsuUDSXJ".contains(c)) {
        return None;
    }
    top_level_alternatives(body)?
        .into_iter()
        .filter_map(|alternative| class_survivors(alternative, modifiers))
        .reduce(|a, b| CharSet {
            ascii: a.ascii & b.ascii,
            non_ascii: a.non_ascii && b.non_ascii,
        })
}

/// The `|`-separated alternatives of a pattern body, outside classes and groups.
fn top_level_alternatives(body: &str) -> Option<Vec<&str>> {
    let (mut parts, mut start, mut depth, mut in_class, mut escaped) =
        (Vec::new(), 0, 0i32, false, false);
    for (i, c) in body.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '(' if !in_class => depth += 1,
            ')' if !in_class => depth -= 1,
            '|' if !in_class && depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 || in_class || escaped {
        return None;
    }
    parts.push(&body[start..]);
    Some(parts)
}

/// Characters a replaced single-class pattern `body` leaves in the subject.
fn class_survivors(body: &str, modifiers: &str) -> Option<CharSet> {
    let unicode = modifiers.contains('u');
    let mut chars = body.chars().peekable();
    let (matched, negated) = match chars.next()? {
        '[' => {
            let negated = chars.peek() == Some(&'^');
            if negated {
                chars.next();
            }
            (class_chars(&mut chars)?, negated)
        }
        '\\' => {
            let (class, negated) = match chars.next()? {
                'd' => (digits(), false),
                'D' => (digits(), true),
                'w' => (word(), false),
                'W' => (word(), true),
                's' => (space(), false),
                'S' => (space(), true),
                _ => return None,
            };
            (class, negated)
        }
        _ => return None,
    };
    // Each repetition is still a match of one character at a time.
    if !matches!(
        chars.collect::<String>().as_str(),
        "" | "+" | "*" | "?" | "+?" | "*?"
    ) {
        return None;
    }
    let matched = if modifiers.contains('i') {
        matched.with_other_case()
    } else {
        matched
    };
    let mut remaining = if negated {
        matched
    } else {
        CharSet {
            ascii: !matched.ascii,
            non_ascii: true,
        }
    };
    // Under `u` the shorthand classes also cover non-ASCII letters, digits and spaces.
    if unicode && body.contains('\\') {
        remaining.non_ascii = true;
    }
    Some(remaining)
}

fn b_ends_with_escape(body: &str) -> bool {
    body.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1
}

fn escape_class(c: char) -> Option<CharSet> {
    Some(match c {
        'd' => digits(),
        'w' => word(),
        's' => space(),
        'D'
        | 'W'
        | 'S'
        | 'p'
        | 'P'
        | 'X'
        | 'R'
        | 'N'
        | 'C'
        | 'x'
        | 'u'
        | 'h'
        | 'v'
        | 'H'
        | 'V'
        | 'Q'
        | 'E'
        | 'K'
        | 'g'
        | 'k'
        | '0'..='9' => return None,
        't' => CharSet::of("\t"),
        'n' => CharSet::of("\n"),
        'r' => CharSet::of("\r"),
        'b' | 'B' | 'A' | 'z' | 'Z' | 'G' => CharSet::default(),
        other if other.is_ascii_punctuation() || other == ' ' => CharSet::of(&other.to_string()),
        _ => return None,
    })
}

/// Union of every character an anchored regex body can match; `None` for
/// constructs that match characters this can't bound (`.`, `[^…]`, `\D`, an
/// unanchored top-level `|`).
fn body_chars(body: &str) -> Option<CharSet> {
    let mut set = CharSet::default();
    let mut chars = body.chars().peekable();
    let mut depth = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\\' => set = set.union(escape_class(chars.next()?)?),
            '[' => set = set.union(class_chars(&mut chars)?),
            '.' => return None,
            '|' if depth == 0 => return None,
            '(' => {
                depth += 1;
                if chars.peek() == Some(&'?') {
                    chars.next();
                    match chars.next()? {
                        ':' | '=' | '!' | '>' => {}
                        '<' if matches!(chars.peek(), Some('=') | Some('!')) => {
                            chars.next();
                        }
                        _ => return None,
                    }
                }
            }
            ')' => depth = depth.checked_sub(1)?,
            '{' => {
                for q in chars.by_ref() {
                    if q == '}' {
                        break;
                    }
                    if !q.is_ascii_digit() && q != ',' {
                        return None;
                    }
                }
            }
            '*' | '+' | '?' | '|' => {}
            '^' | '$' => return None,
            literal => set.add(literal),
        }
    }
    (depth == 0).then_some(set)
}

fn class_chars(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<CharSet> {
    if chars.peek() == Some(&'^') {
        return None;
    }
    let mut set = CharSet::default();
    let mut previous: Option<char> = None;
    let mut first = true;
    loop {
        let c = chars.next()?;
        match c {
            ']' if !first => return Some(set),
            '\\' => {
                let escaped = chars.next()?;
                let class = match escaped {
                    'p' => unicode_property_class(chars)?,
                    _ => escape_class(escaped)?,
                };
                set = set.union(class);
                previous = (class.ascii.count_ones() == 1 && !class.non_ascii)
                    .then(|| char::from_u32(class.ascii.trailing_zeros()))
                    .flatten();
            }
            '-' if previous.is_some() && chars.peek().is_some_and(|n| *n != ']') => {
                let from = previous.take()?;
                let to = match chars.next()? {
                    '\\' => chars.next()?,
                    '[' => return None,
                    to => to,
                };
                if from > to {
                    return None;
                }
                set = set.union(CharSet::range(from, to));
            }
            '[' if chars.peek() == Some(&':') => return None,
            literal => {
                set.add(literal);
                previous = Some(literal);
            }
        }
        first = false;
    }
}

/// The letters or digits of a `\pL`, `\p{L}`, `\p{Lu}` or `\p{N}` class, with every non-ASCII character.
fn unicode_property_class(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<CharSet> {
    let name: String = if chars.peek() == Some(&'{') {
        chars.next();
        let name: String = chars.by_ref().take_while(|c| *c != '}').collect();
        name
    } else {
        chars.next()?.to_string()
    };
    let ascii = match name.as_str() {
        "L" => letters(),
        "Lu" => CharSet::range('A', 'Z'),
        "Ll" => CharSet::range('a', 'z'),
        "N" | "Nd" => digits(),
        "Lt" | "Lm" | "Lo" | "Nl" | "No" => CharSet::default(),
        _ => return None,
    };
    Some(CharSet {
        non_ascii: true,
        ..ascii
    })
}

/// Whether `str_replace()`, `str_ireplace()`, `strtr()` or `addcslashes()` leaves no carriage
/// return or line feed in its result, so the value can't start a new line of a header or log.
pub fn removes_line_breaks(fn_name_lower: &str, args: &[Arg]) -> bool {
    if args.iter().any(|a| a.name.is_some() || a.unpack()) {
        return false;
    }
    let strings = |index: usize| -> Option<Vec<&str>> {
        match &args.get(index)?.value()?.kind {
            ExprKind::String(s) => Some(vec![s.as_str()]),
            ExprKind::Array(entries) => entries
                .iter()
                .map(|e| match &e.value().kind {
                    ExprKind::String(s) if e.key.is_none() => Some(s.as_str()),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    };
    let breaks_gone = |searched: &[&str], replacements: &[&str]| {
        ["\r", "\n"].iter().all(|c| searched.contains(c))
            && replacements.iter().all(|r| !r.contains(['\r', '\n']))
    };
    match fn_name_lower {
        "str_replace" | "str_ireplace" if args.len() == 3 => {
            matches!((strings(0), strings(1)), (Some(search), Some(replace)) if breaks_gone(&search, &replace))
        }
        "strtr" if args.len() == 3 => {
            let (Some(from), Some(to)) = (string_arg(args, 1), string_arg(args, 2)) else {
                return false;
            };
            // Each character of `from` maps to the one at the same position of `to`.
            ['\r', '\n'].iter().all(|c| {
                from.chars()
                    .position(|f| f == *c)
                    .is_some_and(|i| to.chars().nth(i).is_some_and(|t| t != '\r' && t != '\n'))
            })
        }
        "strtr" if args.len() == 2 => {
            let Some(ExprKind::Array(entries)) =
                args.get(1).and_then(|a| a.value()).map(|v| &v.kind)
            else {
                return false;
            };
            let mut searched = Vec::new();
            let mut replacements = Vec::new();
            for entry in entries.iter() {
                match (entry.key.as_ref().map(|k| &k.kind), &entry.value().kind) {
                    (Some(ExprKind::String(from)), ExprKind::String(to)) => {
                        searched.push(from.as_str());
                        replacements.push(to.as_str());
                    }
                    _ => return false,
                }
            }
            breaks_gone(&searched, &replacements)
        }
        "addcslashes" if args.len() == 2 => {
            string_arg(args, 1).is_some_and(|list| list.contains('\r') && list.contains('\n'))
        }
        _ => false,
    }
}

fn string_arg(args: &[Arg], index: usize) -> Option<&str> {
    match &args.get(index)?.value()?.kind {
        ExprKind::String(s) => Some(s.as_str()),
        _ => None,
    }
}

/// A `preg_match` pattern: a literal, a class or global constant holding one, or a private
/// property holding only one.
fn pattern_arg<'e>(args: &'e [Arg], scope: GuardScope<'_>) -> Option<Cow<'e, str>> {
    if let Some(literal) = string_arg(args, 0) {
        return Some(Cow::Borrowed(literal));
    }
    let pattern = args.first()?.value()?;
    let values = crate::security_value::Values {
        ctx: scope.ctx,
        db: scope.db,
        file: scope.file,
    };
    if let Some(texts) = values.literal_property(pattern) {
        return match &texts[..] {
            [only] => Some(Cow::Owned(only.to_string())),
            _ => None,
        };
    }
    if !matches!(
        pattern.kind,
        ExprKind::Name(_) | ExprKind::ClassConstAccess(_)
    ) {
        return None;
    }
    let ty = crate::expr::constant_expr_type(pattern, scope.ctx, scope.db, scope.file)?;
    match ty.types.as_slice() {
        [mir_types::Atomic::TLiteralString(s)] => Some(Cow::Owned(s.to_string())),
        _ => None,
    }
}

/// What a passing guard call validated.
#[derive(Debug)]
pub enum Guarded<'a> {
    Var(&'a str),
    Element {
        var: &'a str,
        key: mir_types::Name,
    },
    /// Under the CLI, `$_SERVER` holds the process environment, not client data.
    CliServerArray,
    /// A property of an object variable, `$this->x`.
    Prop(&'a Expr),
}

/// The value a passing guard call validates, and the kinds it is then safe for.
pub fn guarded_var<'e>(call: &'e Expr, scope: GuardScope<'_>) -> Option<(Guarded<'e>, Taint)> {
    guard_of_call(call, scope).map(|(guarded, safe, _)| (guarded, safe))
}

/// Where a guard's constants and maps get their types.
#[derive(Clone, Copy)]
pub struct GuardScope<'a> {
    pub ctx: &'a FlowState,
    pub db: &'a dyn MirDatabase,
    pub file: &'a str,
}

/// What `cond` proves about a guarded value once it evaluates to `holds`: the bare call, or the
/// call compared with the result it returns on a match (`preg_match(..) === 1`, `ctype_digit(..) !== false`).
pub fn guarded_when<'e>(
    cond: &'e Expr,
    holds: bool,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint)> {
    let ExprKind::Binary(b) = &cond.kind else {
        if !holds {
            return guarded_by_failed_match(cond, scope).or_else(|| local_url_check(cond, scope));
        }
        return guarded_var(cond, scope)
            .or_else(|| cli_sapi_list(cond))
            .or_else(|| guarded_by_list(cond, scope))
            .or_else(|| guarded_by_map_key(cond, scope));
    };
    if let Some(guard) = guarded_by_cli_sapi(b, holds) {
        return Some(guard);
    }
    if let Some(guard) = guarded_by_literal(b, holds, scope) {
        return Some(guard);
    }
    let (call, literal, op) = match (&b.left.kind, &b.right.kind) {
        (ExprKind::Int(_) | ExprKind::Bool(_), _) => (&b.right, &b.left.kind, flipped(b.op)?),
        (_, ExprKind::Int(_) | ExprKind::Bool(_)) => (&b.left, &b.right.kind, b.op),
        _ => return None,
    };
    let is_preg = matches!(&call.kind, ExprKind::FunctionCall(fc)
        if fc.name.kind.name_bare().is_some_and(|n| n.eq_ignore_ascii_case("preg_match")));
    let matched_when = match *literal {
        ExprKind::Int(n) => matched_when_int(op, n)?,
        // `preg_match()` never returns a bool on a match.
        ExprKind::Bool(v) if !is_preg => matched_when_bool(op, v)?,
        _ => return None,
    };
    if holds == matched_when {
        guard_of_call(call, scope).map(|(guarded, safe, _)| (guarded, safe))
    } else if is_preg {
        guarded_by_failed_match(call, scope)
    } else {
        None
    }
}

fn is_sapi_name(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Name(_) => expr.kind.name_bare() == Some("PHP_SAPI"),
        ExprKind::FunctionCall(fc) => {
            fc.args.is_empty()
                && fc
                    .name
                    .kind
                    .name_bare()
                    .is_some_and(|n| n.eq_ignore_ascii_case("php_sapi_name"))
        }
        _ => false,
    }
}

fn is_cli_sapi_literal(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::String(s) if matches!(s.as_str(), "cli" | "phpdbg"))
}

/// `PHP_SAPI === 'cli'`, `php_sapi_name() !== 'cli'` and their loose forms.
fn guarded_by_cli_sapi(
    b: &php_ast::owned::BinaryExpr,
    holds: bool,
) -> Option<(Guarded<'_>, Taint)> {
    let matched_when = match b.op {
        BinaryOp::Identical | BinaryOp::Equal => true,
        BinaryOp::NotIdentical | BinaryOp::NotEqual => false,
        _ => return None,
    };
    let names_cli = (is_sapi_name(&b.left) && is_cli_sapi_literal(&b.right))
        || (is_sapi_name(&b.right) && is_cli_sapi_literal(&b.left));
    (names_cli && holds == matched_when).then_some((Guarded::CliServerArray, Taint::ALL))
}

/// `in_array(PHP_SAPI, ['cli', 'phpdbg'], true)`.
fn cli_sapi_list(call: &Expr) -> Option<(Guarded<'_>, Taint)> {
    let ExprKind::FunctionCall(fc) = &call.kind else {
        return None;
    };
    if !fc.name.kind.name_bare()?.eq_ignore_ascii_case("in_array")
        || !is_sapi_name(fc.args.first()?.value()?)
    {
        return None;
    }
    let ExprKind::Array(items) = &fc.args.get(1)?.value()?.kind else {
        return None;
    };
    (!items.is_empty() && items.iter().all(|item| is_cli_sapi_literal(item.value())))
        .then_some((Guarded::CliServerArray, Taint::ALL))
}

/// A failed `preg_match('/[<>]/', $x)` proves none of the class's characters occur in `$x`.
fn guarded_by_failed_match<'e>(
    call: &'e Expr,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint)> {
    let ExprKind::FunctionCall(fc) = &call.kind else {
        return None;
    };
    if !fc.name.kind.name_bare()?.eq_ignore_ascii_case("preg_match") {
        return None;
    }
    let value = fc.args.get(1)?;
    if value.name.is_some() || value.unpack() {
        return None;
    }
    let pattern = pattern_arg(&fc.args, scope)?;
    let pattern = pattern.as_ref();
    // Invalid UTF-8 makes a `/u` match return false whatever the value holds.
    if split_pattern(pattern)?.1.contains('u') {
        return None;
    }
    let safe = safe_kinds(survivors(pattern)?);
    (!safe.is_empty()).then_some((guarded_subject(value.value()?)?, safe))
}

/// `$x === 'lit'` proves the value is the program's own literal; `$x == 'lit'` as far as
/// [`case_safe_kinds`] allows.
fn guarded_by_literal<'e>(
    b: &'e php_ast::owned::BinaryExpr,
    holds: bool,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint)> {
    let is_scalar_constant = |e: &Expr| {
        crate::expr::constant_expr_type(e, scope.ctx, scope.db, scope.file).is_some_and(|ty| {
            matches!(
                ty.types.as_slice(),
                [mir_types::Atomic::TLiteralString(_) | mir_types::Atomic::TLiteralInt(_)]
            )
        })
    };
    let (subject, literal) = if is_literal(&b.right) || is_scalar_constant(&b.right) {
        (&b.left, &b.right)
    } else if is_literal(&b.left) || is_scalar_constant(&b.left) {
        (&b.right, &b.left)
    } else {
        return None;
    };
    let (matched_when, comparison_safe) = match b.op {
        BinaryOp::Identical => (true, Taint::ALL),
        BinaryOp::NotIdentical => (false, Taint::ALL),
        BinaryOp::Equal => (true, case_safe_kinds(literal)?),
        BinaryOp::NotEqual => (false, case_safe_kinds(literal)?),
        _ => return None,
    };
    if holds != matched_when {
        return None;
    }
    let (guarded, safe) = compared_subject(subject, scope)?;
    Some((guarded, safe.intersection(comparison_safe)))
}

/// `in_array($x, ['a', 'b'], true)` proves the value is one of the listed literals.
fn guarded_by_list<'e>(call: &'e Expr, scope: GuardScope<'_>) -> Option<(Guarded<'e>, Taint)> {
    let ExprKind::FunctionCall(fc) = &call.kind else {
        return None;
    };
    let name = fc.name.kind.name_bare()?;
    if !crate::util::php_ident_lowercase(name).eq("in_array")
        || fc.args.iter().any(|a| a.name.is_some() || a.unpack())
    {
        return None;
    }
    let strict = matches!(
        fc.args.get(2).and_then(|a| a.value()).map(|v| &v.kind),
        Some(ExprKind::Bool(true))
    );
    let haystack = fc.args.get(1)?.value()?;
    let mut comparison_safe = Taint::ALL;
    if let ExprKind::Array(items) = &haystack.kind {
        for item in items.iter() {
            if item.is_spread() || item.is_by_ref() || !is_literal(item.value()) {
                return None;
            }
            if !strict {
                comparison_safe = comparison_safe.intersection(case_safe_kinds(item.value())?);
            }
        }
    } else {
        let haystack_ty =
            crate::narrowing::extract_haystack_type(haystack, scope.ctx, scope.db, scope.file);
        // `==` between non-numeric strings compares them exactly.
        let exact_strings = haystack_ty.as_ref().is_some_and(|ty| {
            !ty.types.is_empty()
                && ty.types.iter().all(|atom| {
                    matches!(atom, mir_types::Atomic::TLiteralString(s) if !looks_numeric(s))
                })
        });
        let known = haystack_ty.is_some() || is_fixed_literal_list(haystack, scope);
        if !(exact_strings || strict && known) {
            return None;
        }
    }
    let (guarded, safe) = compared_subject(fc.args.first()?.value()?, scope)?;
    Some((guarded, safe.intersection(comparison_safe)))
}

/// `$this->p` or `self::$p` for a private property whose literal-list default nothing changes.
fn is_fixed_literal_list(haystack: &Expr, scope: GuardScope<'_>) -> bool {
    let (prop, is_static) = match &haystack.kind {
        ExprKind::PropertyAccess(pa) if matches!(&pa.object.kind, ExprKind::Variable(v) if v.as_str() == "this") => {
            match &pa.property.kind {
                ExprKind::Identifier(name) => (name.as_str(), false),
                _ => return false,
            }
        }
        ExprKind::StaticPropertyAccess(spa) if matches!(spa.class.kind.name_bare(), Some(c) if c.eq_ignore_ascii_case("self") || c.eq_ignore_ascii_case("static")) => {
            match &spa.member.kind {
                ExprKind::Variable(name) | ExprKind::Identifier(name) => {
                    (name.trim_start_matches('$'), true)
                }
                _ => return false,
            }
        }
        _ => return false,
    };
    let Some(class) = scope.ctx.self_fqcn.as_deref() else {
        return false;
    };
    let Some(def) = crate::db::find_property_in_class(
        scope.db,
        crate::db::Fqcn::from_str(scope.db, class),
        prop,
    ) else {
        return false;
    };
    let Some(location) = def.location.as_ref() else {
        return false;
    };
    scope
        .db
        .lookup_source_file(location.file.as_ref())
        .is_some_and(|file| {
            crate::db::fixed_props::file_fixed_private_props(scope.db, file).contains(&(
                Name::new(class),
                crate::db::taint_sources::prop_key(prop, is_static),
            ))
        })
}

/// The value a comparison checks, and the kinds an exact match leaves it safe for: changing the
/// case adds no metacharacter, while trimming hides whitespace a line break can be part of.
fn compared_subject<'e>(expr: &'e Expr, scope: GuardScope<'_>) -> Option<(Guarded<'e>, Taint)> {
    if let Some(uri) = parsed_uri_host(expr, scope) {
        return Some((Guarded::Var(uri), Taint::SSRF));
    }
    if let ExprKind::FunctionCall(fc) = &expr.kind {
        let [arg] = &fc.args[..] else {
            return None;
        };
        if arg.name.is_some() || arg.unpack() {
            return None;
        }
        let name = fc.name.kind.name_bare()?;
        let safe = match crate::util::php_ident_lowercase(name).as_str() {
            "strtolower" | "strtoupper" | "mb_strtolower" | "mb_strtoupper" => Taint::ALL,
            "trim" | "ltrim" | "rtrim" => Taint::ALL.without(Taint::HEADER | Taint::COOKIE),
            _ => return None,
        };
        return Some((guarded_subject(arg.value()?)?, safe));
    }
    // `'link_' . $p` equal to a known value fixes `$p` to the rest of it.
    if let ExprKind::Binary(b) = &expr.kind {
        let fixed = |e: &Expr| matches!(&e.kind, ExprKind::String(s) if !s.is_empty() && !looks_numeric(s.as_str()));
        if b.op == BinaryOp::Concat {
            if fixed(&b.left) {
                return Some((guarded_subject(&b.right)?, Taint::ALL));
            }
            if fixed(&b.right) {
                return Some((guarded_subject(&b.left)?, Taint::ALL));
            }
        }
    }
    Some((guarded_subject(expr)?, Taint::ALL))
}

/// `$uri` of `$uri->getHost()` on a parsed `Uri\Rfc3986\Uri` or `Uri\WhatWg\Url`: a host the
/// program compares against fixes where requests built from `$uri` go.
fn parsed_uri_host<'e>(expr: &'e Expr, scope: GuardScope<'_>) -> Option<&'e str> {
    let (ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc)) = &expr.kind else {
        return None;
    };
    let (ExprKind::Variable(var), ExprKind::Identifier(method)) =
        (&mc.object.kind, &mc.method.kind)
    else {
        return None;
    };
    let reads_host = ["gethost", "getasciihost", "getunicodehost", "getrawhost"]
        .iter()
        .any(|m| method.eq_ignore_ascii_case(m));
    let ty = scope.ctx.get_var(var);
    let is_uri = !ty.types.is_empty()
        && ty.types.iter().all(|atom| match atom {
            mir_types::Atomic::TNamedObject { fqcn, .. } => crate::taint::is_uri_class(fqcn),
            mir_types::Atomic::TNull => true,
            _ => false,
        });
    (mc.args.is_empty() && reads_host && is_uri).then_some(var.as_ref())
}

/// `isset($map[$x])` or `array_key_exists($x, $map)` proves the value is one of the map's keys.
fn guarded_by_map_key<'e>(cond: &'e Expr, scope: GuardScope<'_>) -> Option<(Guarded<'e>, Taint)> {
    let (key, map) = match &cond.kind {
        ExprKind::Isset(vars) => {
            let [var] = &vars[..] else {
                return None;
            };
            let ExprKind::ArrayAccess(aa) = &var.kind else {
                return None;
            };
            (aa.index.as_ref()?, &aa.array)
        }
        ExprKind::FunctionCall(fc) => {
            let name = fc.name.kind.name_bare()?;
            if !crate::util::php_ident_lowercase(name).eq("array_key_exists")
                || fc.args.iter().any(|a| a.name.is_some() || a.unpack())
            {
                return None;
            }
            (fc.args.first()?.value()?, fc.args.get(1)?.value()?)
        }
        _ => return None,
    };
    let map_type = match &map.kind {
        ExprKind::Variable(var) => scope.ctx.get_var(var),
        _ => crate::expr::constant_expr_type(map, scope.ctx, scope.db, scope.file)?,
    };
    let only_listed_keys = !map_type.types.is_empty()
        && map_type
            .types
            .iter()
            .all(|atom| matches!(atom, mir_types::Atomic::TKeyedArray { is_open: false, .. }));
    only_listed_keys
        .then(|| compared_subject(key, scope))
        .flatten()
}

fn is_literal(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::String(_)
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
    )
}

/// Kinds a switch subject is safe for once `==` matched `literal`: a number literal also admits
/// whitespace-padded numeric strings, and `"1e3" == "1000"` compares numerically.
fn case_safe_kinds(literal: &Expr) -> Option<Taint> {
    let numeric = || safe_kinds(digits().union(CharSet::of(" \t\n\r\x0b\x0c+-.eE")));
    match &literal.kind {
        ExprKind::String(s) if !looks_numeric(s.as_str()) => Some(Taint::ALL),
        ExprKind::String(_) | ExprKind::Int(_) | ExprKind::Float(_) => Some(numeric()),
        _ => None,
    }
}

fn looks_numeric(text: &str) -> bool {
    let rest = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    rest.starts_with(|c: char| c.is_ascii_digit())
}

/// Kinds a switch subject is safe for inside a body reached only through `case` labels spelling `labels`.
pub fn switch_guard<'a>(subject: &'a Expr, labels: &[&Expr]) -> Option<(Guarded<'a>, Taint)> {
    let guarded = guarded_subject(subject)?;
    let mut safe = Taint::ALL;
    for label in labels {
        safe = safe.intersection(case_safe_kinds(label)?);
    }
    (!safe.is_empty()).then_some((guarded, safe))
}

fn flipped(op: BinaryOp) -> Option<BinaryOp> {
    Some(match op {
        BinaryOp::Identical | BinaryOp::NotIdentical | BinaryOp::Equal | BinaryOp::NotEqual => op,
        BinaryOp::Less => BinaryOp::Greater,
        BinaryOp::Greater => BinaryOp::Less,
        BinaryOp::LessOrEqual => BinaryOp::GreaterOrEqual,
        BinaryOp::GreaterOrEqual => BinaryOp::LessOrEqual,
        _ => return None,
    })
}

/// The truthiness of `call <op> n` under which `preg_match()` returned 1 (not 0 or false).
fn matched_when_int(op: BinaryOp, n: i64) -> Option<bool> {
    match (op, n) {
        (BinaryOp::Identical | BinaryOp::Equal, 1)
        | (BinaryOp::Greater, 0)
        | (BinaryOp::GreaterOrEqual, 1)
        | (BinaryOp::NotEqual, 0) => Some(true),
        (BinaryOp::NotIdentical | BinaryOp::NotEqual, 1)
        | (BinaryOp::LessOrEqual, 0)
        | (BinaryOp::Less, 1)
        | (BinaryOp::Identical | BinaryOp::Equal, 0) => Some(false),
        _ => None,
    }
}

fn matched_when_bool(op: BinaryOp, value: bool) -> Option<bool> {
    match op {
        BinaryOp::Identical | BinaryOp::Equal => Some(value),
        BinaryOp::NotIdentical | BinaryOp::NotEqual => Some(!value),
        _ => None,
    }
}

fn guard_of_call<'e>(call: &'e Expr, scope: GuardScope<'_>) -> Option<(Guarded<'e>, Taint, bool)> {
    let fc = match &call.kind {
        ExprKind::FunctionCall(fc) => fc,
        ExprKind::StaticMethodCall(smc) => return static_helper_guard(smc, scope),
        ExprKind::MethodCall(mc) => {
            return signed_url_guard(mc, scope).or_else(|| this_helper_guard(mc, scope))
        }
        _ => return None,
    };
    let name = fc.name.kind.name_bare()?;
    let lower = crate::util::php_ident_lowercase(name);
    if lower == "hash_equals" {
        let payload = mac_checked_payload(&fc.args, scope)?;
        // The holder of the key produced the payload, as it would its own path or URL.
        let safe = Taint::UNSERIALIZE | Taint::FILE | Taint::SSRF;
        return Some((payload, safe, false));
    }
    let (safe, subject) = match lower.as_str() {
        "preg_match" => (
            safe_kinds(pattern_chars(&pattern_arg(&fc.args, scope)?)?),
            1,
        ),
        "filter_var" => (validating_filter_safe_kinds(&fc.args)?, 0),
        "str_starts_with" => (fixed_origin_prefix_safe_kinds(&fc.args, scope)?, 0),
        // Only an object of the type, or a name of a class extending it, passes.
        "is_subclass_of" | "is_a" if names_literal_class(positional_arg(&fc.args, 1)?) => {
            (Taint::ALL, 0)
        }
        _ => match value_check_safe_kinds(&lower) {
            Some(safe) => (safe, 0),
            None => {
                let function = fc.name.kind.function_ref(scope.db, scope.file)?;
                let (fqn, f) = function.find(scope.db, scope.file)?;
                let guard = helper_guard(f.location.as_ref()?, (Name::new(fqn), None), scope)
                    .filter(|g| !g.on_return && g.holds_for(&fc.args))?;
                (guard.safe, guard.param)
            }
        },
    };
    let mut subject = positional_arg(&fc.args, subject)?;
    if lower == "str_starts_with" {
        subject = path_spelling_of(subject);
    }
    let guarded = guarded_subject(subject)?;
    (!safe.is_empty()).then_some((guarded, safe, lower == "preg_match"))
}

/// A class named in the code: `'App\\Base'` or `Base::class`.
fn names_literal_class(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::String(name) => !name.is_empty(),
        ExprKind::ClassConstAccess(cca) => {
            matches!(&cca.member.kind, ExprKind::Identifier(m) if m.eq_ignore_ascii_case("class"))
                && !matches!(&cca.class.kind, ExprKind::Variable(_))
        }
        _ => false,
    }
}

/// A call to `Class::helper($x)` whose body returns a guard on that parameter.
fn static_helper_guard<'e>(
    smc: &'e php_ast::owned::StaticMethodCallExpr,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint, bool)> {
    let class = match smc
        .class
        .kind
        .resolve_name_ref(scope.db, scope.file)?
        .as_str()
    {
        "self" | "static" => scope.ctx.self_fqcn.as_deref()?.to_string(),
        "parent" => scope.ctx.parent_fqcn.as_deref()?.to_string(),
        name => name.to_string(),
    };
    let ExprKind::Identifier(method) = &smc.method.kind else {
        return None;
    };
    let method = crate::util::php_ident_lowercase(method);
    let (owner, m) = crate::db::find_method_respecting_precedence(
        scope.db,
        crate::db::Fqcn::from_str(scope.db, &class),
        &method,
    )?;
    let key = (Name::new(&owner), Some(Name::new(&method)));
    let guard = helper_guard(m.location.as_ref()?, key, scope)
        .filter(|g| !g.on_return && g.holds_for(&smc.args))?;
    Some((
        guarded_subject(positional_arg(&smc.args, guard.param)?)?,
        guard.safe,
        false,
    ))
}

/// `$signer->check($url)` on Symfony's `UriSigner`: the app signed the URL itself.
fn signed_url_guard<'e>(
    mc: &'e php_ast::owned::MethodCallExpr,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint, bool)> {
    let ExprKind::Identifier(method) = &mc.method.kind else {
        return None;
    };
    if !method.eq_ignore_ascii_case("check") {
        return None;
    }
    let receiver = crate::expr::assignment::resolve_chained_receiver_type(
        &mc.object, scope.ctx, scope.db, scope.file,
    )?;
    let signer = receiver.types.iter().any(|atom| match atom {
        mir_types::Atomic::TNamedObject { fqcn, .. } => {
            let base = "Symfony\\Component\\HttpFoundation\\UriSigner";
            fqcn.eq_ignore_ascii_case(base)
                || crate::db::extends_or_implements(scope.db, fqcn, base)
        }
        _ => false,
    });
    if !signer {
        return None;
    }
    let safe = Taint::HEADER | Taint::SSRF | Taint::FILE | Taint::UNSERIALIZE;
    Some((guarded_subject(positional_arg(&mc.args, 0)?)?, safe, false))
}

/// A failed Drupal `UrlHelper::isExternal($url)`: a local path can't redirect or connect off-site.
fn local_url_check<'e>(cond: &'e Expr, scope: GuardScope<'_>) -> Option<(Guarded<'e>, Taint)> {
    let ExprKind::StaticMethodCall(smc) = &cond.kind else {
        return None;
    };
    let ExprKind::Identifier(method) = &smc.method.kind else {
        return None;
    };
    let class = smc.class.kind.resolve_name_ref(scope.db, scope.file)?;
    let is_check = method.eq_ignore_ascii_case("isexternal")
        && class
            .trim_start_matches('\\')
            .eq_ignore_ascii_case("Drupal\\Component\\Utility\\UrlHelper");
    if !is_check {
        return None;
    }
    Some((
        guarded_subject(positional_arg(&smc.args, 0)?)?,
        Taint::HEADER | Taint::SSRF,
    ))
}

/// A call to `$this->helper($x)` whose body returns a guard on that parameter.
fn this_helper_guard<'e>(
    mc: &'e php_ast::owned::MethodCallExpr,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint, bool)> {
    let (location, key) = this_method(&mc.object, &mc.method, scope.ctx, scope.db)?;
    let guard =
        helper_guard(&location, key, scope).filter(|g| !g.on_return && g.holds_for(&mc.args))?;
    Some((
        guarded_subject(positional_arg(&mc.args, guard.param)?)?,
        guard.safe,
        false,
    ))
}

/// Where `$this->method` is declared, and its helper key.
pub fn this_method(
    object: &Expr,
    method: &Expr,
    ctx: &FlowState,
    db: &dyn MirDatabase,
) -> Option<(mir_types::Location, (Name, Option<Name>))> {
    let (ExprKind::Variable(var), ExprKind::Identifier(method)) = (&object.kind, &method.kind)
    else {
        return None;
    };
    if var.trim_start_matches('$') != "this" {
        return None;
    }
    let method = crate::util::php_ident_lowercase(method);
    let (owner, m) = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, ctx.self_fqcn.as_deref()?),
        &method,
    )?;
    Some((
        m.location.clone()?,
        (Name::new(&owner), Some(Name::new(&method))),
    ))
}

/// The guard a user helper's body applies to one of its parameters.
fn helper_guard(
    location: &mir_types::Location,
    key: (Name, Option<Name>),
    scope: GuardScope<'_>,
) -> Option<HelperGuard> {
    if crate::stubs::is_stub_path(location.file.as_ref()) {
        return None;
    }
    let file = scope.db.lookup_source_file(location.file.as_ref())?;
    crate::db::taint_sources::file_guard_helpers(scope.db, file)
        .get(&key)
        .copied()
}

/// The argument bound to parameter `index` when no earlier argument is named or spread.
pub(crate) fn positional_arg(args: &[Arg], index: usize) -> Option<&Expr> {
    let arg = args.get(index)?;
    (!args[..=index]
        .iter()
        .any(|a| a.name.is_some() || a.unpack()))
    .then(|| arg.value())
    .flatten()
}

/// What a user helper's body proves about a parameter: `return <guard>;` once a call is truthy,
/// `if (<failed guard>) { throw ...; }` once a call returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HelperGuard {
    pub param: usize,
    pub safe: Taint,
    pub on_return: bool,
    /// A parameter the call must pass a truthy literal for: `if ($strict) { return false; }`
    /// cuts off the looser checks after it.
    pub flag: Option<usize>,
    /// Parameters, by bit, whose list the guard compares against: the call must pass a literal
    /// list of non-numeric strings or leave them out.
    pub lists: u32,
}

impl HelperGuard {
    /// Whether the guard holds for a call passing `args`.
    pub(crate) fn holds_for(&self, args: &[Arg]) -> bool {
        let flag_set = self.flag.is_none_or(|index| {
            positional_arg(args, index).is_some_and(|flag| match &flag.kind {
                ExprKind::Bool(b) => *b,
                ExprKind::Int(i) => *i != 0,
                _ => false,
            })
        });
        let lists_literal = (0..u32::BITS as usize)
            .filter(|i| self.lists & (1 << i) != 0)
            .all(|index| {
                if args.len() <= index && !args.iter().any(|a| a.name.is_some() || a.unpack()) {
                    return true;
                }
                positional_arg(args, index).is_some_and(|list| match &list.kind {
                    ExprKind::Array(items) => items.iter().all(|item| {
                        !item.is_spread()
                            && !item.is_by_ref()
                            && matches!(&item.value().kind, ExprKind::String(s) if !looks_numeric(s.as_str()))
                    }),
                    _ => false,
                })
            });
        flag_set && lists_literal
    }
}

pub(crate) fn helper_body_guard(
    params: &[php_ast::owned::Param],
    stmts: &[php_ast::owned::Stmt],
    lists: u32,
    scope: GuardScope<'_>,
) -> Option<HelperGuard> {
    let truthy_form = matches!(
        stmts.last()?.kind,
        php_ast::owned::StmtKind::Return(Some(_))
    ) || stmts.iter().any(returns_truthy_under_check);
    let (outcomes, flag, on_return) = if truthy_form {
        let (outcomes, flag) = truthy_result_outcomes(params, stmts, scope)?;
        (outcomes, flag, false)
    } else {
        (vec![asserted_checks(stmts, scope)], None, true)
    };
    let (var, _) = *outcomes.first()?.first()?;
    // Each way to a truthy result passes its own checks; the guard is what all of them prove.
    let safe = outcomes
        .iter()
        .map(|checks| {
            checks
                .iter()
                .filter(|(v, _)| *v == var)
                .fold(Taint::NONE, |acc, (_, safe)| acc | *safe)
        })
        .reduce(Taint::intersection)?;
    let param = params
        .iter()
        .position(|p| p.name.as_str() == Some(var.trim_start_matches('$')))?;
    let p = &params[param];
    (!safe.is_empty() && !p.variadic && !writes_variable(stmts, var)).then_some(HelperGuard {
        param,
        safe,
        on_return,
        flag,
        lists,
    })
}

/// `if (<cond>) { return <truthy literal>; }`.
fn returns_truthy_under_check(stmt: &php_ast::owned::Stmt) -> bool {
    if_without_else(stmt).is_some_and(|(_, then)| returns_truthy_literal(then))
}

fn if_without_else(stmt: &php_ast::owned::Stmt) -> Option<(&Expr, &php_ast::owned::Stmt)> {
    let php_ast::owned::StmtKind::If(i) = &stmt.kind else {
        return None;
    };
    (i.elseif_branches.is_empty() && i.else_branch.is_none())
        .then_some((&i.condition, &*i.then_branch))
}

fn returns_truthy_literal(stmt: &php_ast::owned::Stmt) -> bool {
    use php_ast::owned::StmtKind;
    match &stmt.kind {
        StmtKind::Block(b) => matches!(&b.stmts[..], [only] if returns_truthy_literal(only)),
        StmtKind::Return(Some(value)) => match &value.kind {
            ExprKind::Bool(b) => *b,
            ExprKind::Int(i) => *i != 0,
            _ => false,
        },
        _ => false,
    }
}

/// Checks a value passed: the variable and the kinds each check left it safe for.
type Checks<'e> = Vec<(&'e str, Taint)>;

/// The checks passed on each way a body returns a truthy value: a `return <check>`, or an
/// `if (<check>) { return true; }`, after the failed checks that return a falsy literal or throw
/// before it. An `if ($flag) { return false; }` on a parameter ends the walk: with the flag set
/// nothing after it returns truthy.
fn truthy_result_outcomes<'e>(
    params: &[php_ast::owned::Param],
    stmts: &'e [php_ast::owned::Stmt],
    scope: GuardScope<'_>,
) -> Option<(Vec<Checks<'e>>, Option<usize>)> {
    use php_ast::owned::StmtKind;
    let mut passed = Vec::new();
    let mut outcomes = Vec::new();
    let mut flag = None;
    for stmt in stmts {
        if let StmtKind::Return(Some(result)) = &stmt.kind {
            if !is_falsy_literal(result) {
                let mut checks = passed.clone();
                checks.extend(var_guard(result, true, scope));
                outcomes.push(checks);
            }
            break;
        }
        if let Some((cond, then)) = if_without_else(stmt) {
            if returns_truthy_literal(then) {
                let mut checks = passed.clone();
                checks.extend(var_guard(cond, true, scope));
                outcomes.push(checks);
                continue;
            }
            if returns_falsy_literal(then) {
                if let Some(index) = flag_param(cond, params) {
                    flag = Some(index);
                    break;
                }
            }
            if always_leaves(then) || returns_falsy_literal(then) {
                passed.extend(var_guard(cond, false, scope));
                continue;
            }
        }
        if contains_return(stmt) {
            return None;
        }
    }
    (!outcomes.is_empty()).then_some((outcomes, flag))
}

/// The parameter a bare `$flag` condition reads.
fn flag_param(cond: &Expr, params: &[php_ast::owned::Param]) -> Option<usize> {
    let ExprKind::Variable(var) = &cond.kind else {
        return None;
    };
    let var = var.trim_start_matches('$');
    params
        .iter()
        .position(|p| p.name.as_str() == Some(var) && !p.by_ref && !p.variadic)
}

/// Variables a helper only fills with literal lists of strings, typed as such so `in_array()`
/// against them is an allowlist: a parameter defaulting to a literal list, assigned nothing but
/// literal lists or a static property of the class whose literal-list default the class never
/// changes. Also the bits of those parameters, whose arguments the call must give as literals.
pub(crate) fn program_lists(
    params: &[php_ast::owned::Param],
    stmts: &[php_ast::owned::Stmt],
    members: &[php_ast::owned::ClassMember],
) -> (Vec<(String, mir_types::Type)>, u32) {
    use php_ast::owned::visitor::{walk_owned_expr, OwnedVisitor};
    use std::ops::ControlFlow;

    /// The strings each assignment to `var` stores, or `ok = false` once one isn't a literal list.
    struct Assigns<'a> {
        var: &'a str,
        members: &'a [php_ast::owned::ClassMember],
        strings: Vec<String>,
        ok: bool,
    }
    fn root(expr: &Expr) -> Option<&str> {
        match &expr.kind {
            ExprKind::Variable(v) => Some(v.trim_start_matches('$')),
            ExprKind::ArrayAccess(aa) => root(&aa.array),
            _ => None,
        }
    }
    impl OwnedVisitor for Assigns<'_> {
        type Break = ();
        fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let ExprKind::Assign(a) = &expr.kind {
                if root(&a.target) == Some(self.var) {
                    let plain = a.op == php_ast::ast::AssignOp::Assign
                        && !a.by_ref
                        && matches!(&a.target.kind, ExprKind::Variable(_));
                    match plain
                        .then(|| {
                            literal_strings(&a.value)
                                .or_else(|| static_list_default(&a.value, self.members))
                        })
                        .flatten()
                    {
                        Some(strings) => self.strings.extend(strings),
                        None => self.ok = false,
                    }
                }
                if a.by_ref && root(&a.value) == Some(self.var) {
                    self.ok = false;
                }
            }
            walk_owned_expr(self, expr)
        }
    }
    let mut out = Vec::new();
    let mut bits = 0u32;
    for (index, param) in params.iter().enumerate().take(u32::BITS as usize) {
        let (Some(name), Some(default)) = (param.name.as_str(), param.default.as_ref()) else {
            continue;
        };
        if param.by_ref || param.variadic {
            continue;
        }
        let Some(mut strings) = literal_strings(default) else {
            continue;
        };
        let mut assigns = Assigns {
            var: name,
            members,
            strings: Vec::new(),
            ok: true,
        };
        for stmt in stmts {
            let _ = assigns.visit_stmt(stmt);
        }
        if !assigns.ok {
            continue;
        }
        strings.extend(assigns.strings);
        if strings.is_empty() || strings.iter().any(|s| looks_numeric(s)) {
            continue;
        }
        let mut value = mir_types::Type::empty();
        for s in strings {
            value.add_type(mir_types::Atomic::TLiteralString(std::sync::Arc::from(s)));
        }
        out.push((
            name.to_string(),
            mir_types::Type::single(mir_types::Atomic::TList {
                value: Box::new(value),
            }),
        ));
        bits |= 1 << index;
    }
    (out, bits)
}

/// The strings of a literal list.
fn literal_strings(expr: &Expr) -> Option<Vec<String>> {
    let ExprKind::Array(items) = &expr.kind else {
        return None;
    };
    items
        .iter()
        .map(|item| match &item.value().kind {
            ExprKind::String(s) if !item.is_spread() && !item.is_by_ref() => {
                Some(s.as_str().to_string())
            }
            _ => None,
        })
        .collect()
}

/// The literal-list default of `self::$prop` or `static::$prop`, a static property of the class
/// that no assignment in it targets.
fn static_list_default(
    expr: &Expr,
    members: &[php_ast::owned::ClassMember],
) -> Option<Vec<String>> {
    use php_ast::owned::visitor::{walk_owned_expr, OwnedVisitor};
    use php_ast::owned::ClassMemberKind;
    use std::ops::ControlFlow;

    let ExprKind::StaticPropertyAccess(spa) = &expr.kind else {
        return None;
    };
    let class = spa.class.kind.name_bare()?;
    if !(class.eq_ignore_ascii_case("self") || class.eq_ignore_ascii_case("static")) {
        return None;
    }
    let (ExprKind::Variable(prop) | ExprKind::Identifier(prop)) = &spa.member.kind else {
        return None;
    };
    let prop = prop.trim_start_matches('$');
    let default = members.iter().find_map(|member| match &member.kind {
        ClassMemberKind::Property(p)
            if p.modifiers.is_static && p.name.as_str() == Some(prop) && p.hooks.is_empty() =>
        {
            p.default.as_ref()
        }
        _ => None,
    })?;
    struct Written<'a>(&'a str, bool);
    impl OwnedVisitor for Written<'_> {
        type Break = ();
        fn visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let ExprKind::Assign(a) = &expr.kind {
                let mut target = &a.target;
                while let ExprKind::ArrayAccess(aa) = &target.kind {
                    target = &aa.array;
                }
                if let ExprKind::StaticPropertyAccess(spa) = &target.kind {
                    if matches!(&spa.member.kind, ExprKind::Variable(p) | ExprKind::Identifier(p) if p.trim_start_matches('$') == self.0)
                    {
                        self.1 = true;
                    }
                }
            }
            walk_owned_expr(self, expr)
        }
    }
    let mut written = Written(prop, false);
    for member in members {
        let _ = written.visit_class_member(member);
    }
    if written.1 {
        return None;
    }
    literal_strings(default)
}

/// Checks a body passed once it returns normally: each `if (<failed check>) throw` reached
/// before any `return`.
fn asserted_checks<'e>(
    stmts: &'e [php_ast::owned::Stmt],
    scope: GuardScope<'_>,
) -> Vec<(&'e str, Taint)> {
    let mut checks = Vec::new();
    for stmt in stmts {
        match early_exit_condition(stmt, false) {
            Some(cond) => checks.extend(var_guard(cond, false, scope)),
            None if contains_return(stmt) => break,
            None => {}
        }
    }
    checks
}

fn var_guard<'e>(cond: &'e Expr, holds: bool, scope: GuardScope<'_>) -> Option<(&'e str, Taint)> {
    match guarded_unless_negated(cond, holds, scope)? {
        (Guarded::Var(var), safe) => Some((var, safe)),
        _ => None,
    }
}

/// The condition of an `if` without `else` whose branch throws or exits, or, when
/// `falsy_return` is set, returns a falsy literal.
fn early_exit_condition(stmt: &php_ast::owned::Stmt, falsy_return: bool) -> Option<&Expr> {
    use php_ast::owned::StmtKind;
    let StmtKind::If(i) = &stmt.kind else {
        return None;
    };
    if !i.elseif_branches.is_empty() || i.else_branch.is_some() {
        return None;
    }
    let leaves =
        always_leaves(&i.then_branch) || (falsy_return && returns_falsy_literal(&i.then_branch));
    leaves.then_some(&i.condition)
}

fn returns_falsy_literal(stmt: &php_ast::owned::Stmt) -> bool {
    use php_ast::owned::StmtKind;
    match &stmt.kind {
        StmtKind::Block(b) => matches!(&b.stmts[..], [only] if returns_falsy_literal(only)),
        StmtKind::Return(Some(value)) => is_falsy_literal(value),
        _ => false,
    }
}

fn is_falsy_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Parenthesized(inner) => is_falsy_literal(inner),
        ExprKind::Bool(b) => !b,
        ExprKind::Null => true,
        ExprKind::Int(n) => *n == 0,
        _ => false,
    }
}

fn contains_return(stmt: &php_ast::owned::Stmt) -> bool {
    struct Returns;
    impl php_ast::owned::visitor::OwnedVisitor for Returns {
        type Break = ();
        fn visit_stmt(&mut self, stmt: &php_ast::owned::Stmt) -> std::ops::ControlFlow<()> {
            if matches!(stmt.kind, php_ast::owned::StmtKind::Return(_)) {
                return std::ops::ControlFlow::Break(());
            }
            crate::recursion::walk_stmt(self, stmt)
        }
        // A closure's `return` leaves only the closure.
        fn visit_expr(&mut self, expr: &Expr) -> std::ops::ControlFlow<()> {
            match expr.kind {
                ExprKind::Closure(_) | ExprKind::ArrowFunction(_) => {
                    std::ops::ControlFlow::Continue(())
                }
                _ => crate::recursion::walk_expr(self, expr),
            }
        }
    }
    php_ast::owned::visitor::OwnedVisitor::visit_stmt(&mut Returns, stmt).is_break()
}

/// Whether the body assigns, increments, iterates into or takes a reference to variable `var`.
fn writes_variable(stmts: &[php_ast::owned::Stmt], var: &str) -> bool {
    struct Writes<'v>(&'v str);
    impl Writes<'_> {
        fn names(&self, target: &Expr) -> bool {
            let mut reads = crate::taint::VariableReads(Vec::new());
            let _ = php_ast::owned::visitor::OwnedVisitor::visit_expr(&mut reads, target);
            reads.0.iter().any(|n| n.as_str() == self.0)
        }
    }
    impl php_ast::owned::visitor::OwnedVisitor for Writes<'_> {
        type Break = ();
        fn visit_stmt(&mut self, stmt: &php_ast::owned::Stmt) -> std::ops::ControlFlow<()> {
            if let php_ast::owned::StmtKind::Foreach(f) = &stmt.kind {
                if f.key.as_ref().is_some_and(|k| self.names(k)) || self.names(&f.value) {
                    return std::ops::ControlFlow::Break(());
                }
            }
            crate::recursion::walk_stmt(self, stmt)
        }
        fn visit_expr(&mut self, expr: &Expr) -> std::ops::ControlFlow<()> {
            use php_ast::ast::{UnaryPostfixOp, UnaryPrefixOp};
            let written = match &expr.kind {
                ExprKind::Assign(a) => self.names(&a.target) || (a.by_ref && self.names(&a.value)),
                ExprKind::UnaryPrefix(u) => {
                    matches!(
                        u.op,
                        UnaryPrefixOp::PreIncrement | UnaryPrefixOp::PreDecrement
                    ) && self.names(&u.operand)
                }
                ExprKind::UnaryPostfix(u) => {
                    matches!(
                        u.op,
                        UnaryPostfixOp::PostIncrement | UnaryPostfixOp::PostDecrement
                    ) && self.names(&u.operand)
                }
                _ => false,
            };
            if written {
                return std::ops::ControlFlow::Break(());
            }
            crate::recursion::walk_expr(self, expr)
        }
    }
    let var = var.trim_start_matches('$');
    let mut writes = Writes(var);
    stmts
        .iter()
        .any(|stmt| php_ast::owned::visitor::OwnedVisitor::visit_stmt(&mut writes, stmt).is_break())
}

/// What `$flag || <check>` holding, or `!$flag && !<check>` failing, proves: the check passed
/// unless a flag the program sets itself, with no request data in it, switched it off.
pub fn guarded_unless_flag<'e>(
    cond: &'e Expr,
    holds: bool,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint)> {
    let ExprKind::Binary(b) = &cond.kind else {
        return match &cond.kind {
            ExprKind::Parenthesized(inner) => guarded_unless_flag(inner, holds, scope),
            ExprKind::UnaryPrefix(u) if u.op == php_ast::ast::UnaryPrefixOp::BooleanNot => {
                guarded_unless_flag(&u.operand, !holds, scope)
            }
            _ => None,
        };
    };
    let one_side_holds = match b.op {
        BinaryOp::BooleanOr | BinaryOp::LogicalOr => holds,
        BinaryOp::BooleanAnd | BinaryOp::LogicalAnd => !holds,
        _ => return None,
    };
    if !one_side_holds {
        return None;
    }
    [(&b.left, &b.right), (&b.right, &b.left)]
        .into_iter()
        .find_map(|(flag, check)| {
            if !is_program_flag(flag, scope) {
                return None;
            }
            guarded_unless_negated(check, holds, scope)
                .or_else(|| guarded_unless_flag(check, holds, scope))
        })
}

/// A condition carrying no taint and reading no tainted variable or superglobal.
fn is_program_flag(flag: &Expr, scope: GuardScope<'_>) -> bool {
    if !crate::taint::value_taint(flag, scope.ctx, scope.db, scope.file).is_empty() {
        return false;
    }
    let mut reads = crate::taint::VariableReads(Vec::new());
    let _ = php_ast::owned::visitor::OwnedVisitor::visit_expr(&mut reads, flag);
    !reads.0.iter().any(|var| {
        crate::taint::is_superglobal(var.as_str())
            || var.as_str() == "GLOBALS"
            || !scope.ctx.var_taint(var.as_str()).is_empty()
    })
}

/// [`guarded_when`] through any `!` and parentheses around the check.
fn guarded_unless_negated<'e>(
    cond: &'e Expr,
    holds: bool,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint)> {
    match &cond.kind {
        ExprKind::Parenthesized(inner) => guarded_unless_negated(inner, holds, scope),
        ExprKind::UnaryPrefix(u) if u.op == php_ast::ast::UnaryPrefixOp::BooleanNot => {
            guarded_unless_negated(&u.operand, !holds, scope)
        }
        _ => guarded_when(cond, holds, scope),
    }
}

/// A branch consisting of a `throw` or `exit`.
fn always_leaves(stmt: &php_ast::owned::Stmt) -> bool {
    use php_ast::owned::StmtKind;
    match &stmt.kind {
        StmtKind::Block(b) => matches!(&b.stmts[..], [only] if always_leaves(only)),
        StmtKind::Throw(_) => true,
        StmtKind::Expression(e) => matches!(e.kind, ExprKind::Throw(_) | ExprKind::Exit(_)),
        _ => false,
    }
}

/// After a call returns from a helper that throws unless a parameter passes a guard, apply it.
pub fn apply_asserting_helper(
    ctx: &mut FlowState,
    location: impl FnOnce() -> Option<mir_types::Location>,
    key: (Name, Option<Name>),
    args: &[Arg],
    db: &dyn MirDatabase,
    file: &str,
) {
    if !db.taint_analysis() {
        return;
    }
    let Some(location) = location() else {
        return;
    };
    let scope = GuardScope {
        ctx: &*ctx,
        db,
        file,
    };
    let Some(guard) =
        helper_guard(&location, key, scope).filter(|g| g.on_return && g.holds_for(args))
    else {
        return;
    };
    if let Some(guarded) = positional_arg(args, guard.param).and_then(guarded_subject) {
        ctx.apply_taint_guard(guarded, guard.safe, db, file);
    }
}

/// The data of a `hash_hmac` side of `hash_equals`: matching proves whoever holds the key made it.
/// A signing function or method of the program's own, `$this->sign($payload)`, counts as keyed;
/// a builtin such as `md5()` doesn't, since anyone can compute it.
/// A variable assigned such a signature earlier stands for the call.
fn mac_checked_payload<'e>(args: &'e [Arg], scope: GuardScope<'_>) -> Option<Guarded<'e>> {
    let [known, user] = args else {
        return None;
    };
    [known, user].into_iter().find_map(|arg| {
        let value = arg.value()?;
        if let ExprKind::Variable(var) = &value.kind {
            return scope
                .ctx
                .signed_payload(var)
                .map(|payload| Guarded::Var(payload.as_str()));
        }
        guarded_subject(signed_value_payload(value, scope)?)
    })
}

/// The variable whose keyed signature `value` computes, `hash_hmac('sha256', $url, $key)` or
/// `$this->sign($url)`.
pub(crate) fn signed_payload_var<'e>(value: &'e Expr, scope: GuardScope<'_>) -> Option<&'e str> {
    match &signed_value_payload(value, scope)?.kind {
        ExprKind::Variable(var) => Some(var),
        _ => None,
    }
}

/// The data `value` signs with a key: a `hash_hmac` call, or a signing function or method of
/// the program's own.
fn signed_value_payload<'e>(value: &'e Expr, scope: GuardScope<'_>) -> Option<&'e Expr> {
    let untainted = |arg: &Arg| {
        arg.name.is_none()
            && arg.value().is_some_and(|v| {
                crate::taint::expr_taint(v, scope.ctx, scope.db, scope.file).is_empty()
            })
    };
    {
        match &value.kind {
            ExprKind::FunctionCall(fc)
                if fc.name.kind.name_bare()?.eq_ignore_ascii_case("hash_hmac") =>
            {
                let [_, data, key, ..] = &fc.args[..] else {
                    return None;
                };
                (data.name.is_none() && untainted(key))
                    .then(|| data.value())
                    .flatten()
            }
            ExprKind::FunctionCall(fc) => {
                let name = fc.name.kind.function_ref(scope.db, scope.file)?;
                let lower =
                    crate::util::php_ident_lowercase(name.global.unwrap_or(&name.qualified));
                if crate::stubs::is_builtin_function(lower.trim_start_matches('\\')) {
                    return None;
                }
                signed_payload(&fc.args, &untainted)
            }
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
                signed_payload(&mc.args, &untainted)
            }
            ExprKind::StaticMethodCall(smc) => signed_payload(&smc.args, &untainted),
            _ => None,
        }
    }
}

/// The first argument of a signing call, when the rest (a key or salt) aren't tainted.
fn signed_payload<'e>(args: &'e [Arg], untainted: &dyn Fn(&Arg) -> bool) -> Option<&'e Expr> {
    let (first, rest) = args.split_first()?;
    (first.name.is_none() && !first.unpack() && rest.iter().all(untainted))
        .then(|| first.value())
        .flatten()
}

/// `str_starts_with($u, 'https://host/')` fixes the scheme and host, as a literal prefix does;
/// `str_starts_with($p, $dir)` keeps a `realpath()` result `$p` inside a trusted directory.
fn fixed_origin_prefix_safe_kinds(args: &[Arg], scope: GuardScope<'_>) -> Option<Taint> {
    let [subject, prefix] = args else {
        return None;
    };
    let prefix = prefix.name.is_none().then(|| prefix.value()).flatten()?;
    if crate::taint::starts_with_fixed_url_origin(prefix, scope.ctx, scope.db, scope.file) {
        return Some(Taint::SSRF | Taint::FILE);
    }
    let canonical = matches!(&path_spelling_of(subject.value()?).kind, ExprKind::Variable(name)
        if scope.ctx.has_value_origin(name, crate::flow_state::ValueOrigin::CanonicalPath));
    let trivial = matches!(&prefix.kind, ExprKind::String(s) if s.as_str().len() < 2);
    (canonical
        && !trivial
        && crate::taint::expr_taint(prefix, scope.ctx, scope.db, scope.file).is_empty())
    .then_some(Taint::FILE)
}

/// The path `wp_normalize_path($p)` spells with forward slashes: `$p`, as it keeps every `..`.
fn path_spelling_of(expr: &Expr) -> &Expr {
    if let ExprKind::FunctionCall(fc) = &expr.kind {
        if let ([arg], Some(name)) = (&fc.args[..], fc.name.kind.name_bare()) {
            if name.eq_ignore_ascii_case("wp_normalize_path") && arg.name.is_none() && !arg.unpack()
            {
                if let Some(path) = arg.value() {
                    return path_spelling_of(path);
                }
            }
        }
    }
    expr
}

/// Kinds a value is safe for once the one-argument check `name_lower` accepted it.
pub fn value_check_safe_kinds(name_lower: &str) -> Option<Taint> {
    Some(match name_lower {
        "ctype_digit" => safe_kinds(digits()),
        "ctype_xdigit" => safe_kinds(hex_digits()),
        "ctype_alpha" => safe_kinds(letters()),
        "ctype_alnum" => safe_kinds(letters().union(digits())),
        "ctype_lower" => safe_kinds(CharSet::range('a', 'z')),
        "ctype_upper" => safe_kinds(CharSet::range('A', 'Z')),
        "is_numeric" => padded_safe_kinds(digits().union(CharSet::of("+-.eE"))),
        "is_int" | "is_integer" | "is_long" | "is_float" | "is_double" | "is_bool" => Taint::ALL,
        _ => return None,
    })
}

/// Kinds each top-level key of a literal Laravel rules array is safe for once validation passed:
/// `['id' => 'required|integer', 'tag' => ['alpha_dash']]`.
pub fn laravel_rule_safe_kinds(rules: &Expr) -> Vec<(Name, Taint)> {
    let ExprKind::Array(elements) = &rules.kind else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for element in elements.iter() {
        let Some(ExprKind::String(key)) = element.key.as_ref().map(|k| &k.kind) else {
            continue;
        };
        let key = key.as_str();
        // `user.name` and `ids.*` validate nested values, not the key itself.
        if key.contains('.') {
            continue;
        }
        let parts: Vec<&str> = match &element.value().kind {
            ExprKind::String(rule) => rule.as_str().split('|').collect(),
            ExprKind::Array(items) => items
                .iter()
                .filter_map(|item| match &item.value().kind {
                    ExprKind::String(rule) => Some(rule.as_str()),
                    _ if is_enumerating_rule_object(item.value()) => Some("in"),
                    _ => None,
                })
                .collect(),
            _ if is_enumerating_rule_object(element.value()) => vec!["in"],
            _ => continue,
        };
        let safe = parts
            .iter()
            .filter_map(|rule| laravel_rule_kinds(rule))
            .fold(Taint::NONE, |acc, safe| acc | safe);
        if !safe.is_empty() {
            keys.push((Name::new(key), safe));
        }
    }
    keys
}

/// `Rule::in([...])`, `Rule::enum(Status::class)`, `new In([...])` or `new Enum(...)`: the value is
/// one of a fixed set.
fn is_enumerating_rule_object(rule: &Expr) -> bool {
    let last = |name: &str| {
        name.rsplit('\\')
            .next()
            .unwrap_or(name)
            .to_ascii_lowercase()
    };
    match &rule.kind {
        ExprKind::StaticMethodCall(call) => {
            call.class
                .kind
                .name_bare()
                .is_some_and(|class| last(class) == "rule")
                && matches!(&call.method.kind, ExprKind::Identifier(m)
                    if m.eq_ignore_ascii_case("in") || m.eq_ignore_ascii_case("enum"))
        }
        ExprKind::New(new) => new
            .class
            .kind
            .name_bare()
            .is_some_and(|class| matches!(last(class).as_str(), "in" | "enum")),
        _ => false,
    }
}

fn laravel_rule_kinds(rule: &str) -> Option<Taint> {
    let name = rule.split(':').next()?.trim().to_ascii_lowercase();
    Some(match name.as_str() {
        "integer" | "numeric" | "decimal" => value_check_safe_kinds("is_numeric")?,
        "digits" | "digits_between" => value_check_safe_kinds("ctype_digit")?,
        "alpha" | "alpha_num" | "alpha_dash" => safe_kinds(CharSet {
            non_ascii: true,
            ..word().union(CharSet::of("-"))
        }),
        "boolean" | "accepted" | "declined" | "in" | "uuid" | "ulid" | "ip" | "ipv4" | "ipv6"
        | "mac_address" | "hex_color" => Taint::ALL,
        _ => return None,
    })
}

/// Kinds a value made of `chars`, possibly padded with whitespace, is safe for: only a line break
/// in the padding can still do harm.
fn padded_safe_kinds(chars: CharSet) -> Taint {
    safe_kinds(chars).without(Taint::HEADER | Taint::COOKIE)
}

/// Kinds a value is safe for once `filter_var($x, FILTER_VALIDATE_*)` accepted it. Options can
/// supply a default or a null failure value, so only the two-argument form proves anything.
fn validating_filter_safe_kinds(args: &[Arg]) -> Option<Taint> {
    if args.len() != 2 {
        return None;
    }
    let filter = args[1].value()?.kind.name_bare()?.to_ascii_uppercase();
    Some(match filter.as_str() {
        "FILTER_VALIDATE_INT" => padded_safe_kinds(digits().union(CharSet::of("+-"))),
        "FILTER_VALIDATE_FLOAT" => padded_safe_kinds(digits().union(CharSet::of("+-.eE"))),
        "FILTER_VALIDATE_BOOL" | "FILTER_VALIDATE_BOOLEAN" => {
            padded_safe_kinds(letters().union(digits()))
        }
        "FILTER_VALIDATE_IP" => safe_kinds(hex_digits().union(CharSet::of(":."))),
        "FILTER_VALIDATE_MAC" => safe_kinds(hex_digits().union(CharSet::of(":-."))),
        _ => return None,
    })
}

/// A passing `preg_match($pattern, $x, $m)` bounds `$m` as it bounds `$x`: captures are substrings.
pub fn guarded_captures<'e>(
    cond: &'e Expr,
    holds: bool,
    scope: GuardScope<'_>,
) -> Option<(Guarded<'e>, Taint)> {
    let (_, safe) = guarded_when(cond, holds, scope)?;
    Some((Guarded::Var(match_captures(cond)?), safe))
}

/// The `$m` of `preg_match($pattern, $x, $m)`, alone or in a comparison.
pub fn match_captures(cond: &Expr) -> Option<&str> {
    let call = match &cond.kind {
        ExprKind::Binary(b) if matches!(b.left.kind, ExprKind::FunctionCall(_)) => &b.left,
        ExprKind::Binary(b) => &b.right,
        _ => cond,
    };
    let ExprKind::FunctionCall(fc) = &call.kind else {
        return None;
    };
    if !fc.name.kind.name_bare()?.eq_ignore_ascii_case("preg_match") {
        return None;
    }
    match &fc.args.get(2)?.value()?.kind {
        ExprKind::Variable(var) => Some(var),
        _ => None,
    }
}

/// `$x`, `$a['k']`, or either under `?? default`: when the left side is unset there is nothing to taint.
fn guarded_subject(expr: &Expr) -> Option<Guarded<'_>> {
    match &expr.kind {
        ExprKind::Variable(var) => Some(Guarded::Var(var)),
        ExprKind::Parenthesized(inner) | ExprKind::Cast(CastKind::String, inner) => {
            guarded_subject(inner)
        }
        ExprKind::NullCoalesce(nc) => guarded_subject(&nc.left),
        ExprKind::PropertyAccess(pa)
            if matches!(pa.object.kind, ExprKind::Variable(_))
                && crate::expr::helpers::extract_string_from_expr(&pa.property).is_some() =>
        {
            Some(Guarded::Prop(expr))
        }
        ExprKind::ArrayAccess(aa) => {
            let ExprKind::Variable(var) = &aa.array.kind else {
                return None;
            };
            let key = crate::expr::assignment::literal_key_name(aa.index.as_ref())?;
            Some(Guarded::Element {
                var: var.trim_start_matches('$'),
                key,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_patterns_bound_their_characters() {
        let expected = CharSet::range('a', 'z')
            .union(digits())
            .union(CharSet::of("_-"));
        assert_eq!(pattern_chars("/^[a-z0-9_-]+$/D"), Some(expected));
        assert!(pattern_chars("/[a-z]+/").is_none());
        assert!(pattern_chars("/^.+$/").is_none());
        assert!(pattern_chars("/^[^<]+$/").is_none());
        assert!(pattern_chars("/^a|b$/").is_none());
        assert!(pattern_chars("/^(?:yes|no)$/").is_some());
        assert!(pattern_chars("/^\\d{1,5}$/m").is_none());
    }

    #[test]
    fn replaced_class_leaves_the_other_characters() {
        let kept = survivors("/[^0-9]/").unwrap();
        assert_eq!(kept.ascii, digits().ascii);
        assert!(!kept.non_ascii);
        assert_eq!(survivors("/\\D+/").unwrap().ascii, digits().ascii);
        assert_eq!(survivors("/[^a-z]/i").unwrap().ascii, letters().ascii);
        let removed = survivors("/[<>]/").unwrap();
        assert!(!CharSet::of("<>").intersects(CharSet {
            ascii: removed.ascii,
            non_ascii: false
        }));
        assert!(removed.non_ascii);
        assert!(survivors("/[^0-9]{2}/").is_none());
        assert_eq!(survivors("/[^0-9]|x/").unwrap().ascii, digits().ascii);
        assert!(survivors("/ [^0-9]/x").is_none());
        assert!(survivors("/[^0-9]/e").is_none());
        assert!(survivors("/^[^0-9]/").is_none());
    }

    #[test]
    fn dollar_allows_a_trailing_newline() {
        let set = pattern_chars("/^[a-z]+$/").unwrap();
        assert!(set.intersects(CharSet::of("\n")));
        assert!(!safe_kinds(set).intersects(Taint::HEADER));
        assert!(safe_kinds(set).intersects(Taint::HTML));
        let strict = pattern_chars("/^[a-z]+\\z/").unwrap();
        assert!(safe_kinds(strict).intersects(Taint::HEADER));
    }

    #[test]
    fn letters_still_name_callables() {
        let kinds = safe_kinds(letters());
        assert!(kinds.intersects(Taint::SQL));
        assert!(!kinds.intersects(Taint::CALLABLE));
        assert!(safe_kinds(digits()).intersects(Taint::CALLABLE));
    }

    #[test]
    fn numeric_case_labels_keep_whitespace_kinds_tainted() {
        assert!(looks_numeric(" -1.5e3"));
        assert!(looks_numeric(".5"));
        assert!(!looks_numeric("x1"));
        assert!(!looks_numeric(""));
        let int = |n| php_ast::owned::Expr {
            kind: ExprKind::Int(n),
            span: Default::default(),
        };
        let kinds = case_safe_kinds(&int(1)).unwrap();
        assert!(kinds.intersects(Taint::HTML));
        assert!(!kinds.intersects(Taint::HEADER));
    }
}
