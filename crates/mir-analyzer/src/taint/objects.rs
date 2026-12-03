use super::*;
use crate::ast_ext::ArgExt as _;
use crate::ast_ext::ByteStringExt as _;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameBareExt as _;
use crate::ast_ext::NameResolveExt as _;

/// Properties read through `$this->name`, in source order, and the methods the
/// body calls on its own instance as `(receiver, lowercased name)`.
#[derive(Default)]
pub(super) struct ThisPropReads {
    pub(super) props: Vec<mir_types::Name>,
    pub(super) calls: Vec<(OwnCallReceiver, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnCallReceiver {
    Own,
    Parent,
}

fn is_this(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::Variable(v) if &**v == "this")
}

impl php_ast::owned::visitor::OwnedVisitor for ThisPropReads {
    type Break = ();

    fn visit_expr(&mut self, expr: &Expr) -> std::ops::ControlFlow<()> {
        match &expr.kind {
            ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa)
                if is_this(&pa.object) =>
            {
                if let Some(prop) = crate::expr::helpers::extract_string_from_expr(&pa.property) {
                    let prop = mir_types::Name::new(&prop);
                    if !self.props.contains(&prop) {
                        self.props.push(prop);
                    }
                }
            }
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) if is_this(&mc.object) => {
                self.note_call(OwnCallReceiver::Own, &mc.method);
            }
            ExprKind::StaticMethodCall(smc) => match smc.class.kind.name_bare() {
                Some(class) if class.eq_ignore_ascii_case("parent") => {
                    self.note_call(OwnCallReceiver::Parent, &smc.method);
                }
                Some(class)
                    if ["self", "static"]
                        .iter()
                        .any(|k| class.eq_ignore_ascii_case(k)) =>
                {
                    self.note_call(OwnCallReceiver::Own, &smc.method);
                }
                _ if is_this(&smc.class) => self.note_call(OwnCallReceiver::Own, &smc.method),
                _ => {}
            },
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}

impl ThisPropReads {
    fn note_call(&mut self, receiver: OwnCallReceiver, method: &Expr) {
        if let ExprKind::Identifier(name) = &method.kind {
            let call = (receiver, crate::util::php_ident_lowercase(name));
            if !self.calls.contains(&call) {
                self.calls.push(call);
            }
        }
    }
}

/// Give each parameter its label, replacing whatever taint the name had.
pub fn label_params<'p>(ctx: &mut FlowState, names: impl Iterator<Item = &'p str>) {
    if !ctx.param_parts.is_empty() {
        ctx.param_parts = Default::default();
    }
    if !ctx.param_wholes.is_empty() {
        ctx.param_wholes = Default::default();
    }
    ctx.object_guard_slots = None;
    for (index, name) in names.enumerate() {
        let label = Taint::param(index.min(super::SHARED_PARAM_SLOT));
        ctx.set_var_taint(name, label);
        ctx.set_param_parts(name, label);
        ctx.set_param_wholes(name, label);
    }
}

/// Key taint of iterating `expr`: when it is a parameter itself, its label
/// stands for the argument's key names rather than its whole value.
pub fn param_key_labels(expr: &Expr, key_taint: Taint, ctx: &FlowState) -> Taint {
    if !ctx.summarizing_taint {
        return key_taint;
    }
    let ExprKind::Variable(var) = &unwrap_parens(expr).kind else {
        return key_taint;
    };
    // Keys of an element of the argument aren't the argument's own keys.
    let wholes = ctx.param_wholes(var);
    (0..MAX_TRACKED_PARAMS)
        .filter(|param| {
            wholes.intersects(Taint::param(*param)) && !key_taint.param_kinds(*param).is_empty()
        })
        .fold(key_taint, |out, param| match ctx.key_label_slot(param) {
            Some(slot) => out.without_label(param) | Taint::label(slot, out.param_kinds(param)),
            None => out,
        })
}

/// Taint of `$var['key']` read from a parameter's own array: its label stands for the value under
/// that key of the argument rather than the whole argument.
pub fn param_element_labels(
    var: &str,
    key: mir_types::Name,
    taint: Taint,
    ctx: &FlowState,
) -> Taint {
    if !ctx.summarizing_taint {
        return taint;
    }
    // A listed key holds what was stored there: only a spread label in it is the element.
    let parts = match ctx.key_taints(var) {
        Some(keys) if keys.keys.iter().any(|(k, _)| *k == key) => {
            ctx.param_parts(var).intersection(keys.spread)
        }
        Some(keys) => ctx.param_parts(var) | keys.rest_parts,
        None => ctx.param_parts(var),
    };
    (0..MAX_TRACKED_PARAMS)
        .filter(|param| {
            parts.intersects(Taint::param(*param)) && !taint.param_kinds(*param).is_empty()
        })
        .fold(taint, |out, param| {
            match ctx.element_label_slot(param, key) {
                Some(slot) => out.without_label(param) | Taint::label(slot, out.param_kinds(param)),
                None => out,
            }
        })
}

/// Taint of `$var->prop` while `$var` holds a parameter's object whole: its label stands for that
/// property of the argument rather than the whole argument.
pub fn param_prop_labels(var: &str, prop: mir_types::Name, taint: Taint, ctx: &FlowState) -> Taint {
    if !ctx.summarizing_taint {
        return taint;
    }
    let wholes = ctx.param_wholes(var);
    if wholes.is_empty() {
        return taint;
    }
    let params = ctx.param_slots.len().min(MAX_TRACKED_PARAMS);
    // An object guard's slot stands for its parameter; other slots past the parameters don't.
    let guards = ctx.object_guards();
    let whole = |slot: usize| wholes.intersects(Taint::param(slot));
    (0..MAX_TRACKED_PARAMS)
        .filter(|slot| !taint.param_kinds(*slot).is_empty())
        .filter_map(|slot| match slot < params {
            true => whole(slot).then_some((slot, slot)),
            false => guards
                .iter()
                .find(|(p, s)| *s == slot && (whole(slot) || whole(*p)))
                .map(|(p, _)| (slot, *p)),
        })
        .fold(taint, |out, (slot, param)| {
            match ctx.param_prop_slot(param, prop) {
                Some(label) => out.without_label(slot) | Taint::label(label, out.param_kinds(slot)),
                None => out,
            }
        })
}

/// `$param['key']` reads of the parameters' arrays outside a test: an `isset()` or `empty()`, an
/// `is_*()` check, an `instanceof` or a comparison only looks at the value.
#[derive(Default)]
struct ValueKeyReads {
    params: Vec<mir_types::Name>,
    reads: Vec<(usize, mir_types::Name)>,
    testing: usize,
}

impl ValueKeyReads {
    fn tested(&mut self, exprs: &[&Expr]) -> std::ops::ControlFlow<()> {
        self.testing += 1;
        for expr in exprs {
            let _ = php_ast::owned::visitor::OwnedVisitor::visit_expr(self, expr);
        }
        self.testing -= 1;
        std::ops::ControlFlow::Continue(())
    }
}

impl php_ast::owned::visitor::OwnedVisitor for ValueKeyReads {
    type Break = ();

    fn visit_expr(&mut self, expr: &Expr) -> std::ops::ControlFlow<()> {
        use php_ast::ast::BinaryOp;
        match &expr.kind {
            ExprKind::Isset(items) => return self.tested(&items.iter().collect::<Vec<_>>()),
            ExprKind::Empty(inner) => return self.tested(&[inner]),
            ExprKind::Binary(b)
                if matches!(
                    b.op,
                    BinaryOp::Instanceof
                        | BinaryOp::Identical
                        | BinaryOp::NotIdentical
                        | BinaryOp::Equal
                        | BinaryOp::NotEqual
                        | BinaryOp::Less
                        | BinaryOp::LessOrEqual
                        | BinaryOp::Greater
                        | BinaryOp::GreaterOrEqual
                ) =>
            {
                return self.tested(&[&b.left, &b.right]);
            }
            ExprKind::FunctionCall(fc)
                if fc
                    .name
                    .kind
                    .name_bare()
                    .is_some_and(|n| n.len() > 3 && n[..3].eq_ignore_ascii_case("is_")) =>
            {
                let args: Vec<&Expr> = fc.args.iter().filter_map(|a| a.value()).collect();
                return self.tested(&args);
            }
            // `Element::children($param)`: the body reads the parameter's child elements.
            ExprKind::StaticMethodCall(smc)
                if matches!(&smc.method.kind, ExprKind::Identifier(m)
                    if m.eq_ignore_ascii_case("children") || m.eq_ignore_ascii_case("getVisibleChildren"))
                    && smc
                        .class
                        .kind
                        .name_bare()
                        .is_some_and(|c| c.ends_with("Element")) =>
            {
                let param = smc
                    .args
                    .first()
                    .and_then(|a| a.value())
                    .and_then(|v| match &v.kind {
                        ExprKind::Variable(name) => {
                            let name = name.trim_start_matches('$');
                            self.params.iter().position(|p| p.as_str() == name)
                        }
                        _ => None,
                    });
                if let Some(param) = param {
                    let key = crate::frameworks::drupal::children_key();
                    if !self.reads.contains(&(param, key)) {
                        self.reads.push((param, key));
                    }
                }
            }
            ExprKind::ArrayAccess(aa) if self.testing == 0 => {
                if let (ExprKind::Variable(name), Some(key)) = (
                    &aa.array.kind,
                    crate::expr::assignment::literal_key_name(aa.index.as_ref()),
                ) {
                    let name = name.trim_start_matches('$');
                    if let Some(param) = self.params.iter().position(|p| p.as_str() == name) {
                        if !self.reads.contains(&(param, key)) {
                            self.reads.push((param, key));
                        }
                    }
                }
            }
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}

/// Hand the label slots parameters and `$this`'s properties leave free to the
/// parameters the body proves objects (with `instanceof`, or a callee's).
pub fn seed_object_guards(
    ctx: &mut FlowState,
    params: &[mir_codebase::DeclaredParam],
    prop_labels: &[(usize, mir_types::Name)],
    body: &[php_ast::owned::Stmt],
    db: &dyn crate::db::MirDatabase,
    file: &str,
) {
    if !ctx.summarizing_taint {
        return;
    }
    let params = named_params(params);
    let tracked = params.len().min(MAX_TRACKED_PARAMS);
    let mut free: Vec<usize> = (tracked..MAX_TRACKED_PARAMS)
        .filter(|slot| !prop_labels.iter().any(|(s, _)| s == slot))
        .collect();
    // Callees' guards claim slots as they come; parameters this body tests
    // itself get theirs first.
    let tested = tested_variables(body, ctx, db, file);
    let assigned = (0..tracked)
        .filter(|i| {
            tested
                .iter()
                .any(|v| v.as_str() == params[*i].name.as_ref())
        })
        .zip(std::iter::from_fn(|| {
            (!free.is_empty()).then(|| free.remove(0))
        }))
        .collect();
    let mut values = ValueKeyReads {
        params: params[..tracked]
            .iter()
            .map(|p| mir_types::Name::new(p.name.trim_start_matches('$')))
            .collect(),
        ..ValueKeyReads::default()
    };
    for stmt in body {
        let _ = php_ast::owned::visitor::OwnedVisitor::visit_stmt(&mut values, stmt);
    }
    ctx.object_guard_slots = Some(std::sync::Arc::new(std::sync::Mutex::new(
        crate::flow_state::ObjectGuardSlots {
            free,
            assigned,
            keys: Vec::new(),
            elements: Vec::new(),
            props: Vec::new(),
            reserved: values.reads,
        },
    )));
}

/// How many of the tracked parameters the body proves objects.
pub(super) fn tested_param_count(
    params: &[mir_codebase::DeclaredParam],
    body: &[php_ast::owned::Stmt],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> usize {
    let tested = tested_variables(body, ctx, db, file);
    params
        .iter()
        .take(MAX_TRACKED_PARAMS)
        .filter(|p| tested.iter().any(|v| v.as_str() == p.name.as_ref()))
        .count()
}

/// Variables tested with `instanceof` or passed where a callee's assertion
/// proves them objects, and those whose values reach them by assignment or iteration.
pub(super) fn tested_variables(
    body: &[php_ast::owned::Stmt],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<mir_types::Name> {
    let mut scan = ObjectTests::default();
    for stmt in body {
        let _ = php_ast::owned::visitor::OwnedVisitor::visit_stmt(&mut scan, stmt);
    }
    let mut tested = scan.subjects;
    for (callee, args) in &scan.calls {
        let found = match callee {
            TestingCallee::Own(method) => ctx.self_fqcn.as_deref().and_then(|class| {
                crate::db::find_method_respecting_precedence(
                    db,
                    crate::db::Fqcn::from_str(db, class),
                    method,
                )
                .map(|(_, m)| (m.params.clone(), m.assertions.clone()))
            }),
            TestingCallee::Function(name) => name.kind.function_ref(db, file).and_then(|name| {
                name.find(db, file)
                    .map(|(_, f)| (f.params.clone(), f.assertions.clone()))
            }),
        };
        let Some((params, assertions)) = found else {
            continue;
        };
        for assertion in assertions.iter().filter(|a| {
            !a.negated
                && a.param_key.is_empty()
                && !a.ty.types.is_empty()
                && a.ty.types.iter().all(mir_types::Atomic::is_object)
        }) {
            let var = params
                .iter()
                .position(|p| p.name.as_ref() == assertion.param.as_ref())
                .and_then(|index| args.get(index).copied().flatten());
            if let Some(var) = var.filter(|v| !tested.contains(v)) {
                tested.push(var);
            }
        }
    }
    let mut index = 0;
    while let Some(var) = tested.get(index).copied() {
        for (target, sources) in &scan.copies {
            if *target == var {
                for source in sources {
                    if !tested.contains(source) {
                        tested.push(*source);
                    }
                }
            }
        }
        index += 1;
    }
    tested
}

#[derive(Default)]
pub(super) struct ObjectTests {
    subjects: Vec<mir_types::Name>,
    /// Each assigned variable and the variables its value is built from.
    copies: Vec<(mir_types::Name, Vec<mir_types::Name>)>,
    /// Calls whose assertions may prove an argument an object, with the
    /// variable passed at each leading positional argument.
    calls: Vec<(TestingCallee, Vec<Option<mir_types::Name>>)>,
}

pub(super) enum TestingCallee {
    /// A method of the analyzed class, lowercased.
    Own(String),
    Function(Expr),
}

impl ObjectTests {
    fn call(&mut self, callee: TestingCallee, args: &[php_ast::owned::Arg]) {
        let vars: Vec<Option<mir_types::Name>> = args
            .iter()
            .take_while(|a| a.name.is_none() && !a.unpack())
            .map(|a| match a.value().map(|v| &unwrap_parens(v).kind) {
                Some(ExprKind::Variable(v)) => {
                    Some(mir_types::Name::from(v.trim_start_matches('$')))
                }
                _ => None,
            })
            .collect();
        if vars.iter().any(Option::is_some) {
            self.calls.push((callee, vars));
        }
    }

    fn copy(&mut self, target: &Expr, value: &Expr) {
        let mut sources = VariableReads(Vec::new());
        let _ = php_ast::owned::visitor::OwnedVisitor::visit_expr(&mut sources, value);
        let mut targets = VariableReads(Vec::new());
        let _ = php_ast::owned::visitor::OwnedVisitor::visit_expr(&mut targets, target);
        for target in targets.0 {
            self.copies.push((target, sources.0.clone()));
        }
    }
}

impl php_ast::owned::visitor::OwnedVisitor for ObjectTests {
    type Break = ();

    fn visit_stmt(&mut self, stmt: &php_ast::owned::Stmt) -> std::ops::ControlFlow<()> {
        if let php_ast::owned::StmtKind::Foreach(fe) = &stmt.kind {
            self.copy(&fe.value, &fe.expr);
        }
        crate::recursion::walk_stmt(self, stmt)
    }

    fn visit_expr(&mut self, expr: &Expr) -> std::ops::ControlFlow<()> {
        match &expr.kind {
            ExprKind::Binary(b) if b.op == php_ast::ast::BinaryOp::Instanceof => {
                if let ExprKind::Variable(v) = &unwrap_parens(&b.left).kind {
                    let name = mir_types::Name::from(v.trim_start_matches('$'));
                    if !self.subjects.contains(&name) {
                        self.subjects.push(name);
                    }
                }
            }
            ExprKind::Assign(a) => self.copy(&a.target, &a.value),
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) if is_this(&mc.object) => {
                if let ExprKind::Identifier(method) = &mc.method.kind {
                    let method = crate::util::php_ident_lowercase(method);
                    self.call(TestingCallee::Own(method), &mc.args);
                }
            }
            ExprKind::StaticMethodCall(smc)
                if smc.class.kind.name_bare().is_some_and(|class| {
                    ["self", "static"]
                        .iter()
                        .any(|k| class.eq_ignore_ascii_case(k))
                }) =>
            {
                if let ExprKind::Identifier(method) = &smc.method.kind {
                    let method = crate::util::php_ident_lowercase(method);
                    self.call(TestingCallee::Own(method), &smc.args);
                }
            }
            ExprKind::FunctionCall(fc) if matches!(fc.name.kind, ExprKind::Name(_)) => {
                self.call(TestingCallee::Function(fc.name.clone()), &fc.args);
            }
            _ => {}
        }
        crate::recursion::walk_expr(self, expr)
    }
}

/// The variable a condition proves an object when it is `is_true`:
/// `$x instanceof C`, or `$x instanceof A || $x instanceof B`.
pub fn proven_object(expr: &Expr, is_true: bool) -> Option<&str> {
    use php_ast::ast::{BinaryOp, UnaryPrefixOp};
    match &expr.kind {
        ExprKind::Parenthesized(inner) => proven_object(inner, is_true),
        ExprKind::UnaryPrefix(u) if u.op == UnaryPrefixOp::BooleanNot => {
            proven_object(&u.operand, !is_true)
        }
        ExprKind::Binary(b) if is_true && b.op == BinaryOp::Instanceof => {
            match &unwrap_parens(&b.left).kind {
                ExprKind::Variable(v) => Some(&**v),
                _ => None,
            }
        }
        ExprKind::Binary(b)
            if is_true && matches!(b.op, BinaryOp::BooleanOr | BinaryOp::LogicalOr) =>
        {
            let left = proven_object(&b.left, true)?;
            (proven_object(&b.right, true) == Some(left)).then_some(left)
        }
        _ => None,
    }
}

/// `var` holds an object here: each parameter whose own value it holds now
/// flows only as that parameter's object guard.
pub fn guard_object(ctx: &mut FlowState, var: &str) {
    let parts = ctx.param_parts(var);
    if parts.is_empty() {
        return;
    }
    let guards = object_guard_slots(ctx.var_taint(var), parts, ctx);
    ctx.map_var_taint(var, |taint| as_object(taint, &guards));
    ctx.set_param_parts(var, parts);
}

/// `(param, slot)` for each parameter `taint` carries `parts` of, claiming its
/// object guard slot.
pub(super) fn object_guard_slots(
    taint: Taint,
    parts: Taint,
    ctx: &FlowState,
) -> Vec<(usize, usize)> {
    (0..MAX_TRACKED_PARAMS)
        .filter(|param| {
            parts.intersects(Taint::param(*param)) && !taint.param_kinds(*param).is_empty()
        })
        .filter_map(|param| Some((param, ctx.object_guard_slot(param)?)))
        .collect()
}

/// `taint` of a value known to be an object: each parameter in `guards` flows
/// as its object guard instead.
pub(super) fn as_object(taint: Taint, guards: &[(usize, usize)]) -> Taint {
    guards.iter().fold(taint, |out, (param, slot)| {
        out.without_label(*param) | Taint::label(*slot, out.param_kinds(*param))
    })
}

/// Taint an argument passes into a callee's object guard: when it holds
/// (part of) a parameter of the body being summarized, that only flows if the
/// parameter holds an object too.
pub(super) fn object_arg_taint(
    value: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    let taint = value_taint(value, ctx, db, file);
    let guards = object_guard_slots(taint, param_parts(value, ctx, db, file), ctx);
    as_object(taint, &guards)
}

/// Label slots `expr` carries only as (part of) an argument itself: the
/// parameter, a copy, or its elements, never something computed from it.
pub fn param_parts(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if !ctx.summarizing_taint {
        return Taint::NONE;
    }
    let (parts, computed) = split_param_parts(expr, ctx, db, file);
    parts.difference(computed)
}

/// Label slots `expr` carries as (part of) an argument, and those it carries
/// through anything else.
pub(super) fn split_param_parts(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> (Taint, Taint) {
    let either = |exprs: &[&Expr]| {
        exprs.iter().fold((Taint::NONE, Taint::NONE), |(p, c), e| {
            let (ep, ec) = split_param_parts(e, ctx, db, file);
            (p | ep, c | ec)
        })
    };
    match &expr.kind {
        ExprKind::Variable(name) => {
            let parts = ctx.param_parts(name);
            let slots = expr_taint(expr, ctx, db, file).label_slots();
            (parts.intersection(slots), slots.difference(parts))
        }
        ExprKind::Parenthesized(inner) => split_param_parts(inner, ctx, db, file),
        // `$this->prop`: the labels that stand for its elements by key, as a parameter's do.
        ExprKind::PropertyAccess(pa) => {
            let slots = expr_taint(expr, ctx, db, file).label_slots();
            let spread = match (
                &pa.object.kind,
                crate::expr::helpers::extract_string_from_expr(&pa.property),
            ) {
                (ExprKind::Variable(object), Some(prop)) if &**object == "this" => ctx
                    .prop_keys(object, &prop)
                    .map_or(Taint::NONE, |keys| keys.spread),
                _ => Taint::NONE,
            };
            (spread.intersection(slots), slots.difference(spread))
        }
        ExprKind::ArrayAccess(aa) => {
            let (parts, computed) = split_param_parts(&aa.array, ctx, db, file);
            let slots = expr_taint(expr, ctx, db, file).label_slots();
            (parts.intersection(slots), computed.intersection(slots))
        }
        ExprKind::Ternary(t) => {
            either(&[t.then_expr.as_ref().unwrap_or(&t.condition), &t.else_expr])
        }
        ExprKind::NullCoalesce(nc) => either(&[&nc.left, &nc.right]),
        ExprKind::Array(elements) => either(
            &elements
                .iter()
                .flat_map(|el| el.key.iter().chain(std::iter::once(el.value())))
                .collect::<Vec<_>>(),
        ),
        ExprKind::FunctionCall(fc) => match element_preserving_args(&fc.name, &fc.args, db, file) {
            Some(arrays) => either(&arrays),
            None => split_call_parts(expr, ctx, db, file),
        },
        ExprKind::MethodCall(_)
        | ExprKind::NullsafeMethodCall(_)
        | ExprKind::StaticMethodCall(_) => split_call_parts(expr, ctx, db, file),
        _ => (Taint::NONE, expr_taint(expr, ctx, db, file).label_slots()),
    }
}

/// [`split_param_parts`] of a call: arguments a summarized callee returns
/// unchanged keep their parts.
pub(super) fn split_call_parts(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> (Taint, Taint) {
    let slots = expr_taint(expr, ctx, db, file).label_slots();
    if slots.is_empty() {
        return (Taint::NONE, Taint::NONE);
    }
    let Some((summary, params, args)) = summarized_callee(expr, ctx, db, file) else {
        return (Taint::NONE, slots);
    };
    let (mut parts, mut computed) = (Taint::NONE, Taint::NONE);
    for slot in 0..MAX_TRACKED_PARAMS {
        if summary.returns.param_kinds(slot).is_empty() || summary.prop_label(slot).is_some() {
            continue;
        }
        let unchanged = summary.return_parts.intersects(Taint::param(slot))
            && !summary.is_object_guard(slot)
            && !summary.is_key_label(slot)
            && summary.param_prop(slot).is_none();
        for param in summary.slot_params(slot) {
            for arg in param_arg_exprs(&params, args, param) {
                let (p, c) = split_param_parts(arg, ctx, db, file);
                if unchanged {
                    parts |= p;
                    computed |= c;
                } else {
                    computed |= p | c;
                }
            }
        }
    }
    // The receiver's own taint may flow into the result as well.
    if let ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) = &expr.kind {
        computed |= expr_taint(&mc.object, ctx, db, file).label_slots();
    }
    let parts = parts.difference(computed);
    (parts, slots.difference(parts))
}

/// A callee's summary and parameters, with the arguments a call passes.
pub(super) type SummarizedCall<'e> = (
    TaintSummary,
    std::sync::Arc<[mir_codebase::DeclaredParam]>,
    &'e [php_ast::owned::Arg],
);

/// The call whose single target is a summarized user function or method
/// without taint annotations.
pub(super) fn summarized_callee<'e>(
    expr: &'e Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<SummarizedCall<'e>> {
    let method = |class: &str, name: &Expr, args: &'e [php_ast::owned::Arg]| {
        let ExprKind::Identifier(name) = &name.kind else {
            return None;
        };
        let lower = crate::util::php_ident_lowercase(name);
        let (owner, m) = crate::db::find_method_respecting_precedence(
            db,
            crate::db::Fqcn::from_str(db, class),
            &lower,
        )?;
        if m.is_abstract
            || m.taint.is_some()
            || crate::db::is_interface(db, owner.as_ref())
            || CalleeBody::of(m.location.as_ref(), file) != CalleeBody::Summarized
            || !crate::db::taint_sources::method_returns_param(db, file, owner.as_ref(), &lower)
        {
            return None;
        }
        let summary = crate::db::method_taint_summary(db, file, owner.as_ref(), &lower)?;
        Some((summary, m.params.clone(), args))
    };
    match &expr.kind {
        ExprKind::FunctionCall(fc) => {
            let (_, f) = fc.name.kind.function_ref(db, file)?.find(db, file)?;
            if f.taint.is_some()
                || CalleeBody::of(f.location.as_ref(), file) != CalleeBody::Summarized
                || !crate::db::taint_sources::function_returns_param(db, file, f.fqn.as_ref())
            {
                return None;
            }
            let summary = crate::db::function_taint_summary(db, file, f.fqn.as_ref())?;
            Some((summary, f.params.clone(), &fc.args[..]))
        }
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            match receiver_classes(&mc.object, ctx, db, file).as_slice() {
                [class] => method(class, &mc.method, &mc.args),
                _ => None,
            }
        }
        ExprKind::StaticMethodCall(smc) => {
            let class = smc.class.kind.resolve_name_ref(db, file)?;
            let class = match class.as_str() {
                "self" | "static" => ctx.self_fqcn.clone()?,
                "parent" => ctx.parent_fqcn.clone()?,
                resolved => std::sync::Arc::from(resolved),
            };
            method(&class, &smc.method, &smc.args)
        }
        _ => None,
    }
}

/// Taint the object a call to a summarized user function or method returns holds in each
/// instance property, from what the callee stores in the object it returns.
pub fn returned_prop_taints(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(mir_types::Name, Taint)> {
    if !chain_passes_taint(expr, ctx, db, file) {
        return Vec::new();
    }
    // A fluent chain is walked once from its root outwards, carrying each call's declared type.
    let mut hops: Vec<&Expr> = Vec::new();
    let mut root = unwrap_parens(expr);
    while let ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) = &root.kind {
        hops.push(root);
        root = unwrap_parens(&mc.object);
    }
    let Some(innermost) = hops.pop() else {
        let callee = object_returning_callee(root, ctx, db, file);
        return call_returned_props(root, callee, Vec::new(), ctx, db, file);
    };
    let callee = object_returning_callee(innermost, ctx, db, file);
    let mut props = match callee {
        Some(_) => call_returned_props(
            innermost,
            callee,
            object_prop_taints(root, ctx, db, file),
            ctx,
            db,
            file,
        ),
        None => Vec::new(),
    };
    if hops.is_empty() {
        return props;
    }
    let mut ty = chained_object_type(root, ctx, db, file)
        .map(|root_ty| declared_call_type(&root_ty, innermost, db));
    while let Some(hop) = hops.pop() {
        let (ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc)) = &hop.kind else {
            return Vec::new();
        };
        let receiver_ty = ty.unwrap_or_else(mir_types::Type::empty);
        let callee = match chain_classes(&receiver_ty).as_slice() {
            [class] => object_returning_method(class, &mc.method, db, file),
            _ => None,
        };
        props = match callee {
            Some(_) => call_returned_props(hop, callee, props, ctx, db, file),
            None => Vec::new(),
        };
        ty = Some(declared_call_type(&receiver_ty, hop, db));
    }
    props
}

/// Classes a chained receiver of declared type `ty` may be, as [`receiver_classes`] and its
/// [`chained_receiver_classes`] fallback see them.
fn chain_classes(ty: &mir_types::Type) -> Vec<std::sync::Arc<str>> {
    use mir_types::Atomic;
    let named: Vec<std::sync::Arc<str>> = ty
        .types
        .iter()
        .filter_map(|atom| match atom {
            Atomic::TNamedObject { fqcn, .. } => Some(std::sync::Arc::from(fqcn.as_ref())),
            _ => None,
        })
        .collect();
    if !named.is_empty() {
        return named;
    }
    ty.types
        .iter()
        .filter_map(|atom| match atom {
            Atomic::TStaticObject { fqcn } | Atomic::TSelf { fqcn } => {
                Some(std::sync::Arc::from(fqcn.as_ref()))
            }
            _ => None,
        })
        .collect()
}

/// Declared return type of the method call `call` on a receiver of declared type `receiver`.
fn declared_call_type(
    receiver: &mir_types::Type,
    call: &Expr,
    db: &dyn crate::db::MirDatabase,
) -> mir_types::Type {
    use mir_types::Atomic;
    let mut result = mir_types::Type::empty();
    let (ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc)) = &call.kind else {
        return result;
    };
    let ExprKind::Identifier(name) = &mc.method.kind else {
        return result;
    };
    let lower = crate::util::php_ident_lowercase(name);
    for atom in &receiver.types {
        if let Atomic::TNamedObject { fqcn, .. }
        | Atomic::TSelf { fqcn }
        | Atomic::TStaticObject { fqcn }
        | Atomic::TParent { fqcn } = atom
        {
            let found = crate::db::find_method_respecting_precedence(
                db,
                crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                &lower,
            );
            if let Some(ty) = found.and_then(|(_, m)| m.return_type.as_deref().cloned()) {
                result.merge_with(&ty);
            }
        }
    }
    result
}

/// Properties of the object the call `expr` to `callee` returns, given its receiver's.
fn call_returned_props(
    expr: &Expr,
    callee: Option<ObjectCallee>,
    receiver_props: Vec<(mir_types::Name, Taint)>,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(mir_types::Name, Taint)> {
    let Some(callee) = callee else {
        return Vec::new();
    };
    let (args, receiver): (&[php_ast::owned::Arg], Option<&Expr>) = match &unwrap_parens(expr).kind
    {
        ExprKind::FunctionCall(fc) => (&fc.args, None),
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => (&mc.args, Some(&mc.object)),
        ExprKind::StaticMethodCall(smc) => (&smc.args, None),
        _ => return Vec::new(),
    };
    // Like a receiver's, a returned object's properties only demand summaries for source data.
    let passed = receiver_props
        .iter()
        .fold(args_value_taint(args, ctx, db, file), |acc, (_, t)| {
            acc | *t
        });
    // A parameter object's properties are labels its summary returns on demand.
    let param_receiver = receiver.is_some_and(|r| is_fluent_param_receiver(r, ctx, db, file));
    if demanding_taint(passed, ctx).is_empty() && !param_receiver {
        return Vec::new();
    }
    let (summary, params) = match callee {
        ObjectCallee::Function(fqn, params) => {
            match crate::db::function_taint_summary(db, file, fqn.as_ref()) {
                Some(summary) => (summary, params),
                None => return Vec::new(),
            }
        }
        ObjectCallee::Method(owner, lower, params) => {
            match crate::db::method_taint_summary(db, file, owner.as_ref(), &lower) {
                Some(summary) => (summary, params),
                None => return Vec::new(),
            }
        }
    };
    let mut props: Vec<(mir_types::Name, Taint)> = Vec::new();
    let mut add = |prop: mir_types::Name, taint: Taint| {
        if taint.is_empty() {
            return;
        }
        match props.iter_mut().find(|(p, _)| *p == prop) {
            Some((_, held)) => *held |= taint,
            None => props.push((prop, taint)),
        }
    };
    for (prop, taint) in &summary.return_props {
        let resolved = resolve_labels(*taint, |slot| {
            summary.slot_taint(slot, receiver, &params, args, ctx, db, file)
        });
        add(*prop, resolved);
    }
    for slot in 0..params.len() {
        if let Some(arg) = returned_object_arg(&summary, slot, &params, args, ctx) {
            for (prop, taint) in object_prop_taints(arg, ctx, db, file) {
                add(prop, taint);
            }
        }
    }
    if summary.returns_receiver {
        for (prop, taint) in receiver_props {
            add(prop, taint);
        }
    }
    props
}

/// What property `prop` holds after a fluent chain on a parameter object: what the last call
/// returns there, or the receiver's own when it leaves the property alone.
pub(super) fn fluent_param_prop_taint(
    chain: &Expr,
    prop: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Taint> {
    let ExprKind::MethodCall(mc) = &unwrap_parens(chain).kind else {
        return None;
    };
    if !is_fluent_param_receiver(chain, ctx, db, file) {
        return None;
    }
    let Some(ObjectCallee::Method(owner, lower, params)) =
        object_returning_callee(chain, ctx, db, file)
    else {
        return None;
    };
    let summary = crate::db::method_taint_summary(db, file, owner.as_ref(), &lower)?;
    Some(
        match summary.return_props.iter().find(|(name, _)| *name == prop) {
            Some((_, taint)) => resolve_labels(*taint, |slot| {
                summary.slot_taint(slot, Some(&mc.object), &params, &mc.args, ctx, db, file)
            }),
            None => receiver_prop_taint(Some(&mc.object), prop, ctx, db, file),
        },
    )
}

/// Whether some call of the chain `expr` ends, or the object the chain starts at, passes data a
/// summary demands; a returned object's properties hold only what is passed in.
fn chain_passes_taint(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    let passes = |args: &[php_ast::owned::Arg]| {
        !demanding_taint(args_value_taint(args, ctx, db, file), ctx).is_empty()
    };
    let mut current = expr;
    loop {
        match &unwrap_parens(current).kind {
            ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
                if passes(&mc.args) {
                    return true;
                }
                current = &mc.object;
            }
            ExprKind::FunctionCall(fc) => return passes(&fc.args),
            ExprKind::StaticMethodCall(smc) => return passes(&smc.args),
            _ => {
                return is_fluent_param_receiver(current, ctx, db, file)
                    || object_prop_taints(current, ctx, db, file)
                        .iter()
                        .any(|(_, taint)| !demanding_taint(*taint, ctx).is_empty())
            }
        }
    }
}

enum ObjectCallee {
    Function(
        std::sync::Arc<str>,
        std::sync::Arc<[mir_codebase::DeclaredParam]>,
    ),
    Method(
        std::sync::Arc<str>,
        String,
        std::sync::Arc<[mir_codebase::DeclaredParam]>,
    ),
}

/// Whether a callee declared at `location` has a summary that may return an object.
fn summarized_object_returner(
    location: Option<&mir_types::Location>,
    annotated: bool,
    return_type: Option<&mir_types::Type>,
    file: &str,
) -> bool {
    !annotated
        && CalleeBody::of(location, file) == CalleeBody::Summarized
        && return_type.is_none_or(may_be_object)
}

/// The summarized method `name` of `class`, when it may return an object built from its
/// arguments or its receiver.
fn object_returning_method(
    class: &str,
    name: &Expr,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<ObjectCallee> {
    let ExprKind::Identifier(name) = &name.kind else {
        return None;
    };
    let lower = crate::util::php_ident_lowercase(name);
    let (owner, m) = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, class),
        &lower,
    )?;
    if m.is_abstract
        || !summarized_object_returner(
            m.location.as_ref(),
            m.taint.is_some(),
            m.return_type.as_deref(),
            file,
        )
        || crate::db::is_interface(db, owner.as_ref())
        || !crate::db::taint_sources::method_returns_object(db, file, owner.as_ref(), &lower)
    {
        return None;
    }
    Some(ObjectCallee::Method(
        std::sync::Arc::from(owner.as_ref()),
        lower,
        m.params.clone(),
    ))
}

/// The summarized user function or method a call runs, when it may return an object built from
/// its arguments or its receiver.
fn object_returning_callee(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<ObjectCallee> {
    let method = |class: &str, name: &Expr| object_returning_method(class, name, db, file);
    match &unwrap_parens(expr).kind {
        ExprKind::FunctionCall(fc) => {
            let name = fc.name.kind.function_ref(db, file)?;
            let (_, f) = name.find(db, file)?;
            if !summarized_object_returner(
                f.location.as_ref(),
                f.taint.is_some(),
                f.return_type.as_deref(),
                file,
            ) || !crate::db::taint_sources::function_returns_object(db, file, f.fqn.as_ref())
            {
                return None;
            }
            Some(ObjectCallee::Function(
                std::sync::Arc::from(f.fqn.as_ref()),
                f.params.clone(),
            ))
        }
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let classes = match receiver_classes(&mc.object, ctx, db, file) {
                classes if !classes.is_empty() => classes,
                _ => chained_receiver_classes(&mc.object, ctx, db, file),
            };
            match classes.as_slice() {
                [class] => method(class, &mc.method),
                _ => None,
            }
        }
        ExprKind::StaticMethodCall(smc) => {
            let class = smc.class.kind.resolve_name_ref(db, file)?;
            let class = match class.as_str() {
                "self" | "static" => ctx.self_fqcn.clone()?,
                "parent" => ctx.parent_fqcn.clone()?,
                resolved => std::sync::Arc::from(resolved),
            };
            method(&class, &smc.method)
        }
        _ => None,
    }
}

/// Whether a value of declared type `ty` may itself be an object, not one inside an array.
fn may_be_object(ty: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    ty.types.iter().any(|atom| {
        matches!(
            atom,
            Atomic::TNamedObject { .. }
                | Atomic::TStaticObject { .. }
                | Atomic::TSelf { .. }
                | Atomic::TParent { .. }
                | Atomic::TObject
                | Atomic::TMixed
                | Atomic::TTemplateParam { .. }
        )
    })
}

/// The arrays a builtin's result takes its elements from unchanged
/// (`array_filter($xs, $f)`, `array_merge($a, $b)`, `reset($xs)`).
pub(super) fn element_preserving_args<'e>(
    callee: &Expr,
    args: &'e [php_ast::owned::Arg],
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<Vec<&'e Expr>> {
    let name = callee.kind.function_ref(db, file)?;
    let global = name.global_name(db, file)?;
    let values =
        |n: usize| -> Vec<&Expr> { args.iter().take(n).filter_map(|a| a.value()).collect() };
    match crate::util::php_ident_lowercase(global).as_str() {
        "array_filter"
        | "array_values"
        | "array_reverse"
        | "array_slice"
        | "array_unique"
        | "array_diff"
        | "array_diff_key"
        | "array_diff_assoc"
        | "array_intersect"
        | "array_intersect_key"
        | "array_intersect_assoc"
        | "reset"
        | "end"
        | "current"
        | "pos"
        | "next"
        | "prev"
        | "array_shift"
        | "array_pop" => Some(values(1)),
        "array_merge" | "array_replace" => Some(values(args.len())),
        // A WordPress filter returns the value its callbacks changed.
        lower if crate::frameworks::wordpress::returns_filtered_value(db, lower) => Some(
            crate::taint_guard::positional_arg(args, 1)
                .into_iter()
                .collect(),
        ),
        _ => None,
    }
}

/// Whether a value of type `ty` may be, or contain, an object.
pub(crate) fn type_may_hold_object(ty: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    ty.types.is_empty()
        || ty.types.iter().any(|atom| match atom {
            Atomic::TString
            | Atomic::TLiteralString(_)
            | Atomic::TCallableString
            | Atomic::TClassString(_)
            | Atomic::TNonEmptyString
            | Atomic::TNonFalsyString
            | Atomic::TRefinedString { .. }
            | Atomic::TNumericString
            | Atomic::TInt
            | Atomic::TLiteralInt(_)
            | Atomic::TIntRange { .. }
            | Atomic::TPositiveInt
            | Atomic::TNegativeInt
            | Atomic::TNonNegativeInt
            | Atomic::TRefinedInt(_)
            | Atomic::TFloat
            | Atomic::TIntegralFloat
            | Atomic::TLiteralFloat(..)
            | Atomic::TBool
            | Atomic::TTrue
            | Atomic::TFalse
            | Atomic::TNull
            | Atomic::TVoid
            | Atomic::TNever
            | Atomic::TScalar
            | Atomic::TNumeric
            | Atomic::TInterfaceString(_)
            | Atomic::TEnumString
            | Atomic::TTraitString => false,
            Atomic::TArray { key: _, value }
            | Atomic::TNonEmptyArray { key: _, value }
            | Atomic::TList { value }
            | Atomic::TNonEmptyList { value } => type_may_hold_object(value),
            Atomic::TKeyedArray {
                properties,
                is_open,
                ..
            } => *is_open || properties.values().any(|p| type_may_hold_object(&p.ty)),
            _ => true,
        })
}

/// Whether `expr`'s value may be, or contain, an object, judged from its shape
/// and declared types; request data never is.
pub fn value_may_hold_object(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> bool {
    use php_ast::ast::BinaryOp;
    let declared = |ty: Option<&mir_types::Type>| ty.is_none_or(type_may_hold_object);
    match &unwrap_parens(expr).kind {
        ExprKind::Variable(name) => {
            let name = name.trim_start_matches('$');
            !is_superglobal(name)
                && !ctx.is_plain(name)
                && declared(ctx.vars.get(&mir_types::Name::from(name)).map(|t| &**t))
        }
        ExprKind::ArrayAccess(aa) => value_may_hold_object(&aa.array, ctx, db, file),
        ExprKind::String(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::InterpolatedString(_)
        | ExprKind::Heredoc { .. }
        | ExprKind::Nowdoc { .. }
        | ExprKind::Isset(_)
        | ExprKind::Empty(_)
        | ExprKind::MagicConst(_) => false,
        ExprKind::Cast(kind, inner) => match kind {
            php_ast::ast::CastKind::Array => value_may_hold_object(inner, ctx, db, file),
            php_ast::ast::CastKind::Object => true,
            _ => false,
        },
        ExprKind::Binary(b) => !matches!(
            b.op,
            BinaryOp::Concat
                | BinaryOp::Equal
                | BinaryOp::NotEqual
                | BinaryOp::Identical
                | BinaryOp::NotIdentical
                | BinaryOp::Less
                | BinaryOp::Greater
                | BinaryOp::LessOrEqual
                | BinaryOp::GreaterOrEqual
                | BinaryOp::Spaceship
                | BinaryOp::BooleanAnd
                | BinaryOp::BooleanOr
                | BinaryOp::LogicalAnd
                | BinaryOp::LogicalOr
                | BinaryOp::LogicalXor
                | BinaryOp::Instanceof
        ),
        ExprKind::Array(elements) => elements
            .iter()
            .any(|el| value_may_hold_object(el.value(), ctx, db, file)),
        ExprKind::Ternary(t) => {
            value_may_hold_object(t.then_expr.as_ref().unwrap_or(&t.condition), ctx, db, file)
                || value_may_hold_object(&t.else_expr, ctx, db, file)
        }
        ExprKind::NullCoalesce(nc) => {
            value_may_hold_object(&nc.left, ctx, db, file)
                || value_may_hold_object(&nc.right, ctx, db, file)
        }
        ExprKind::FunctionCall(fc) => {
            let Some(name) = fc.name.kind.function_ref(db, file) else {
                return true;
            };
            name.find(db, file)
                .is_none_or(|(_, f)| declared(f.return_type.as_deref()))
        }
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let ExprKind::Identifier(method) = &mc.method.kind else {
                return true;
            };
            let Some(recv) =
                crate::expr::assignment::resolve_chained_receiver_type(&mc.object, ctx, db, file)
            else {
                return true;
            };
            let method = crate::util::php_ident_lowercase(method);
            recv.types.is_empty()
                || recv.types.iter().any(|atom| {
                    let mir_types::Atomic::TNamedObject { fqcn, .. } = atom else {
                        return true;
                    };
                    crate::db::find_method_respecting_precedence(
                        db,
                        crate::db::Fqcn::from_str(db, fqcn.as_ref()),
                        &method,
                    )
                    .is_none_or(|(_, m)| m.return_type.as_deref().is_none_or(type_may_hold_object))
                })
        }
        _ => true,
    }
}

/// The analyzed class's own property a write lands in: `$this->p`, `$this->p['k']`,
/// `$this->p->q`, `self::$p`.
pub fn own_property_written(
    target: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<mir_types::Name> {
    match &target.kind {
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            match &pa.object.kind {
                ExprKind::Variable(v) if &**v == "this" => {
                    let prop = crate::expr::helpers::extract_string_from_expr(&pa.property)?;
                    Some(crate::db::taint_sources::prop_key(&prop, false))
                }
                _ => own_property_written(&pa.object, ctx, db, file),
            }
        }
        ExprKind::ArrayAccess(aa) => own_property_written(&aa.array, ctx, db, file),
        ExprKind::StaticPropertyAccess(spa) => {
            let (fqcn, prop) =
                crate::expr::assignment::resolve_static_prop_target(spa, ctx, db, file)?;
            (ctx.self_fqcn.as_deref() == Some(fqcn.as_ref()))
                .then(|| crate::db::taint_sources::prop_key(&prop, true))
        }
        _ => None,
    }
}

/// Source taint any method of `class` or its ancestors may store in property `key`.
pub fn class_property_taint(
    db: &dyn crate::db::MirDatabase,
    from: &str,
    class: &str,
    key: mir_types::Name,
) -> Taint {
    if !db.taint_analysis() {
        return Taint::NONE;
    }
    crate::db::taint_sources::class_property_writers(db, from, class, key)
        .iter()
        .fold(Taint::NONE, |acc, (owner, method)| {
            acc | crate::db::method_taint_summary(db, from, owner.as_str(), method.as_str())
                .map_or(Taint::NONE, |s| s.prop_write(key))
        })
}

/// `f(...func_get_args())` passes the body's own parameters on by position, each its own argument.
pub fn forwarded_args<'a>(
    args: &'a [php_ast::owned::Arg],
    ctx: &FlowState,
) -> std::borrow::Cow<'a, [php_ast::owned::Arg]> {
    use php_ast::owned::{Arg, ArgKind};
    let forwards = |a: &Arg| {
        a.unpack()
            && a.value().is_some_and(|v| {
                matches!(&unwrap_parens(v).kind, ExprKind::FunctionCall(fc)
                    if crate::ast_ext::NameBareExt::name_bare(&fc.name.kind)
                        .is_some_and(|n| n.eq_ignore_ascii_case("func_get_args")))
            })
    };
    if !ctx.summarizing_taint || !args.iter().any(forwards) {
        return std::borrow::Cow::Borrowed(args);
    }
    let mut out = Vec::with_capacity(args.len() + ctx.param_slots.len());
    for arg in args {
        if !forwards(arg) {
            out.push(arg.clone());
            continue;
        }
        for name in ctx.param_slots.iter() {
            let value = Expr {
                kind: ExprKind::Variable(name.as_str().into()),
                span: arg.span,
            };
            out.push(Arg::new(None, ArgKind::Value(value), arg.span));
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Expressions passed for declared parameter `index`, including a spread that may cover it.
pub fn param_arg_exprs<'e>(
    params: &[mir_codebase::DeclaredParam],
    args: &'e [php_ast::owned::Arg],
    index: usize,
) -> Vec<&'e Expr> {
    let Some(param) = params.get(index) else {
        return Vec::new();
    };
    bound_arg_exprs(
        args,
        index,
        param.name.as_ref(),
        param.is_variadic,
        |name| params.iter().any(|p| p.name.as_ref() == name),
    )
}

/// Expressions passed for the parameter `name` at `index`; `is_param` tells declared names
/// from the extra named arguments a variadic collects. A spread of an array literal binds
/// element by element, any other spread may cover every parameter from its position on.
pub(super) fn bound_arg_exprs<'e>(
    args: &'e [php_ast::owned::Arg],
    index: usize,
    name: &str,
    variadic: bool,
    is_param: impl Fn(&str) -> bool,
) -> Vec<&'e Expr> {
    let named_here = |key: &str| key == name || (variadic && !is_param(key));
    let mut out = Vec::new();
    let mut position = 0;
    for arg in args {
        let Some(value) = arg.value() else {
            position += 1;
            continue;
        };
        if let Some(arg_name) = &arg.name {
            if named_here(&crate::parser::name_to_string_owned(arg_name)) {
                out.push(value);
            }
            continue;
        }
        if !arg.unpack() {
            if position == index || (variadic && position >= index) {
                out.push(value);
            }
            position += 1;
            continue;
        }
        let ExprKind::Array(elements) = &unwrap_parens(value).kind else {
            if position <= index || variadic {
                out.push(value);
            }
            position += 1;
            continue;
        };
        // An element that may expand to any number of arguments leaves later positions unknown.
        let mut open_ended = false;
        for el in elements {
            match literal_element_key(el) {
                ElementKey::Named(key) => {
                    if named_here(key) {
                        out.push(el.value());
                    }
                }
                ElementKey::Positional => {
                    if position == index
                        || (variadic && (open_ended || position >= index))
                        || (open_ended && position <= index)
                    {
                        out.push(el.value());
                    }
                    position += 1;
                }
                ElementKey::Unknown => {
                    open_ended = true;
                    out.push(el.value());
                }
            }
        }
    }
    out
}

/// How an array-literal element binds when the array is spread into a call.
pub(super) enum ElementKey<'e> {
    Named(&'e str),
    Positional,
    Unknown,
}

pub(super) fn literal_element_key(el: &php_ast::owned::ArrayElement) -> ElementKey<'_> {
    if el.is_spread() {
        return ElementKey::Unknown;
    }
    match el.key.as_ref().map(|k| &k.kind) {
        None | Some(ExprKind::Int(_)) => ElementKey::Positional,
        Some(ExprKind::String(key)) => ElementKey::Named(key.as_str()),
        Some(_) => ElementKey::Unknown,
    }
}

/// Taint of the arguments bound to parameter `index`.
pub fn param_arg_taint(
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    index: usize,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    param_arg_exprs(params, args, index)
        .into_iter()
        .fold(Taint::NONE, |acc, e| acc | expr_taint(e, ctx, db, file))
}

/// The property of a builtin `Exception` or `Error` holding its message.
pub const THROWABLE_MESSAGE: &str = "message";

/// Whether `new $class` runs the builtin `Exception` or `Error` constructor.
pub fn throwable_constructor(db: &dyn crate::db::MirDatabase, class: &str) -> bool {
    crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, class), "__construct")
        .is_some_and(|(owner, _)| matches!(owner.as_ref(), "Exception" | "Error"))
}

/// The message argument of a builtin `Exception` or `Error` constructor call.
pub fn throwable_message_taint(
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    crate::taint_guard::positional_arg(args, 0)
        .or_else(|| {
            args.iter()
                .find(|a| a.name.as_ref().is_some_and(|n| n.last_part() == "message"))
                .and_then(|a| a.value())
        })
        .map_or(Taint::NONE, |m| stringified_taint(m, ctx, db, file))
}

/// Taint `new` leaves in each instance property of the object it creates,
/// from what the constructor stores there.
pub fn constructed_prop_taints(
    new: &php_ast::owned::NewExpr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(mir_types::Name, Taint)> {
    let Some(resolved) = new.class.kind.resolve_name_ref(db, file) else {
        return Vec::new();
    };
    let class = match resolved.as_str() {
        "self" | "static" => ctx.self_fqcn.clone(),
        "parent" => ctx.parent_fqcn.clone(),
        resolved => Some(std::sync::Arc::from(resolved)),
    };
    let Some(class) = class else {
        return Vec::new();
    };
    let Some((owner, ctor)) =
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, &class), "__construct")
    else {
        return Vec::new();
    };
    if matches!(owner.as_ref(), "Exception" | "Error") {
        let message = throwable_message_taint(&new.args, ctx, db, file);
        return if message.is_empty() {
            Vec::new()
        } else {
            vec![(mir_types::Name::from(THROWABLE_MESSAGE), message)]
        };
    }
    // Like a receiver's, an object's properties only demand summaries for source data.
    let object_args = || {
        new.args.iter().filter_map(|a| a.value()).any(|v| {
            matches!(
                unwrap_parens(v).kind,
                ExprKind::New(_) | ExprKind::Variable(_)
            ) && object_prop_taints(v, ctx, db, file)
                .iter()
                .any(|(_, taint)| !demanding_taint(*taint, ctx).is_empty())
        })
    };
    if (demanding_taint(args_taint(&new.args, ctx, db, file), ctx).is_empty() && !object_args())
        || !crate::db::taint_sources::method_stores_param(db, file, owner.as_ref(), "__construct")
    {
        return Vec::new();
    }
    let Some(summary) = crate::db::method_taint_summary(db, file, owner.as_ref(), "__construct")
    else {
        return Vec::new();
    };
    let arg_taint = |slot: usize| match summary.prop_label(slot) {
        Some(_) => Taint::NONE,
        None if summary.param_prop(slot).is_some() => summary
            .slot_args(slot, &ctor.params, &new.args, &[], ctx, db, file)
            .into_iter()
            .fold(Taint::NONE, |acc, e| {
                acc | demanding_taint(summary.slot_arg_taint(slot, e, ctx, db, file), ctx)
            }),
        None => summary
            .slot_args(slot, &ctor.params, &new.args, &[], ctx, db, file)
            .into_iter()
            .fold(Taint::NONE, |acc, e| {
                acc | demanding_taint(expr_taint(e, ctx, db, file), ctx)
            }),
    };
    // A response built with a JSON or plain-text content type, which it sends, doesn't render what it holds as HTML.
    let rendered_safe = if new
        .args
        .iter()
        .filter_map(|a| a.value())
        .any(literal_headers_non_html)
        && crate::db::taint_sources::class_sends_headers(db, file, &class)
    {
        Taint::HTML
    } else {
        Taint::NONE
    };
    let mut props: Vec<(mir_types::Name, Taint)> = summary
        .prop_writes
        .iter()
        .filter(|(key, _)| !key.as_str().starts_with('$'))
        .map(|(key, taint)| (*key, resolve_labels(*taint, arg_taint)))
        .map(|(key, taint)| (key, taint.without(rendered_safe)))
        .filter(|(_, taint)| !taint.is_empty())
        .collect();
    // A property storing an argument whole holds that object's properties too.
    for (key, taint) in summary.prop_writes.iter() {
        if key.as_str().starts_with('$') || !taint.concrete().is_empty() {
            continue;
        }
        let Some(slot) = (0..ctor.params.len().min(MAX_TRACKED_PARAMS))
            .find(|slot| taint.labels() == Taint::param(*slot))
        else {
            continue;
        };
        for arg in param_arg_exprs(&ctor.params, &new.args, slot) {
            props.extend(nested_prop_taints(key.as_str(), arg, ctx, db, file));
        }
    }
    props
}

/// A property a call writes: its taint, and its per-key taint when known.
pub type PropWrite = (mir_types::Name, Taint, Option<crate::flow_state::KeyTaint>);

/// Taint a call to one of the class's own methods leaves in each instance property of `$this`,
/// from what that method stores there.
pub fn own_call_prop_writes(
    target: &Expr,
    method: &Expr,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<PropWrite> {
    let class = match &unwrap_parens(target).kind {
        ExprKind::Variable(var) if &**var == "this" => ctx.self_fqcn.clone(),
        ExprKind::Name(_) => {
            let name = unwrap_parens(target).kind.name_bare().unwrap_or_default();
            match crate::util::php_ident_lowercase(name).as_str() {
                "self" | "static" => ctx.self_fqcn.clone(),
                "parent" => ctx.parent_fqcn.clone(),
                _ => None,
            }
        }
        _ => None,
    };
    let (Some(class), ExprKind::Identifier(name)) = (class, &method.kind) else {
        return Vec::new();
    };
    let lower = crate::util::php_ident_lowercase(name);
    let Some((owner, callee)) =
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, &class), &lower)
    else {
        return Vec::new();
    };
    let stores_args = !args_taint(args, ctx, db, file).is_empty()
        && crate::db::taint_sources::method_stores_param(db, file, owner.as_ref(), &lower);
    if !stores_args
        && !crate::db::taint_sources::method_stores_source(db, file, owner.as_ref(), &lower)
    {
        return Vec::new();
    }
    let Some(summary) = crate::db::method_taint_summary(db, file, owner.as_ref(), &lower) else {
        return Vec::new();
    };
    let this = Expr {
        kind: ExprKind::Variable("this".into()),
        span: method.span,
    };
    let slot_taint =
        |slot: usize| summary.slot_taint(slot, Some(&this), &callee.params, args, ctx, db, file);
    summary
        .prop_writes
        .iter()
        .filter(|(key, _)| !key.as_str().starts_with('$'))
        .map(|(key, taint)| {
            let keys = resolved_prop_keys(
                &summary,
                *key,
                &callee.params,
                args,
                &slot_taint,
                ctx,
                db,
                file,
            );
            (*key, resolve_labels(*taint, slot_taint), keys)
        })
        .filter(|(_, taint, _)| !taint.is_empty())
        .collect()
}

/// Per-key taint a call leaves in property `prop`, from the keys the callee records there; an
/// argument stored whole keeps its own keys.
#[allow(clippy::too_many_arguments)]
fn resolved_prop_keys(
    summary: &TaintSummary,
    prop: mir_types::Name,
    params: &[mir_codebase::DeclaredParam],
    args: &[php_ast::owned::Arg],
    slot_taint: &dyn Fn(usize) -> Taint,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<crate::flow_state::KeyTaint> {
    let keys = summary.prop_write_keys(prop)?;
    let resolve = |taint: Taint| resolve_labels(taint, slot_taint);
    let spread: Vec<usize> = (0..MAX_TRACKED_PARAMS)
        .filter(|slot| keys.spread.intersects(Taint::param(*slot)))
        .collect();
    let mut out = match spread.as_slice() {
        [] => crate::flow_state::KeyTaint {
            rest: resolve(keys.rest),
            ..Default::default()
        },
        [slot] if summary.prop_label(*slot).is_none() && summary.slot_params(*slot) == [*slot] => {
            let [arg] = summary.slot_args(*slot, params, args, &[], ctx, db, file)[..] else {
                return None;
            };
            let mut held = crate::expr::assignment::returned_key_taints(arg, ctx, db, file)?;
            held.rest |= resolve(keys.rest.without_label(*slot));
            held
        }
        _ => return None,
    };
    for (key, taint) in &keys.keys {
        out.set(*key, resolve(*taint));
    }
    Some(out)
}

/// Taint a call to `method` on `class` leaves in each static property, with the classes whose
/// reads should see it, from what the method stores there.
#[allow(clippy::too_many_arguments)]
pub fn static_call_prop_writes(
    class: &str,
    method: &Expr,
    args: &[php_ast::owned::Arg],
    receiver: Option<&Expr>,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(Vec<std::sync::Arc<str>>, mir_types::Name, Taint)> {
    let ExprKind::Identifier(name) = &method.kind else {
        return Vec::new();
    };
    if demanding_taint(args_taint(args, ctx, db, file), ctx).is_empty() {
        return Vec::new();
    }
    let lower = crate::util::php_ident_lowercase(name);
    let Some((owner, callee)) =
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, class), &lower)
    else {
        return Vec::new();
    };
    if !crate::db::taint_sources::method_stores_param(db, file, owner.as_ref(), &lower) {
        return Vec::new();
    }
    let Some(summary) = crate::db::method_taint_summary(db, file, owner.as_ref(), &lower) else {
        return Vec::new();
    };
    let mut classes = vec![std::sync::Arc::<str>::from(class)];
    if owner.as_ref() != class {
        classes.push(std::sync::Arc::from(owner.as_ref()));
    }
    summary
        .prop_writes
        .iter()
        .filter_map(|(key, taint)| {
            let prop = key.as_str().strip_prefix('$')?;
            let stored = resolve_labels(*taint, |slot| {
                summary.slot_taint(slot, receiver, &callee.params, args, ctx, db, file)
            });
            (!stored.is_empty()).then(|| (classes.clone(), mir_types::Name::from(prop), stored))
        })
        .collect()
}

/// Taint a call to `method` on the object `$var` holds leaves in each of its instance properties,
/// from what that method stores there.
pub fn receiver_call_prop_writes(
    var: &str,
    method: &Expr,
    args: &[php_ast::owned::Arg],
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<PropWrite> {
    let ExprKind::Identifier(name) = &method.kind else {
        return Vec::new();
    };
    let var_name = mir_types::Name::from(var.trim_start_matches('$'));
    let holds_prop_taint = ctx
        .tainted_props
        .keys()
        .any(|(object, _)| *object == var_name);
    if !holds_prop_taint && args_taint(args, ctx, db, file).concrete().is_empty() {
        return Vec::new();
    }
    let ty = ctx.get_var(var);
    let [mir_types::Atomic::TNamedObject { fqcn: class, .. }] = ty.types.as_slice() else {
        return Vec::new();
    };
    let lower = crate::util::php_ident_lowercase(name);
    let Some((owner, callee)) =
        crate::db::find_method_in_chain(db, crate::db::Fqcn::from_str(db, class), &lower)
    else {
        return Vec::new();
    };
    if !crate::db::taint_sources::method_stores_param(db, file, owner.as_ref(), &lower) {
        return Vec::new();
    }
    let Some(summary) = crate::db::method_taint_summary(db, file, owner.as_ref(), &lower) else {
        return Vec::new();
    };
    let receiver = Expr {
        kind: ExprKind::Variable(var.into()),
        span: method.span,
    };
    let slot_taint = |slot: usize| {
        summary.slot_taint(slot, Some(&receiver), &callee.params, args, ctx, db, file)
    };
    summary
        .prop_writes
        .iter()
        .filter(|(key, _)| !key.as_str().starts_with('$'))
        .map(|(key, taint)| {
            let keys = resolved_prop_keys(
                &summary,
                *key,
                &callee.params,
                args,
                &slot_taint,
                ctx,
                db,
                file,
            );
            (*key, resolve_labels(*taint, slot_taint), keys)
        })
        .collect()
}

/// Narrows each variable whose taint is split by class to the classes its type still admits.
pub fn restrict_class_taints(ctx: &mut FlowState, db: &dyn crate::db::MirDatabase) {
    if ctx.class_taints.is_empty() {
        return;
    }
    let names: Vec<mir_types::Name> = ctx.class_taints.keys().copied().collect();
    for name in names {
        let Some(split) = ctx.class_taints(name.as_str()) else {
            continue;
        };
        let ty = ctx.get_var(name.as_str());
        // An array's split is of its elements, which its own type doesn't narrow.
        if ty.types.iter().any(mir_types::Atomic::is_array) {
            continue;
        }
        let kept: Vec<_> = split
            .iter()
            .filter(|(class, _)| admits_class(&ty, class.as_deref(), db))
            .cloned()
            .collect();
        if kept.len() != split.len() {
            ctx.set_class_taints(name.as_str(), kept.into());
        }
    }
}

/// Whether a value of type `ty` may be an object of `class` (`None`: a non-object).
fn admits_class(
    ty: &mir_types::Type,
    class: Option<&str>,
    db: &dyn crate::db::MirDatabase,
) -> bool {
    use mir_types::Atomic;
    match class {
        Some("*") => true,
        None => ty.types.is_empty() || ty.types.iter().any(|a| !a.is_object()),
        Some(class) => {
            ty.types.is_empty()
                || ty.types.iter().any(|atom| match atom {
                    Atomic::TNamedObject { fqcn, .. } => {
                        fqcn.eq_ignore_ascii_case(class)
                            || crate::db::extends_or_implements(db, fqcn, class)
                            || crate::db::extends_or_implements(db, class, fqcn)
                    }
                    other => !other.is_definitely_non_object(),
                })
        }
    }
}
