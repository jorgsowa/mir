use super::*;
use crate::ast_ext::FunctionRefExt as _;
use crate::ast_ext::NameResolveExt as _;

pub(super) const MAX_TRAIL_STEPS: usize = 6;

pub(super) fn trail_step(expr: &Expr, source: &str) -> crate::flow_state::TrailStep {
    crate::flow_state::TrailStep {
        label: std::sync::Arc::from(span_text(expr.span, source)),
        span: expr.span,
        callee: None,
        writes: None,
    }
}

/// The source text at `span` on one line, cut to 60 characters.
pub(super) fn span_text(span: php_ast::Span, source: &str) -> String {
    let text = source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    match text.char_indices().nth(60) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

/// The [`FlowState::taint_trails`] entry of a static property; no variable can have this name.
pub fn static_prop_trail_name(fqcn: &str, prop: &str) -> mir_types::Name {
    mir_types::Name::new(&format!("{fqcn}::${prop}"))
}

/// How `kinds` of source data reach `expr`, source first; empty when it carries none.
pub fn taint_trail(
    expr: &Expr,
    kinds: Taint,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
    source: &str,
) -> Vec<crate::flow_state::TrailStep> {
    if !expr_taint(expr, ctx, db, file).concrete().intersects(kinds) {
        return Vec::new();
    }
    let child = |e: &Expr| taint_trail(e, kinds, ctx, db, file, source);
    let first =
        |exprs: &mut dyn Iterator<Item = &Expr>| exprs.map(child).find(|trail| !trail.is_empty());
    let nested = match &expr.kind {
        ExprKind::Variable(name) => {
            let sym = mir_types::Name::from(name.trim_start_matches('$'));
            ctx.taint_trails.get(&sym).map(|trail| trail.to_vec())
        }
        ExprKind::Parenthesized(inner)
        | ExprKind::ErrorSuppress(inner)
        | ExprKind::Cast(_, inner)
        | ExprKind::Print(inner) => Some(child(inner)),
        ExprKind::Assign(a) => Some(child(&a.value)),
        ExprKind::StaticPropertyAccess(spa) => crate::expr::assignment::resolve_static_prop_target(
            spa, ctx, db, file,
        )
        .and_then(|(fqcn, prop)| {
            let trail = ctx
                .taint_trails
                .get(&static_prop_trail_name(&fqcn, &prop))?;
            let mut trail = trail.to_vec();
            trail.push(trail_step(expr, source));
            Some(trail)
        }),
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            match &unwrap_parens(&pa.object).kind {
                ExprKind::Variable(name) => ctx
                    .taint_trails
                    .get(&mir_types::Name::from(name.trim_start_matches('$')))
                    .map(|trail| {
                        let mut trail = trail.to_vec();
                        trail.push(trail_step(expr, source));
                        trail
                    }),
                _ => None,
            }
        }
        ExprKind::ArrayAccess(aa) => match &aa.array.kind {
            ExprKind::Variable(name) if is_superglobal(name) => None,
            _ => Some(child(&aa.array)),
        },
        ExprKind::Binary(op) => first(&mut [&op.left, &op.right].into_iter()),
        ExprKind::NullCoalesce(nc) => first(&mut [&nc.left, &nc.right].into_iter()),
        ExprKind::Ternary(t) => {
            first(&mut [t.then_expr.as_ref().unwrap_or(&t.condition), &t.else_expr].into_iter())
        }
        ExprKind::InterpolatedString(_) | ExprKind::Heredoc(_) | ExprKind::ShellExec(_) => first(
            &mut crate::ast_ext::StringPartsExt::string_parts(&expr.kind)
                .iter()
                .filter_map(|p| match p {
                    StringPart::Expr(e) => Some(e),
                    StringPart::Literal(_) => None,
                    _ => None,
                }),
        ),
        ExprKind::Array(elements) => first(
            &mut elements
                .iter()
                .flat_map(|el| el.key.iter().chain(std::iter::once(el.value()))),
        ),
        ExprKind::FunctionCall(fc) => {
            first(&mut fc.args.iter().filter_map(|a| a.value())).map(|mut trail| {
                trail.push(trail_step(expr, source));
                trail
            })
        }
        _ => None,
    };
    match nested.filter(|trail| !trail.is_empty()) {
        Some(trail) => trail,
        None => {
            let (callee, writes) = match property_writer(expr, ctx, db, file) {
                Some((callee, key)) => (Some(callee), Some(key)),
                None => (source_reading_callee(expr, ctx, db, file), None),
            };
            vec![crate::flow_state::TrailStep {
                callee,
                writes,
                ..trail_step(expr, source)
            }]
        }
    }
}

/// How `kinds` of source data reach the properties of the object `expr` evaluates to, source first.
pub fn object_trail(
    expr: &Expr,
    kinds: Taint,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
    source: &str,
) -> Vec<crate::flow_state::TrailStep> {
    let args: &[php_ast::owned::Arg] = match &unwrap_parens(expr).kind {
        ExprKind::Variable(name) => {
            let sym = mir_types::Name::from(name.trim_start_matches('$'));
            return ctx
                .taint_trails
                .get(&sym)
                .map(|trail| trail.to_vec())
                .unwrap_or_default();
        }
        ExprKind::New(new) => &new.args,
        ExprKind::FunctionCall(fc) => &fc.args,
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => &mc.args,
        ExprKind::StaticMethodCall(smc) => &smc.args,
        _ => return taint_trail(expr, kinds, ctx, db, file, source),
    };
    let mut trail = args
        .iter()
        .filter_map(|a| a.value())
        .map(|arg| taint_trail(arg, kinds, ctx, db, file, source))
        .find(|trail| !trail.is_empty())
        .unwrap_or_default();
    let callee = if trail.is_empty() {
        source_reading_callee(expr, ctx, db, file)
    } else {
        None
    };
    trail.push(crate::flow_state::TrailStep {
        callee,
        ..trail_step(expr, source)
    });
    if trail.len() > MAX_TRAIL_STEPS {
        trail.drain(1..trail.len() - (MAX_TRAIL_STEPS - 1));
    }
    trail
}

/// A method that writes source data to the property `expr` reads, with the property's key.
fn property_writer(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<(CalleeRef, mir_types::Name)> {
    let (classes, key) = match &expr.kind {
        ExprKind::PropertyAccess(pa) | ExprKind::NullsafePropertyAccess(pa) => {
            let prop = crate::expr::helpers::extract_string_from_expr(&pa.property)?;
            (
                super::propagation::receiver_classes(&pa.object, ctx, db, file),
                crate::db::taint_sources::prop_key(&prop, false),
            )
        }
        ExprKind::StaticPropertyAccess(spa) => {
            let (fqcn, prop) =
                crate::expr::assignment::resolve_static_prop_target(spa, ctx, db, file)?;
            (vec![fqcn], crate::db::taint_sources::prop_key(&prop, true))
        }
        _ => return None,
    };
    stored_prop_writer(&classes, key, db, file)
}

/// `receiver->prop` as a step naming the method that stored source data in it.
fn stored_prop_step(
    receiver: &Expr,
    prop: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
    source: &str,
) -> Option<crate::flow_state::TrailStep> {
    let classes = super::propagation::receiver_classes(receiver, ctx, db, file);
    let (callee, key) = stored_prop_writer(&classes, prop, db, file)?;
    Some(crate::flow_state::TrailStep {
        label: std::sync::Arc::from(format!("{}->{prop}", span_text(receiver.span, source))),
        span: receiver.span,
        callee: Some(callee),
        writes: Some(key),
    })
}

fn stored_prop_writer(
    classes: &[std::sync::Arc<str>],
    key: mir_types::Name,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<(CalleeRef, mir_types::Name)> {
    classes.iter().find_map(|class| {
        crate::db::taint_sources::class_property_writers(db, file, class, key)
            .into_iter()
            .find_map(|(owner, method)| {
                let callee = CalleeRef::Method(
                    std::sync::Arc::from(owner.as_str()),
                    std::sync::Arc::from(method.as_str()),
                );
                callee.summary(db, file)?.prop_source_via(key)?;
                Some((callee, key))
            })
    })
}

/// The program's own function or method a call runs, when its summary returns source data.
fn source_reading_callee(
    call: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<CalleeRef> {
    let reads_source = |callee: CalleeRef| {
        callee
            .summary(db, file)
            .is_some_and(|s| s.source_via.is_some())
            .then_some(callee)
    };
    let method_via = |class: &str, method: &str| {
        let lower = crate::util::php_ident_lowercase(method);
        let class = crate::db::Fqcn::from_str(db, class);
        let (owner, _) = crate::db::find_method_respecting_precedence(db, class, &lower)?;
        let implementations =
            crate::db::taint_sources::method_implementations(db, class.name(db).as_str(), &lower);
        std::iter::once(owner.to_string())
            .chain(implementations.iter().map(|i| i.to_string()))
            .find_map(|owner| {
                reads_source(CalleeRef::Method(
                    std::sync::Arc::from(owner),
                    std::sync::Arc::from(lower.as_str()),
                ))
            })
    };
    match &call.kind {
        ExprKind::FunctionCall(fc) => {
            let name = fc.name.kind.function_ref(db, file)?;
            let (_, func) = name.find(db, file)?;
            reads_source(CalleeRef::Function(func.fqn.clone()))
        }
        ExprKind::MethodCall(mc) | ExprKind::NullsafeMethodCall(mc) => {
            let ExprKind::Identifier(method) = &mc.method.kind else {
                return None;
            };
            let receiver =
                crate::expr::assignment::resolve_chained_receiver_type(&mc.object, ctx, db, file)?;
            receiver.types.iter().find_map(|atom| match atom {
                mir_types::Atomic::TNamedObject { fqcn, .. } => method_via(fqcn, method),
                _ => None,
            })
        }
        ExprKind::StaticMethodCall(smc) => {
            let (Some(resolved), ExprKind::Identifier(method)) =
                (smc.class.kind.resolve_name_ref(db, file), &smc.method.kind)
            else {
                return None;
            };
            let class = match resolved.as_str() {
                "self" | "static" => ctx.self_fqcn.clone().or_else(|| ctx.static_fqcn.clone())?,
                "parent" => ctx.parent_fqcn.clone()?,
                s => std::sync::Arc::from(s),
            };
            method_via(&class, method)
        }
        _ => None,
    }
}

/// `trail` extended by the variable `target` now holding its data.
pub fn extend_trail(
    mut trail: Vec<crate::flow_state::TrailStep>,
    target: &Expr,
    source: &str,
) -> std::sync::Arc<[crate::flow_state::TrailStep]> {
    trail.push(trail_step(target, source));
    if trail.len() > MAX_TRAIL_STEPS {
        trail.drain(1..trail.len() - (MAX_TRAIL_STEPS - 1));
    }
    std::sync::Arc::from(trail)
}

/// How `callee` reads the source data it returns, through the callees it starts at, source first.
fn source_chain(callee: &CalleeRef, db: &dyn crate::db::MirDatabase, file: &str) -> Option<String> {
    const MAX_DEPTH: usize = 5;
    let mut paths = Vec::new();
    let mut seen = Vec::new();
    let mut next = Some(callee.clone());
    while let Some(callee) = next
        .take()
        .filter(|c| !seen.contains(c) && paths.len() < MAX_DEPTH)
    {
        let via = callee.summary(db, file)?.source_via?;
        paths.push(via.path);
        seen.push(callee);
        next = via.from;
    }
    (!paths.is_empty()).then(|| {
        paths
            .iter()
            .rev()
            .map(|p| p.as_ref())
            .collect::<Vec<_>>()
            .join(" → ")
    })
}

/// How `callee` writes source data to property `key`, and where.
fn prop_source_chain(
    callee: &CalleeRef,
    key: mir_types::Name,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<String> {
    let via = callee.summary(db, file)?.prop_source_via(key)?.clone();
    let path = match via
        .from
        .as_ref()
        .and_then(|from| source_chain(from, db, file))
    {
        Some(inner) => format!("{inner} → {}", via.path),
        None => via.path.to_string(),
    };
    let CalleeRef::Method(class, method) = callee else {
        return Some(path);
    };
    let name = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, class),
        method,
    )
    .map_or_else(|| method.to_string(), |(_, def)| def.name.to_string());
    Some(format!("{path} in {class}::{name}()"))
}

impl crate::expr::ExpressionAnalyzer<'_> {
    /// How `kinds` of source data reach `value`, as issue trace steps.
    pub fn taint_trace(
        &self,
        value: &Expr,
        kinds: Taint,
        ctx: &FlowState,
    ) -> Option<Box<[mir_issues::TaintStep]>> {
        let trail = taint_trail(value, kinds, ctx, self.db, &self.file, self.source);
        self.trace_steps(&trail)
    }

    fn trace_steps(
        &self,
        trail: &[crate::flow_state::TrailStep],
    ) -> Option<Box<[mir_issues::TaintStep]>> {
        (!trail.is_empty()).then(|| {
            trail
                .iter()
                .flat_map(|step| {
                    let inside = step.callee.as_ref().and_then(|callee| {
                        let label = match step.writes {
                            Some(key) => prop_source_chain(callee, key, self.db, &self.file)?,
                            None => source_chain(callee, self.db, &self.file)?,
                        };
                        Some(mir_issues::TaintStep {
                            label,
                            location: self.span_location(step.span),
                        })
                    });
                    inside
                        .into_iter()
                        .chain(std::iter::once(mir_issues::TaintStep {
                            label: step.label.to_string(),
                            location: self.span_location(step.span),
                        }))
                })
                .collect()
        })
    }

    /// Emit a taint issue, with how `value`'s data got there.
    pub fn emit_taint(
        &mut self,
        kind: mir_issues::IssueKind,
        span: php_ast::Span,
        value: &Expr,
        kinds: Taint,
        ctx: &FlowState,
    ) {
        self.emit_taint_via(kind, span, value, kinds, ctx, None);
    }

    /// [`Self::emit_taint`] for a sink inside the callee, which `via` describes.
    pub fn emit_taint_via(
        &mut self,
        kind: mir_issues::IssueKind,
        span: php_ast::Span,
        value: &Expr,
        kinds: Taint,
        ctx: &FlowState,
        via: Option<&str>,
    ) {
        let trace = self.taint_trace(value, kinds, ctx);
        self.emit_traced(kind, span, trace, via);
    }

    /// Emit a taint issue for data the property `prop` of the object `receiver` holds reaching
    /// a sink inside the method called on it, which `via` describes.
    #[allow(clippy::too_many_arguments)]
    pub fn emit_receiver_taint_via(
        &mut self,
        kind: mir_issues::IssueKind,
        span: php_ast::Span,
        receiver: &Expr,
        prop: mir_types::Name,
        kinds: Taint,
        ctx: &FlowState,
        via: Option<&str>,
    ) {
        let mut trail = object_trail(receiver, kinds, ctx, self.db, &self.file, self.source);
        if trail.is_empty() {
            trail.extend(stored_prop_step(
                receiver,
                prop,
                ctx,
                self.db,
                &self.file,
                self.source,
            ));
        }
        let trace = self.trace_steps(&trail);
        self.emit_traced(kind, span, trace, via);
    }

    fn emit_traced(
        &mut self,
        kind: mir_issues::IssueKind,
        span: php_ast::Span,
        trace: Option<Box<[mir_issues::TaintStep]>>,
        via: Option<&str>,
    ) {
        let mut issue = self.build_issue(kind, mir_issues::Severity::Error, span);
        issue.taint_trace = trace;
        if let Some(via) = via {
            let mut steps = issue.taint_trace.as_deref().unwrap_or_default().to_vec();
            steps.push(mir_issues::TaintStep {
                label: format!("reaches {via}"),
                location: self.span_location(span),
            });
            issue.taint_trace = Some(steps.into_boxed_slice());
        }
        self.issues.add(issue);
    }
}
