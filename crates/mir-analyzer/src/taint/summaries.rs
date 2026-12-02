use super::*;
use crate::ast_ext::ArgExt as _;

/// What a label slot past the parameters stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotLabel {
    Prop(mir_types::Name),
    /// The parameter's own value, once proven an object.
    Guard(usize),
    /// The key names of the parameter's array.
    Keys(usize),
    /// The value under a literal key of the parameter's array.
    Element(usize, mir_types::Name),
    /// A property of the parameter's object.
    ParamProp(usize, mir_types::Name),
}

/// A parameter whose value reaches a sink inside the callee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSink {
    pub param: usize,
    pub kinds: Taint,
    pub issue: mir_issues::IssueKind,
    /// The sink inside the callee, as source text and the function it's in (no position).
    pub via: Option<std::sync::Arc<str>>,
    /// The sink's span while the body is analyzed; [`finish_summary`] turns it into `via`.
    pub(super) at: Option<php_ast::Span>,
}

/// A closure a summary hands out, by the sinks its parameters reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldClosure {
    pub params: Vec<(mir_types::Name, bool)>,
    pub sinks: Vec<ParamSink>,
}

impl HeldClosure {
    /// What `closure` does with its own parameters; `None` when none reaches a sink.
    pub fn of(closure: &crate::flow_state::ClosureSummary) -> Option<HeldClosure> {
        let sinks: Vec<ParamSink> = closure
            .summary
            .param_sinks
            .iter()
            .filter(|sink| sink.param < closure.params.len())
            .cloned()
            .collect();
        (!sinks.is_empty()).then(|| HeldClosure {
            params: closure.params.clone(),
            sinks,
        })
    }

    pub fn to_closure(&self) -> std::sync::Arc<crate::flow_state::ClosureSummary> {
        std::sync::Arc::new(crate::flow_state::ClosureSummary {
            params: self.params.clone(),
            summary: TaintSummary {
                param_sinks: self.sinks.clone(),
                ..TaintSummary::default()
            },
            captures: Vec::new(),
        })
    }

    pub(super) fn absorb(&mut self, other: HeldClosure) {
        for sink in other.sinks {
            match self
                .sinks
                .iter_mut()
                .find(|s| s.param == sink.param && s.issue == sink.issue)
            {
                Some(existing) => existing.kinds |= sink.kinds,
                None => self.sinks.push(sink),
            }
        }
        if self.params.len() < other.params.len() {
            self.params = other.params;
        }
    }
}

/// A parameter the body calls as a function, with the taint of each positional argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamCall {
    pub param: usize,
    pub args: Vec<Taint>,
}

/// A function or method of the program's own, as a summary names another.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CalleeRef {
    Function(std::sync::Arc<str>),
    Method(std::sync::Arc<str>, std::sync::Arc<str>),
}

impl CalleeRef {
    pub fn summary(&self, db: &dyn crate::db::MirDatabase, file: &str) -> Option<TaintSummary> {
        match self {
            CalleeRef::Function(fqn) => crate::db::function_taint_summary(db, file, fqn),
            CalleeRef::Method(class, method) => {
                crate::db::method_taint_summary(db, file, class, method)
            }
        }
    }
}

/// How a body's source data reaches its return value: its own steps as source text (no
/// positions), and the callee they start at when that call reads the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceVia {
    pub path: std::sync::Arc<str>,
    pub from: Option<CalleeRef>,
}

fn source_via_of(trail: &[crate::flow_state::TrailStep]) -> Option<SourceVia> {
    let first = trail.first()?;
    let labels: Vec<&str> = trail.iter().map(|step| step.label.as_ref()).collect();
    Some(SourceVia {
        path: std::sync::Arc::from(labels.join(" → ")),
        // A property's writer would be followed as if it returned the data.
        from: first.callee.clone().filter(|_| first.writes.is_none()),
    })
}

/// Taint of the key names of the array a body returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReturnKeys {
    /// No `return` of a value seen.
    #[default]
    Unseen,
    /// The key names carry exactly this taint; its labels stand for the call's arguments.
    Exact(Taint),
    /// The key names may carry anything the returned value does.
    Unknown,
}

impl ReturnKeys {
    fn of(keys: Option<Taint>) -> ReturnKeys {
        match keys {
            Some(taint) => ReturnKeys::Exact(taint),
            None => ReturnKeys::Unknown,
        }
    }

    /// The key names' taint when they are known exactly, else none.
    fn exact(self) -> Taint {
        match self {
            ReturnKeys::Exact(taint) => taint,
            _ => Taint::NONE,
        }
    }

    fn map(self, f: impl Fn(Taint) -> Taint) -> ReturnKeys {
        match self {
            ReturnKeys::Exact(taint) => ReturnKeys::Exact(f(taint)),
            other => other,
        }
    }

    pub(super) fn combine(self, other: ReturnKeys) -> ReturnKeys {
        match (self, other) {
            (ReturnKeys::Unseen, x) | (x, ReturnKeys::Unseen) => x,
            (ReturnKeys::Exact(a), ReturnKeys::Exact(b)) => ReturnKeys::Exact(a | b),
            _ => ReturnKeys::Unknown,
        }
    }
}

/// Taint of each element of the array a body returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ReturnElements {
    /// No `return` of a value seen.
    #[default]
    Unseen,
    Known(Box<crate::flow_state::KeyTaint>),
    /// Some `return` gives an array whose elements aren't tracked apart.
    Unknown,
}

impl ReturnElements {
    fn map(&mut self, f: impl Fn(Taint) -> Taint) {
        if let ReturnElements::Known(keys) = self {
            keys.rest = f(keys.rest);
            for (_, taint) in &mut keys.keys {
                *taint = f(*taint);
            }
            keys.spread = f(keys.spread).label_slots();
        }
    }
}

/// What each key a body writes into a by-ref array parameter holds.
pub type WrittenKeys = Vec<(mir_types::Name, Taint)>;

/// A by-ref array parameter that holds its argument on exit, but for the `keys` written, each
/// holding what is listed, and `added`, which every other key may hold as well.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutKeys {
    pub keys: WrittenKeys,
    pub added: Taint,
}

impl OutKeys {
    fn taints_mut(&mut self) -> impl Iterator<Item = &mut Taint> {
        self.keys
            .iter_mut()
            .map(|(_, t)| t)
            .chain(std::iter::once(&mut self.added))
    }

    fn taints(&self) -> impl Iterator<Item = &Taint> {
        self.keys
            .iter()
            .map(|(_, t)| t)
            .chain(std::iter::once(&self.added))
    }
}

/// How a function or method moves taint, seen from its call sites.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaintSummary {
    /// Taint of the return value: the source slot is taint the body reads
    /// itself, each parameter slot the kinds of that argument that flow out.
    pub returns: Taint,
    pub return_keys: ReturnKeys,
    /// Key names of the arrays the returned array's elements hold.
    pub return_element_keys: ReturnKeys,
    pub return_elements: ReturnElements,
    pub param_sinks: Vec<ParamSink>,
    pub param_calls: Vec<ParamCall>,
    /// A closure some `return` gives back.
    pub return_closure: Option<HeldClosure>,
    /// Closures the body leaves in `$this`'s properties.
    pub prop_closures: Vec<(mir_types::Name, HeldClosure)>,
    /// Source taint written to globals and static properties, keyed like
    /// [`crate::db::taint_sources::global_write_key`].
    pub global_writes: Vec<(mir_types::Name, Taint)>,
    /// Variables a `global` statement bound, while the body is analyzed.
    pub(super) declared_globals: Vec<mir_types::Name>,
    /// Taint of the messages of exceptions the body throws and doesn't catch.
    pub throws: Taint,
    /// How source data the body reads reaches its return value.
    pub source_via: Option<SourceVia>,
    /// How source data the body reads reaches each property key it writes.
    pub prop_source_via: Vec<(mir_types::Name, SourceVia)>,
    /// Taint written to the class's own properties, keyed like
    /// [`crate::db::taint_sources::prop_key`].
    pub prop_writes: Vec<(mir_types::Name, Taint)>,
    /// `(prop, keys)`: per-key taint of the array an overwritten property holds when the body exits,
    /// `None` once some exit holds it whole.
    pub prop_write_keys: Vec<(mir_types::Name, Option<crate::flow_state::KeyTaint>)>,
    /// Taint the returned object holds in each instance property.
    pub return_props: Vec<(mir_types::Name, Taint)>,
    /// Some `return` gives `$this`, so the call's result holds the receiver's properties.
    pub returns_receiver: bool,
    /// Label slots past the parameters that stand for `$this`'s properties.
    pub prop_labels: Vec<(usize, mir_types::Name)>,
    /// `(slot, param)`: label slots past the parameters, each standing for a
    /// parameter's own value once the body proved it an object.
    pub object_guards: Vec<(usize, usize)>,
    /// `(slot, param)`: label slots past the parameters, each standing for the
    /// key names of a parameter's array, read by iterating it.
    pub key_labels: Vec<(usize, usize)>,
    /// `(slot, param, key)`: label slots past the parameters, each standing for the value
    /// under a literal key of a parameter's array.
    pub element_labels: Vec<(usize, usize, mir_types::Name)>,
    /// `(slot, param, prop)`: label slots past the parameters, each standing for a property of a
    /// parameter's object.
    pub param_prop_labels: Vec<(usize, usize, mir_types::Name)>,
    /// `(param, taint)`: what a by-ref parameter holds when the body exits.
    pub out_params: Vec<(usize, Taint)>,
    /// `(param, keys)`: a by-ref array parameter that holds its argument on every exit but for
    /// the listed keys, with what each holds; `None` once some exit holds anything else.
    pub out_param_keys: Vec<(usize, Option<OutKeys>)>,
    /// Label slots the return value carries only as (part of) the argument
    /// itself; see [`param_parts`].
    pub return_parts: Taint,
    /// Label slots some `return` carries otherwise, while the body is analyzed.
    pub(super) returned_computed: Taint,
    /// `(param, taint)`: source taint returned only when that parameter's argument is null or omitted.
    pub source_if_null: Vec<(usize, Taint)>,
    /// Source taint some `return` carries whatever the arguments, while the body is analyzed.
    pub(super) returned_source: Taint,
    /// `(param, write, taint)`: writes of source taint to a parameter that was still its null
    /// argument, while the body is analyzed.
    pub(super) null_defaults: Vec<(mir_types::Name, crate::flow_state::WriteLoc, usize, Taint)>,
    /// `(param, value, labels)`: label taint returned only when that parameter's argument is that bool.
    pub returns_if_flag: Vec<(usize, bool, Taint)>,
    /// Label taint some `return` carries whatever the flags, while the body is analyzed.
    pub(super) returned_unflagged: Taint,
    /// Taint of the values a generator body yields; a generator's result stands for them.
    pub(super) yields: Taint,
    /// Key names of the values a generator body yields.
    pub(super) yield_keys: ReturnKeys,
    /// Properties of `$this` set by a plain assignment while the body is analyzed:
    /// their `prop_writes` entry is what they hold when the body exits or calls a method.
    pub(super) overwritten_props: Vec<mir_types::Name>,
}

impl TaintSummary {
    pub fn is_empty(&self) -> bool {
        self.returns.is_empty()
            && self.throws.is_empty()
            && self.param_sinks.is_empty()
            && self.param_calls.is_empty()
            && self.return_closure.is_none()
            && self.prop_closures.is_empty()
            && self.global_writes.is_empty()
            && self.prop_writes.is_empty()
            && self.return_props.is_empty()
            && !self.returns_receiver
            && self.out_params.is_empty()
    }

    /// Record what the by-ref parameters hold at a point where the body exits.
    pub fn record_out_params(&mut self, ctx: &FlowState) {
        for (slot, name) in ctx.byref_out_slots.iter() {
            self.record_out_param_keys(*slot, name.as_str(), ctx);
            let held = ctx.var_taint(name.as_str());
            if held.is_empty() {
                continue;
            }
            match self.out_params.iter_mut().find(|(p, _)| p == slot) {
                Some((_, existing)) => *existing |= held,
                None => self.out_params.push((*slot, held)),
            }
        }
    }

    fn record_out_param_keys(&mut self, slot: usize, name: &str, ctx: &FlowState) {
        let own = Taint::param(slot);
        let keys = match ctx.key_taints(name) {
            _ if !ctx.param_parts(name).intersects(own) => None,
            Some(keys) if own.difference(keys.rest).is_empty() => Some(OutKeys {
                keys: keys.keys.clone(),
                added: keys.rest.difference(own),
            }),
            Some(_) => None,
            None => (ctx.var_taint(name) == own).then(OutKeys::default),
        };
        let held = |key: mir_types::Name| ctx.key_taint(name, key);
        match self.out_param_keys.iter_mut().find(|(p, _)| *p == slot) {
            None => self.out_param_keys.push((slot, keys)),
            Some((_, recorded)) => {
                *recorded = match (recorded.take(), keys) {
                    (Some(mut old), Some(new)) => {
                        // A key the other exit leaves alone holds the argument's own element there.
                        for (key, taint) in &mut old.keys {
                            *taint |= new
                                .keys
                                .iter()
                                .find(|(k, _)| k == key)
                                .map_or_else(|| held(*key), |(_, t)| *t);
                        }
                        for (key, taint) in new.keys {
                            if !old.keys.iter().any(|(k, _)| *k == key) {
                                let own_element = ctx
                                    .element_label_slot(slot, key)
                                    .map_or(own, |element| Taint::label(element, Taint::ALL));
                                old.keys.push((key, taint | own_element | old.added));
                            }
                        }
                        old.added |= new.added;
                        Some(old)
                    }
                    _ => None,
                };
            }
        }
    }

    /// What by-ref parameter `param` holds on exit under each key it writes, when it otherwise
    /// still holds its argument.
    pub fn out_param_keys(&self, param: usize) -> Option<&OutKeys> {
        self.out_param_keys
            .iter()
            .find(|(p, _)| *p == param)
            .and_then(|(_, keys)| keys.as_ref())
    }

    /// Taint by-ref parameter `param` holds on exit.
    pub fn out_param(&self, param: usize) -> Taint {
        self.out_params
            .iter()
            .filter(|(p, _)| *p == param)
            .fold(Taint::NONE, |acc, (_, t)| acc | *t)
    }

    /// Record the per-key taint of a `return`ed array, `None` when it isn't tracked per key.
    pub fn record_return_elements(&mut self, elements: Option<crate::flow_state::KeyTaint>) {
        self.return_elements = match (std::mem::take(&mut self.return_elements), elements) {
            (ReturnElements::Unseen, Some(new)) => ReturnElements::Known(Box::new(new)),
            (ReturnElements::Known(old), Some(new)) => {
                ReturnElements::Known(Box::new(old.union(&new)))
            }
            _ => ReturnElements::Unknown,
        };
    }

    /// Record a `return` of a value with `taint`, `parts` of whose label slots
    /// are (part of) an argument itself.
    pub fn record_return(&mut self, taint: Taint, parts: Taint) {
        self.returned_unflagged |= taint;
        self.returned_source |= taint.concrete();
        self.returns |= taint;
        self.return_parts |= parts;
        self.returned_computed |= taint.label_slots().difference(parts);
    }

    /// Record a `return` like [`Self::record_return`], whose `if_null` source taint comes
    /// back only when parameter `param`'s argument is null.
    pub fn record_return_if_null(
        &mut self,
        taint: Taint,
        parts: Taint,
        param: usize,
        if_null: Taint,
    ) {
        let returned_source = self.returned_source;
        self.record_return(taint, parts);
        self.returned_source = returned_source | taint.concrete().difference(if_null);
        self.source_if_null.push((param, if_null));
    }

    /// Record that the write at `loc` gives parameter `param` (`name`) `taint` only when its argument
    /// was null.
    pub fn record_null_default(
        &mut self,
        name: mir_types::Name,
        loc: crate::flow_state::WriteLoc,
        param: usize,
        taint: Taint,
    ) {
        self.null_defaults.push((name, loc, param, taint));
    }

    /// Record a `return` like [`Self::record_return`], reached only while parameter `param` is `value`.
    pub fn record_return_if_flag(&mut self, taint: Taint, parts: Taint, param: usize, value: bool) {
        let unflagged = self.returned_unflagged;
        self.record_return(taint, parts);
        self.returned_unflagged = unflagged;
        self.returns_if_flag.push((param, value, taint));
    }

    /// Label taint a call doesn't get back because its arguments rule out the flag they need.
    pub fn flags_ruled_out(&self, arg_flag: impl Fn(usize) -> Option<bool>) -> Taint {
        let (mut ruled_out, mut kept) = (Taint::NONE, Taint::NONE);
        for (param, value, taint) in &self.returns_if_flag {
            if arg_flag(*param).is_some_and(|arg| arg != *value) {
                ruled_out |= *taint;
            } else {
                kept |= *taint;
            }
        }
        ruled_out.difference(kept)
    }

    /// Source taint a call doesn't get back because its argument for the parameter is non-null.
    pub fn sources_ruled_out(&self, arg_non_null: impl Fn(usize) -> bool) -> Taint {
        let (mut ruled_out, mut kept) = (Taint::NONE, Taint::NONE);
        for (param, taint) in &self.source_if_null {
            if arg_non_null(*param) {
                ruled_out |= *taint;
            } else {
                kept |= *taint;
            }
        }
        ruled_out.difference(kept)
    }

    /// Record the key names of a `return`ed array, `None` when they are not known exactly.
    pub fn record_return_keys(&mut self, keys: Option<Taint>) {
        self.return_keys = self.return_keys.combine(ReturnKeys::of(keys));
    }

    /// Record the key names of the arrays a `return`ed array's elements hold.
    pub fn record_return_element_keys(&mut self, keys: Option<Taint>) {
        self.return_element_keys = self.return_element_keys.combine(ReturnKeys::of(keys));
    }

    /// Record the properties of a `return`ed object, and whether it is `$this`.
    pub fn record_return_props(&mut self, props: Vec<(mir_types::Name, Taint)>, is_this: bool) {
        self.returns_receiver |= is_this;
        for (prop, taint) in props {
            match self.return_props.iter_mut().find(|(p, _)| *p == prop) {
                Some((_, held)) => *held |= taint,
                None => self.return_props.push((prop, taint)),
            }
        }
    }

    /// Record a `yield` of a key or value with `taint`.
    pub fn record_yield(&mut self, taint: Taint) {
        self.yields |= taint;
    }

    /// Record the key of a `yield`, `None` when it is not known exactly.
    pub fn record_yield_key(&mut self, key: Option<Taint>) {
        self.yield_keys = self.yield_keys.combine(ReturnKeys::of(key));
    }

    pub fn record_prop_write(&mut self, key: mir_types::Name, taint: Taint) {
        if taint.is_empty() {
            return;
        }
        match self.prop_writes.iter_mut().find(|(k, _)| *k == key) {
            Some((_, existing)) => *existing |= taint,
            None => self.prop_writes.push((key, taint)),
        }
    }

    fn record_prop_write_keys(
        &mut self,
        prop: mir_types::Name,
        keys: Option<crate::flow_state::KeyTaint>,
    ) {
        match self.prop_write_keys.iter_mut().find(|(p, _)| *p == prop) {
            None => self.prop_write_keys.push((prop, keys)),
            Some((_, held)) => {
                *held = match (held.take(), keys) {
                    (Some(old), Some(new)) => Some(old.union(&new)),
                    _ => None,
                }
            }
        }
    }

    /// Per-key taint of the array the body leaves in property `prop`, when known.
    pub fn prop_write_keys(&self, prop: mir_types::Name) -> Option<&crate::flow_state::KeyTaint> {
        self.prop_write_keys
            .iter()
            .find(|(p, _)| *p == prop)
            .and_then(|(_, keys)| keys.as_ref())
    }

    fn map_prop_write_keys(&mut self, f: impl Fn(Taint) -> Taint) {
        for keys in self
            .prop_write_keys
            .iter_mut()
            .filter_map(|(_, keys)| keys.as_mut())
        {
            keys.rest = f(keys.rest);
            for (_, taint) in &mut keys.keys {
                *taint = f(*taint);
            }
            keys.spread = f(keys.spread).label_slots();
        }
    }

    pub fn note_prop_overwrite(&mut self, prop: mir_types::Name) {
        if !self.overwritten_props.contains(&prop) {
            self.overwritten_props.push(prop);
        }
    }

    /// Record what the overwritten properties hold now, at a point where they can be read.
    pub fn record_overwritten_props(&mut self, ctx: &FlowState) {
        for i in 0..self.overwritten_props.len() {
            let prop = self.overwritten_props[i];
            // The property's own label stands for its old value, which a write doesn't add.
            let held = self
                .prop_labels
                .iter()
                .filter(|(_, label)| *label == prop)
                .fold(ctx.prop_taint("this", prop.as_str()), |held, (slot, _)| {
                    held.without_label(*slot)
                });
            self.record_prop_write(prop, held);
            let own_slots: Vec<usize> = self
                .prop_labels
                .iter()
                .filter(|(_, label)| *label == prop)
                .map(|(slot, _)| *slot)
                .collect();
            let own = ctx
                .element_labels()
                .into_iter()
                .filter(|(param, ..)| own_slots.contains(param))
                .map(|(_, _, slot)| slot)
                .chain(own_slots.iter().copied())
                .fold(Taint::NONE, |acc, slot| acc | Taint::param(slot));
            // Keys that still hold the property's old elements can't be told apart per key.
            let keys = ctx
                .prop_keys("this", prop.as_str())
                .filter(|keys| !keys.whole().intersects(own))
                .cloned();
            self.record_prop_write_keys(prop, keys);
        }
    }

    /// Combine with another body's summary, for a call that may run either.
    pub fn merge(&mut self, mut other: TaintSummary) {
        self.source_if_null.clear();
        self.returns_if_flag.clear();
        // Placement moves one label per slot, so a slot several keys share falls back to its parameter.
        self.unshare_element_slots();
        other.unshare_element_slots();
        // Placement may move a property's slot, which its element labels name: fall back to the whole.
        self.unguard_prop_elements();
        other.unguard_prop_elements();
        // Parameters keep their slots, which line up with a call's arguments;
        // a guard's parameter stays free for its flows to fall back to.
        let mut reserved = [false; MAX_TRACKED_PARAMS];
        for summary in [&*self, &other] {
            for (slot, reserve) in reserved.iter_mut().enumerate() {
                *reserve |= summary.reads_slot(slot) && summary.slot_label(slot).is_none();
            }
            for (_, param) in summary.object_guards.iter().chain(&summary.key_labels) {
                reserved[*param] = true;
            }
            for (_, param, _) in summary
                .element_labels
                .iter()
                .chain(&summary.param_prop_labels)
            {
                reserved[*param] = true;
            }
        }
        let mut placed: Vec<(usize, SlotLabel)> = Vec::new();
        let mut moves: [Vec<(usize, Option<usize>)>; 2] = Default::default();
        for (side, summary) in [&*self, &other].into_iter().enumerate() {
            for (slot, label) in summary.slot_labels() {
                let free = |s: usize| !reserved[s] && !placed.iter().any(|(p, _)| *p == s);
                let target = placed
                    .iter()
                    .find(|(_, l)| *l == label)
                    .map(|(s, _)| *s)
                    .or_else(|| free(slot).then_some(slot))
                    .or_else(|| (0..MAX_TRACKED_PARAMS).find(|s| free(*s)));
                if let Some(target) = target.filter(|t| !placed.contains(&(*t, label))) {
                    placed.push((target, label));
                }
                moves[side].push((slot, target));
            }
        }
        let [self_moves, other_moves] = moves;
        self.move_labels(&self_moves);
        other.move_labels(&other_moves);
        self.prop_labels = placed
            .iter()
            .filter_map(|(slot, label)| match label {
                SlotLabel::Prop(prop) => Some((*slot, *prop)),
                _ => None,
            })
            .collect();
        self.object_guards = placed
            .iter()
            .filter_map(|(slot, label)| match label {
                SlotLabel::Guard(param) => Some((*slot, *param)),
                _ => None,
            })
            .collect();
        self.key_labels = placed
            .iter()
            .filter_map(|(slot, label)| match label {
                SlotLabel::Keys(param) => Some((*slot, *param)),
                _ => None,
            })
            .collect();
        self.element_labels = placed
            .iter()
            .filter_map(|(slot, label)| match label {
                SlotLabel::Element(param, key) => Some((*slot, *param, *key)),
                _ => None,
            })
            .collect();
        self.param_prop_labels = placed
            .iter()
            .filter_map(|(slot, label)| match label {
                SlotLabel::ParamProp(param, prop) => Some((*slot, *param, *prop)),
                _ => None,
            })
            .collect();
        let computed = |s: &TaintSummary| s.returns.label_slots().difference(s.return_parts);
        self.return_parts =
            (self.return_parts | other.return_parts).difference(computed(self) | computed(&other));
        self.returns |= other.returns;
        self.throws |= other.throws;
        if self.source_via.is_none() {
            self.source_via = other.source_via;
        }
        for (key, via) in other.prop_source_via {
            if !self.prop_source_via.iter().any(|(k, _)| *k == key) {
                self.prop_source_via.push((key, via));
            }
        }
        self.return_keys = self.return_keys.combine(other.return_keys);
        self.return_element_keys = self.return_element_keys.combine(other.return_element_keys);
        // Labels moved apart per side, so per-key taint isn't combined.
        if self.return_elements != ReturnElements::Unseen
            || other.return_elements != ReturnElements::Unseen
        {
            self.return_elements = ReturnElements::Unknown;
        }
        for sink in other.param_sinks {
            match self
                .param_sinks
                .iter_mut()
                .find(|s| s.param == sink.param && s.issue == sink.issue)
            {
                Some(existing) => existing.kinds |= sink.kinds,
                None => self.param_sinks.push(sink),
            }
        }
        for call in other.param_calls {
            self.record_param_call(call.param, call.args);
        }
        if let Some(closure) = other.return_closure {
            self.record_return_closure(closure);
        }
        for (prop, closure) in other.prop_closures {
            self.record_prop_closure(prop, closure);
        }
        for (key, taint) in other.global_writes {
            self.record_global_write(key, taint);
        }
        for (key, taint) in other.prop_writes {
            self.record_prop_write(key, taint);
        }
        for (prop, keys) in other.prop_write_keys {
            self.record_prop_write_keys(prop, keys);
        }
        self.record_return_props(other.return_props, other.returns_receiver);
        for (param, taint) in other.out_params {
            match self.out_params.iter_mut().find(|(p, _)| *p == param) {
                Some((_, existing)) => *existing |= taint,
                None => self.out_params.push((param, taint)),
            }
        }
        self.out_param_keys.clear();
    }

    /// Source taint written to property `key` whatever the arguments.
    pub fn prop_write(&self, key: mir_types::Name) -> Taint {
        self.prop_writes
            .iter()
            .filter(|(k, _)| *k == key)
            .fold(Taint::NONE, |acc, (_, t)| acc | t.concrete())
    }

    /// Move each label slot to its new slot; a guard with none falls back to its
    /// parameter, and a property's flows are lost.
    fn move_labels(&mut self, moves: &[(usize, Option<usize>)]) {
        for (slot, target) in moves {
            if target.is_none() {
                match self.slot_label(*slot) {
                    Some(
                        SlotLabel::Guard(_)
                        | SlotLabel::Keys(_)
                        | SlotLabel::Element(..)
                        | SlotLabel::ParamProp(..),
                    ) => self.unguard(*slot),
                    _ => self.drop_label(*slot),
                }
            }
        }
        let target = |slot: usize| match moves.iter().find(|(s, _)| *s == slot) {
            Some((_, target)) => *target,
            None => Some(slot),
        };
        let relabel = |taint: Taint| {
            (0..MAX_TRACKED_PARAMS).fold(taint.concrete(), |acc, slot| match target(slot) {
                Some(to) => acc | Taint::label(to, taint.param_kinds(slot)),
                None => acc,
            })
        };
        self.returns = relabel(self.returns);
        self.throws = relabel(self.throws);
        self.map_prop_write_keys(relabel);
        self.return_parts = relabel(self.return_parts);
        self.return_keys = self.return_keys.map(relabel);
        self.return_element_keys = self.return_element_keys.map(relabel);
        self.return_elements.map(relabel);
        for taint in self
            .prop_writes
            .iter_mut()
            .chain(self.return_props.iter_mut())
            .map(|(_, t)| t)
            .chain(self.out_params.iter_mut().map(|(_, t)| t))
            .chain(self.param_calls.iter_mut().flat_map(|c| c.args.iter_mut()))
        {
            *taint = relabel(*taint);
        }
        for sink in std::mem::take(&mut self.param_sinks) {
            let Some(param) = target(sink.param) else {
                continue;
            };
            match self
                .param_sinks
                .iter_mut()
                .find(|s| s.param == param && s.issue == sink.issue)
            {
                Some(existing) => existing.kinds |= sink.kinds,
                None => self.param_sinks.push(ParamSink { param, ..sink }),
            }
        }
    }

    /// The property or guard label slot `slot` stands for.
    fn slot_label(&self, slot: usize) -> Option<SlotLabel> {
        self.prop_label(slot)
            .map(SlotLabel::Prop)
            .or_else(|| {
                self.object_guards
                    .iter()
                    .find(|(s, _)| *s == slot)
                    .map(|(_, param)| SlotLabel::Guard(*param))
            })
            .or_else(|| self.key_label_param(slot).map(SlotLabel::Keys))
            .or_else(|| {
                self.element_label(slot)
                    .map(|(param, key)| SlotLabel::Element(param, key))
            })
            .or_else(|| {
                self.param_prop(slot)
                    .map(|(param, prop)| SlotLabel::ParamProp(param, prop))
            })
    }

    fn slot_labels(&self) -> Vec<(usize, SlotLabel)> {
        let props = self
            .prop_labels
            .iter()
            .map(|(slot, prop)| (*slot, SlotLabel::Prop(*prop)));
        let guards = self
            .object_guards
            .iter()
            .map(|(slot, param)| (*slot, SlotLabel::Guard(*param)));
        let keys = self
            .key_labels
            .iter()
            .map(|(slot, param)| (*slot, SlotLabel::Keys(*param)));
        let elements = self
            .element_labels
            .iter()
            .map(|(slot, param, key)| (*slot, SlotLabel::Element(*param, *key)));
        let param_props = self
            .param_prop_labels
            .iter()
            .map(|(slot, param, prop)| (*slot, SlotLabel::ParamProp(*param, *prop)));
        props
            .chain(guards)
            .chain(keys)
            .chain(elements)
            .chain(param_props)
            .collect()
    }

    /// Whether some flow of this body comes from label slot `slot`.
    fn reads_slot(&self, slot: usize) -> bool {
        let label = Taint::param(slot);
        self.returns.intersects(label)
            || self.throws.intersects(label)
            || self.return_keys.exact().intersects(label)
            || self
                .prop_writes
                .iter()
                .chain(&self.return_props)
                .map(|(_, taint)| taint)
                .chain(self.out_params.iter().map(|(_, taint)| taint))
                .any(|taint| taint.intersects(label))
            || self.param_sinks.iter().any(|sink| sink.param == slot)
            || self
                .param_calls
                .iter()
                .any(|c| c.param == slot || c.args.iter().any(|t| t.intersects(label)))
    }

    fn unguard_prop_elements(&mut self) {
        let slots: Vec<usize> = self
            .element_labels
            .iter()
            .filter(|(_, param, _)| self.prop_label(*param).is_some())
            .map(|(slot, ..)| *slot)
            .collect();
        for slot in slots {
            self.unguard(slot);
        }
    }

    /// The property and key of `$this->prop['key']` element label slot `slot` stands for.
    pub fn prop_element(&self, slot: usize) -> Option<(mir_types::Name, mir_types::Name)> {
        let (param, key) = self.element_label(slot)?;
        Some((self.prop_label(param)?, key))
    }

    fn unshare_element_slots(&mut self) {
        let shared: Vec<usize> = self
            .element_labels
            .iter()
            .enumerate()
            .filter(|(i, (slot, ..))| self.element_labels[..*i].iter().any(|(s, ..)| s == slot))
            .map(|(_, (slot, ..))| *slot)
            .collect();
        for slot in shared {
            self.unguard(slot);
        }
    }

    /// Let what flows from object guard slot `slot` flow from its parameter
    /// whatever the argument holds.
    fn unguard(&mut self, slot: usize) {
        let param = if let Some(index) = self.object_guards.iter().position(|(s, _)| *s == slot) {
            self.object_guards.remove(index).1
        } else if let Some(index) = self.key_labels.iter().position(|(s, _)| *s == slot) {
            self.key_labels.remove(index).1
        } else if let Some(index) = self.element_labels.iter().position(|(s, ..)| *s == slot) {
            let param = self.element_labels[index].1;
            self.element_labels.retain(|(s, ..)| *s != slot);
            param
        } else if let Some(index) = self.param_prop_labels.iter().position(|(s, ..)| *s == slot) {
            self.param_prop_labels.remove(index).1
        } else {
            return;
        };
        let move_label =
            |taint: Taint| taint.without_label(slot) | Taint::label(param, taint.param_kinds(slot));
        self.map_prop_write_keys(move_label);
        self.returns = move_label(self.returns);
        self.throws = move_label(self.throws);
        self.return_keys = self.return_keys.map(move_label);
        self.return_element_keys = self.return_element_keys.map(move_label);
        self.return_elements.map(move_label);
        for (_, _, taint) in &mut self.returns_if_flag {
            *taint = move_label(*taint);
        }
        for taint in self
            .prop_writes
            .iter_mut()
            .chain(self.return_props.iter_mut())
            .map(|(_, t)| t)
            .chain(self.out_params.iter_mut().map(|(_, t)| t))
            .chain(
                self.out_param_keys
                    .iter_mut()
                    .filter_map(|(_, keys)| keys.as_mut())
                    .flat_map(OutKeys::taints_mut),
            )
            .chain(self.param_calls.iter_mut().flat_map(|c| c.args.iter_mut()))
        {
            *taint = move_label(*taint);
        }
        for sink in std::mem::take(&mut self.param_sinks) {
            let param = if sink.param == slot {
                param
            } else {
                sink.param
            };
            match self
                .param_sinks
                .iter_mut()
                .find(|s| s.param == param && s.issue == sink.issue)
            {
                Some(existing) => existing.kinds |= sink.kinds,
                None => self.param_sinks.push(ParamSink { param, ..sink }),
            }
        }
    }

    /// Forget what flows from parameter `param`, including through its object guards.
    pub fn forget_param(&mut self, param: usize) {
        let guards: Vec<usize> = self
            .object_guards
            .iter()
            .filter(|(_, p)| *p == param)
            .map(|(slot, _)| *slot)
            .collect();
        self.object_guards.retain(|(_, p)| *p != param);
        let elements: Vec<usize> = self
            .element_labels
            .iter()
            .filter(|(_, p, _)| *p == param)
            .map(|(slot, ..)| *slot)
            .collect();
        self.element_labels.retain(|(_, p, _)| *p != param);
        let props: Vec<usize> = self
            .param_prop_labels
            .iter()
            .filter(|(_, p, _)| *p == param)
            .map(|(slot, ..)| *slot)
            .collect();
        self.param_prop_labels.retain(|(_, p, _)| *p != param);
        for slot in guards
            .into_iter()
            .chain(elements)
            .chain(props)
            .chain([param])
        {
            self.drop_label(slot);
        }
    }

    /// Forget what flows from label slot `slot`.
    fn drop_label(&mut self, slot: usize) {
        self.map_prop_write_keys(|t| t.without_label(slot));
        self.returns = self.returns.without_label(slot);
        self.throws = self.throws.without_label(slot);
        self.return_keys = self.return_keys.map(|t| t.without_label(slot));
        self.return_element_keys = self.return_element_keys.map(|t| t.without_label(slot));
        self.return_elements.map(|t| t.without_label(slot));
        for (_, _, taint) in &mut self.returns_if_flag {
            *taint = taint.without_label(slot);
        }
        self.param_sinks.retain(|sink| sink.param != slot);
        for taint in self
            .prop_writes
            .iter_mut()
            .chain(self.return_props.iter_mut())
            .map(|(_, t)| t)
            .chain(self.out_params.iter_mut().map(|(_, t)| t))
            .chain(
                self.out_param_keys
                    .iter_mut()
                    .filter_map(|(_, keys)| keys.as_mut())
                    .flat_map(OutKeys::taints_mut),
            )
            .chain(self.param_calls.iter_mut().flat_map(|c| c.args.iter_mut()))
        {
            *taint = taint.without_label(slot);
        }
        self.param_calls.retain(|c| c.param != slot);
    }

    /// Taint flowing into label slot `slot` at a call: a property of the
    /// receiver, or the arguments bound to that parameter.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn slot_taint(
        &self,
        slot: usize,
        receiver: Option<&Expr>,
        params: &[mir_codebase::DeclaredParam],
        args: &[php_ast::owned::Arg],
        ctx: &FlowState,
        db: &dyn crate::db::MirDatabase,
        file: &str,
    ) -> Taint {
        if let Some((prop, key)) = self.prop_element(slot) {
            return receiver_prop_key_taint(receiver, prop, key, ctx, db, file);
        }
        // An object returned unchanged keeps its properties apart, as the result's own.
        if let Some(arg) = returned_object_arg(self, slot, params, args, ctx) {
            return expr_taint(arg, ctx, db, file);
        }
        match self.prop_label(slot) {
            Some(prop) => receiver_prop_taint(receiver, prop, ctx, db, file),
            None => self
                .slot_args(slot, params, args, &[], ctx, db, file)
                .into_iter()
                .fold(Taint::NONE, |acc, e| {
                    acc | self.slot_arg_taint(slot, e, ctx, db, file)
                }),
        }
    }

    /// Taint argument `arg` passes into label slot `slot`: its object part for an
    /// object guard, its key names for a key label, else its value.
    pub(super) fn slot_arg_taint(
        &self,
        slot: usize,
        arg: &Expr,
        ctx: &FlowState,
        db: &dyn crate::db::MirDatabase,
        file: &str,
    ) -> Taint {
        if self.is_object_guard(slot) {
            object_arg_taint(arg, ctx, db, file)
        } else if self.is_key_label(slot) {
            let keys = iteration_key_taint(arg, value_taint(arg, ctx, db, file), ctx, db, file);
            super::objects::param_key_labels(arg, keys, ctx)
        } else if self.element_label(slot).is_some() {
            self.element_labels
                .iter()
                .filter(|(s, ..)| *s == slot)
                .fold(Taint::NONE, |acc, (_, _, key)| {
                    acc | arg_element_taint(arg, *key, ctx, db, file)
                })
        } else if let Some((_, prop)) = self.param_prop(slot) {
            arg_prop_taint(arg, prop, ctx, db, file)
        } else {
            value_taint(arg, ctx, db, file)
        }
    }

    /// Arguments flowing into label slot `slot` at a call; an object guard's
    /// skip those that can't hold an object. `arg_types` lines up with `args`
    /// when the call site knows them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn slot_args<'e>(
        &self,
        slot: usize,
        params: &[mir_codebase::DeclaredParam],
        args: &'e [php_ast::owned::Arg],
        arg_types: &[mir_types::Type],
        ctx: &FlowState,
        db: &dyn crate::db::MirDatabase,
        file: &str,
    ) -> Vec<&'e Expr> {
        if let Some(param) = self
            .key_label_param(slot)
            .or_else(|| self.element_label(slot).map(|(param, _)| param))
            .or_else(|| self.param_prop(slot).map(|(param, _)| param))
        {
            return param_arg_exprs(params, args, param);
        }
        if slot == super::SHARED_PARAM_SLOT && params.len() > MAX_TRACKED_PARAMS {
            return (slot..params.len())
                .flat_map(|param| param_arg_exprs(params, args, param))
                .collect();
        }
        if !self.is_object_guard(slot) {
            return param_arg_exprs(params, args, slot);
        }
        let typed = arg_types.len() == args.len() && !args.iter().any(|a| a.unpack());
        self.guarded_params(slot)
            .flat_map(|param| param_arg_exprs(params, args, param))
            .filter(|value| {
                let ty = typed
                    .then(|| {
                        args.iter()
                            .position(|a| a.value().is_some_and(|v| std::ptr::eq(v, *value)))
                    })
                    .flatten()
                    .and_then(|index| arg_types.get(index));
                ty.is_none_or(type_may_hold_object) && value_may_hold_object(value, ctx, db, file)
            })
            .collect()
    }

    pub fn is_object_guard(&self, slot: usize) -> bool {
        self.object_guards.iter().any(|(s, _)| *s == slot)
    }

    pub fn is_key_label(&self, slot: usize) -> bool {
        self.key_label_param(slot).is_some()
    }

    /// The parameter and first key whose array element label slot `slot` stands for; slots run
    /// short, several keys of the parameter can share it.
    fn element_label(&self, slot: usize) -> Option<(usize, mir_types::Name)> {
        self.element_labels
            .iter()
            .find(|(s, ..)| *s == slot)
            .map(|(_, param, key)| (*param, *key))
    }

    /// The parameter and property of its object label slot `slot` stands for.
    pub fn param_prop(&self, slot: usize) -> Option<(usize, mir_types::Name)> {
        self.param_prop_labels
            .iter()
            .find(|(s, ..)| *s == slot)
            .map(|(_, param, prop)| (*param, *prop))
    }

    /// The parameter whose array's key names label slot `slot` stands for.
    fn key_label_param(&self, slot: usize) -> Option<usize> {
        self.key_labels
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, param)| *param)
    }

    /// The parameters whose value label slot `slot` stands for once proven an object.
    fn guarded_params(&self, slot: usize) -> impl Iterator<Item = usize> + '_ {
        self.object_guards
            .iter()
            .filter(move |(s, _)| *s == slot)
            .map(|(_, param)| *param)
    }

    /// The parameters label slot `slot` reads, whatever their arguments hold.
    pub fn slot_params(&self, slot: usize) -> Vec<usize> {
        if self.is_object_guard(slot) {
            self.guarded_params(slot).collect()
        } else {
            vec![self
                .key_label_param(slot)
                .or_else(|| self.element_label(slot).map(|(param, _)| param))
                .or_else(|| self.param_prop(slot).map(|(param, _)| param))
                .unwrap_or(slot)]
        }
    }

    /// The property of `$this` label slot `slot` stands for.
    pub fn prop_label(&self, slot: usize) -> Option<mir_types::Name> {
        self.prop_labels
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, prop)| *prop)
    }

    /// Take in what an arrow function's body, analyzed with its own labels, records: sinks of
    /// its parameters stay with the arrow function, captured slots stand for this body's labels.
    pub fn absorb_arrow_body(
        &mut self,
        inner: &TaintSummary,
        param_count: usize,
        captures: &[Taint],
    ) -> Vec<ParamSink> {
        let outer = |taint: Taint| {
            resolve_labels(taint, |slot| {
                slot.checked_sub(param_count)
                    .and_then(|i| captures.get(i).copied())
                    .unwrap_or(Taint::NONE)
            })
        };
        let mut own = Vec::new();
        for sink in &inner.param_sinks {
            match sink.param.checked_sub(param_count) {
                None => own.push(sink.clone()),
                Some(i) => {
                    if let Some(captured) = captures.get(i) {
                        self.record_param_sinks_via(
                            *captured,
                            sink.kinds,
                            &sink.issue,
                            sink.at,
                            sink.via.clone(),
                        );
                    }
                }
            }
        }
        for (key, taint) in &inner.prop_writes {
            self.record_prop_write(*key, outer(*taint));
        }
        self.throws |= outer(inner.throws);
        own
    }

    pub fn declare_global(&mut self, name: &str) {
        let name = mir_types::Name::new(name);
        if !self.declared_globals.contains(&name) {
            self.declared_globals.push(name);
        }
    }

    pub fn is_declared_global(&self, name: &str) -> bool {
        self.declared_globals.iter().any(|g| g.as_str() == name)
    }

    /// Record source taint written to a global or static property; labels stay with the body.
    pub fn record_global_write(&mut self, key: mir_types::Name, taint: Taint) {
        let taint = taint.concrete();
        if taint.is_empty() {
            return;
        }
        match self.global_writes.iter_mut().find(|(k, _)| *k == key) {
            Some((_, existing)) => *existing |= taint,
            None => self.global_writes.push((key, taint)),
        }
    }

    pub fn global_write(&self, key: mir_types::Name) -> Taint {
        self.global_writes
            .iter()
            .filter(|(k, _)| *k == key)
            .fold(Taint::NONE, |acc, (_, t)| acc | *t)
    }

    pub fn record_return_closure(&mut self, closure: HeldClosure) {
        match &mut self.return_closure {
            Some(existing) => existing.absorb(closure),
            None => self.return_closure = Some(closure),
        }
    }

    pub fn record_prop_closure(&mut self, prop: mir_types::Name, closure: HeldClosure) {
        match self.prop_closures.iter_mut().find(|(p, _)| *p == prop) {
            Some((_, existing)) => existing.absorb(closure),
            None => self.prop_closures.push((prop, closure)),
        }
    }

    /// Record that the body calls parameter `param` with arguments carrying `args`.
    pub fn record_param_call(&mut self, param: usize, args: Vec<Taint>) {
        if args.iter().all(|t| t.is_empty()) {
            return;
        }
        match self.param_calls.iter_mut().find(|c| c.param == param) {
            Some(existing) => {
                if existing.args.len() < args.len() {
                    existing.args.resize(args.len(), Taint::NONE);
                }
                for (have, add) in existing.args.iter_mut().zip(args) {
                    *have |= add;
                }
            }
            None => self.param_calls.push(ParamCall { param, args }),
        }
    }

    /// Record that `taint`, reaching a sink of `kinds`, carries parameter labels.
    pub fn record_param_sinks(
        &mut self,
        taint: Taint,
        kinds: Taint,
        issue: &mir_issues::IssueKind,
    ) {
        self.record_param_sinks_via(taint, kinds, issue, None, None);
    }

    /// [`Self::record_param_sinks`] for a sink at `at` in this body, or one `via` describes.
    pub fn record_param_sinks_via(
        &mut self,
        taint: Taint,
        kinds: Taint,
        issue: &mir_issues::IssueKind,
        at: Option<php_ast::Span>,
        via: Option<std::sync::Arc<str>>,
    ) {
        for param in 0..MAX_TRACKED_PARAMS {
            let reached = taint.param_kinds(param).restrict_to(kinds);
            if reached.is_empty() {
                continue;
            }
            match self
                .param_sinks
                .iter_mut()
                .find(|s| s.param == param && s.issue == *issue)
            {
                Some(existing) => {
                    existing.kinds |= reached;
                    if existing.via.is_none() && existing.at.is_none() {
                        existing.at = at;
                        existing.via = via.clone();
                    }
                }
                None => self.param_sinks.push(ParamSink {
                    param,
                    kinds: reached,
                    issue: issue.clone(),
                    via: via.clone(),
                    at,
                }),
            }
        }
    }

    /// Remember how the source data a `return` carries got there, unless an earlier one did.
    pub fn record_source_via(&mut self, trail: &[crate::flow_state::TrailStep]) {
        if self.source_via.is_some() || trail.is_empty() {
            return;
        }
        self.source_via = source_via_of(trail);
    }

    /// Remember how the source data written to property `key` got there, unless an earlier write did.
    pub fn record_prop_source_via(
        &mut self,
        key: mir_types::Name,
        trail: &[crate::flow_state::TrailStep],
    ) {
        if trail.is_empty() || self.prop_source_via.iter().any(|(k, _)| *k == key) {
            return;
        }
        if let Some(via) = source_via_of(trail) {
            self.prop_source_via.push((key, via));
        }
    }

    pub fn prop_source_via(&self, key: mir_types::Name) -> Option<&SourceVia> {
        self.prop_source_via
            .iter()
            .find_map(|(k, via)| (*k == key).then_some(via))
    }

    /// Taint of a call's result, given the taint of the argument bound to each parameter.
    pub fn call_result(&self, arg_taint: impl Fn(usize) -> Taint) -> Taint {
        self.resolve_with_args(self.returns, arg_taint)
    }

    /// Taint by-ref parameter `param` holds after a call, given the taint of each parameter's argument.
    pub fn out_result(&self, param: usize, arg_taint: impl Fn(usize) -> Taint) -> Taint {
        self.resolve_with_args(self.out_param(param), arg_taint)
    }

    fn resolve_with_args(&self, taint: Taint, arg_taint: impl Fn(usize) -> Taint) -> Taint {
        resolve_labels(taint, |slot| {
            self.slot_params(slot)
                .into_iter()
                .fold(Taint::NONE, |acc, param| acc | arg_taint(param))
        })
    }
}

/// `taint` with each label slot replaced by what flows into it at a call.
pub fn resolve_labels(taint: Taint, slot_taint: impl Fn(usize) -> Taint) -> Taint {
    let mut out = taint.concrete();
    for slot in 0..MAX_TRACKED_PARAMS {
        let kinds = taint.param_kinds(slot);
        if !kinds.is_empty() {
            out |= slot_taint(slot).restrict_to(kinds);
        }
    }
    out
}

/// Take the body's summary; a generator's `return` value isn't the call result.
pub fn finish_summary(summary: &mut TaintSummary, ctx: &FlowState, source: &str) -> TaintSummary {
    let function = match (
        &ctx.self_fqcn,
        &ctx.current_method_name,
        &ctx.current_function_fqn,
    ) {
        (_, _, Some(f)) => format!("{}()", f.trim_start_matches('\\')),
        (Some(class), Some(method), None) => {
            format!("{}::{method}()", class.trim_start_matches('\\'))
        }
        _ => "a closure".to_string(),
    };
    for sink in &mut summary.param_sinks {
        if let Some(span) = sink.at.take() {
            let text = super::trace::span_text(span, source);
            sink.via = Some(std::sync::Arc::from(format!("{text} in {function}")));
        }
    }
    if !ctx.diverges {
        summary.record_overwritten_props(ctx);
        summary.record_out_params(ctx);
    }
    for (key, closure) in &ctx.closures.by_var {
        if let Some(prop) = key.as_str().strip_prefix("this->") {
            if let Some(held) = HeldClosure::of(closure) {
                summary.record_prop_closure(mir_types::Name::new(prop), held);
            }
        }
    }
    let mut summary = std::mem::take(summary);
    summary.overwritten_props.clear();
    summary.declared_globals.clear();
    if ctx.is_generator {
        summary.return_keys = std::mem::take(&mut summary.yield_keys);
        summary.return_element_keys = ReturnKeys::Unknown;
        summary.return_elements = ReturnElements::Unknown;
        summary.returns = std::mem::take(&mut summary.yields);
        summary.return_props.clear();
        summary.returns_receiver = false;
        summary.returned_computed = summary.returns.label_slots();
        summary.return_parts = Taint::NONE;
    }
    summary.yields = Taint::NONE;
    summary.yield_keys = ReturnKeys::Unseen;
    // Collected from hash maps: a stable order lets cycle iterations converge.
    summary
        .return_props
        .sort_unstable_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    let returned_source = std::mem::take(&mut summary.returned_source);
    summary.null_defaults.clear();
    let returned_unflagged = std::mem::take(&mut summary.returned_unflagged);
    if ctx.is_generator {
        summary.source_if_null.clear();
        summary.returns_if_flag.clear();
    }
    for (_, _, taint) in &mut summary.returns_if_flag {
        *taint = taint.difference(returned_unflagged);
    }
    summary
        .returns_if_flag
        .retain(|(_, _, taint)| !taint.is_empty());
    for (_, taint) in &mut summary.source_if_null {
        *taint = taint.difference(returned_source);
    }
    summary
        .source_if_null
        .retain(|(_, taint)| !taint.is_empty());
    summary.return_parts = summary
        .return_parts
        .intersection(summary.returns.label_slots())
        .difference(std::mem::take(&mut summary.returned_computed));
    let flows = summary
        .prop_writes
        .iter()
        .chain(&summary.return_props)
        .map(|(_, taint)| taint)
        .chain(summary.out_params.iter().map(|(_, taint)| taint))
        .chain(
            summary
                .out_param_keys
                .iter()
                .filter_map(|(_, keys)| keys.as_ref())
                .flat_map(OutKeys::taints),
        )
        .chain(summary.param_calls.iter().flat_map(|c| &c.args))
        .fold(
            summary.returns | summary.throws | summary.return_keys.exact(),
            |acc, taint| acc | *taint,
        );
    summary.object_guards = ctx
        .object_guards()
        .into_iter()
        .filter(|(_, slot)| {
            flows.intersects(Taint::param(*slot))
                || summary.param_sinks.iter().any(|sink| sink.param == *slot)
        })
        .map(|(param, slot)| (slot, param))
        .collect();
    summary.element_labels = ctx
        .element_labels()
        .into_iter()
        .filter(|(_, _, slot)| {
            flows.intersects(Taint::param(*slot))
                || summary.param_sinks.iter().any(|sink| sink.param == *slot)
        })
        .map(|(param, key, slot)| (slot, param, key))
        .collect();
    summary.param_prop_labels = ctx
        .param_prop_labels()
        .into_iter()
        .filter(|(_, _, slot)| {
            flows.intersects(Taint::param(*slot))
                || summary.param_sinks.iter().any(|sink| sink.param == *slot)
        })
        .map(|(param, prop, slot)| (slot, param, prop))
        .collect();
    summary.key_labels = ctx
        .key_labels()
        .into_iter()
        .filter(|(_, slot)| {
            flows.intersects(Taint::param(*slot))
                || summary.param_sinks.iter().any(|sink| sink.param == *slot)
        })
        .map(|(param, slot)| (slot, param))
        .collect();
    summary
}

/// Label each parameter so the body's summary can tell which arguments flow where.
pub fn seed_param_labels(
    ctx: &mut FlowState,
    params: &[mir_codebase::DeclaredParam],
    body: &[php_ast::owned::Stmt],
    summarize: bool,
) {
    if summarize {
        ctx.summarizing_taint = true;
        let named = named_params(params);
        // The unnamed variadic gets a label only where `func_get_args()` reads it.
        let labelled = if crate::collector::function::stmts_read_func_args(body) {
            params
        } else {
            named
        };
        label_params(ctx, labelled.iter().map(|p| p.name.as_ref()));
        ctx.byref_out_slots = byref_out_slots(named);
        ctx.param_slots = named
            .iter()
            .take(MAX_TRACKED_PARAMS)
            .map(|p| mir_types::Name::from(p.name.as_ref()))
            .collect();
    }
}

/// The label slots of the by-ref parameters a summary records on exit.
pub fn byref_out_slots(
    params: &[mir_codebase::DeclaredParam],
) -> std::sync::Arc<[(usize, mir_types::Name)]> {
    params
        .iter()
        .take(MAX_TRACKED_PARAMS)
        .enumerate()
        .filter(|(_, p)| p.is_byref && !p.is_variadic)
        .map(|(slot, p)| (slot, mir_types::Name::from(p.name.as_ref())))
        .collect()
}

/// The parameters a body can read; the variadic standing for what
/// `func_get_args()` sees has no name.
pub fn named_params(params: &[mir_codebase::DeclaredParam]) -> &[mir_codebase::DeclaredParam] {
    match params.split_last() {
        Some((last, named)) if last.name.as_ref() == "..." => named,
        _ => params,
    }
}

/// Label the properties of `$this` a method body reads, itself or through the
/// methods it calls on `$this`, with the slots its parameters and their object
/// guards leave free, so its summary can tell which of them flow where.
pub fn seed_prop_labels(
    ctx: &mut FlowState,
    params: &[mir_codebase::DeclaredParam],
    body: &[php_ast::owned::Stmt],
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Vec<(usize, mir_types::Name)> {
    let params = named_params(params);
    let param_count = params.len();
    if !ctx.summarizing_taint || param_count >= MAX_TRACKED_PARAMS {
        return Vec::new();
    }
    let mut reads = ThisPropReads::default();
    for stmt in body {
        let _ = php_ast::owned::visitor::OwnedVisitor::visit_stmt(&mut reads, stmt);
    }
    let mut props = std::mem::take(&mut reads.props);
    // Parameters the body proves objects keep their guard slots ahead of properties.
    // Array parameters keep a few slots for the key and element labels claimed as the body runs.
    let array_params = params
        .iter()
        .filter(|p| {
            p.ty.as_deref()
                .is_some_and(|ty| ty.types.iter().any(|a| a.is_array()))
        })
        .count()
        .min(4);
    let limit = (MAX_TRACKED_PARAMS - param_count)
        .saturating_sub(tested_param_count(params, body, ctx, db, file))
        .saturating_sub(array_params);
    for (receiver, method) in &reads.calls {
        if props.len() >= limit {
            break;
        }
        let class = match receiver {
            OwnCallReceiver::Own => ctx.self_fqcn.as_deref(),
            OwnCallReceiver::Parent => ctx.parent_fqcn.as_deref(),
        };
        for prop in class
            .map(|class| called_method_props(db, file, class, method))
            .unwrap_or_default()
        {
            if !props.contains(&prop) {
                props.push(prop);
            }
        }
    }
    props.truncate(limit);
    let labels: Vec<(usize, mir_types::Name)> =
        (param_count..MAX_TRACKED_PARAMS).zip(props).collect();
    for (slot, prop) in &labels {
        let own = Taint::param(*slot);
        ctx.set_prop_taint("this", prop.as_str(), own);
        // An array property's elements are told apart by key, each its own label.
        ctx.set_prop_keys(
            "this",
            prop.as_str(),
            crate::flow_state::KeyTaint {
                rest: own,
                keys: Vec::new(),
                spread: own.label_slots(),
                rest_parts: Taint::NONE,
            },
        );
    }
    labels
}

/// Properties of `$this` the method `class::method` reads on a path to a sink
/// or into its result.
fn called_method_props(
    db: &dyn crate::db::MirDatabase,
    file: &str,
    class: &str,
    method: &str,
) -> Vec<mir_types::Name> {
    let Some((owner, _)) = crate::db::find_method_respecting_precedence(
        db,
        crate::db::Fqcn::from_str(db, class),
        method,
    ) else {
        return Vec::new();
    };
    if !(crate::db::taint_sources::method_may_reach_sink(db, file, &owner, method)
        || crate::db::taint_sources::method_returns_prop(db, file, &owner, method))
    {
        return Vec::new();
    }
    crate::db::method_taint_summary(db, file, &owner, method)
        .map(|summary| {
            summary
                .prop_labels
                .into_iter()
                .map(|(_, prop)| prop)
                .collect()
        })
        .unwrap_or_default()
}

/// `return $param ?? <expr>`: the parameter's slot and the source taint only the right side adds.
pub fn source_if_param_null(
    expr: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Option<(usize, Taint)> {
    let ExprKind::NullCoalesce(nc) = &unwrap_parens(expr).kind else {
        return None;
    };
    let ExprKind::Variable(name) = &nc.left.kind else {
        return None;
    };
    if !ctx
        .param_names
        .contains(&mir_types::Name::from(name.trim_start_matches('$')))
        || ctx.written_after_declaration(name)
    {
        return None;
    }
    let parts = ctx.param_parts(name);
    let param = (0..MAX_TRACKED_PARAMS).find(|&slot| parts.param_kinds(slot) == Taint::ALL)?;
    let if_null = expr_taint(&nc.right, ctx, db, file)
        .concrete()
        .difference(expr_taint(&nc.left, ctx, db, file).concrete());
    (!if_null.is_empty()).then_some((param, if_null))
}

/// `return $param` where every write to the parameter filled it from a source while it was null:
/// the parameter's slot and the source taint those writes add.
pub fn source_if_null_default(
    expr: &Expr,
    ctx: &FlowState,
    summary: &TaintSummary,
) -> Option<(usize, Taint)> {
    let ExprKind::Variable(name) = &unwrap_parens(expr).kind else {
        return None;
    };
    let sym = mir_types::Name::from(name.trim_start_matches('$'));
    if !ctx.param_names.contains(&sym) {
        return None;
    }
    let (mut param, mut if_null) = (None, Taint::NONE);
    for loc in ctx.writes_after_declaration(sym)? {
        let (_, _, slot, taint) = summary
            .null_defaults
            .iter()
            .find(|(n, l, ..)| *n == sym && *l == loc)?;
        if param.is_some_and(|p| p != *slot) {
            return None;
        }
        param = Some(*slot);
        if_null |= *taint;
    }
    (!if_null.is_empty()).then_some((param?, if_null))
}

/// A parameter the path to here narrowed to null, and so returns from it hold its null argument.
pub fn null_param_on_path(ctx: &FlowState) -> Option<usize> {
    ctx.param_slots
        .iter()
        .enumerate()
        .find_map(|(param, name)| {
            (!ctx.written_after_declaration(name.as_str())
                && is_null_only(&ctx.get_var(name.as_str())))
            .then_some(param)
        })
}

/// A type that holds only null.
pub fn is_null_only(ty: &mir_types::Type) -> bool {
    !ty.types.is_empty()
        && !ty.possibly_undefined
        && ty
            .types
            .iter()
            .all(|t| matches!(t, mir_types::Atomic::TNull))
}

/// A parameter the path to here narrowed to one bool, the lowest-numbered when several are.
pub fn flag_on_path(ctx: &FlowState) -> Option<(usize, bool)> {
    ctx.param_slots
        .iter()
        .enumerate()
        .find_map(|(param, name)| {
            if ctx.written_after_declaration(name.as_str()) {
                return None;
            }
            let bit = 1u32.checked_shl(param as u32).unwrap_or(0);
            let value = super::propagation::known_bool(&ctx.get_var(name.as_str()))
                .or_else(|| (ctx.truthy_params & bit != 0).then_some(true))
                .or_else(|| (ctx.falsy_params & bit != 0).then_some(false))?;
            Some((param, value))
        })
}

/// An argument expression that can't evaluate to null.
pub(super) fn arg_is_non_null(expr: &Expr, ctx: &FlowState) -> bool {
    match &unwrap_parens(expr).kind {
        ExprKind::String(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Array(_)
        | ExprKind::InterpolatedString(_)
        | ExprKind::Heredoc(_) => true,
        ExprKind::Variable(name) => {
            let ty = ctx.get_var(name);
            !ty.types.is_empty() && !ty.is_nullable() && !ty.is_mixed() && !ty.possibly_undefined
        }
        _ => false,
    }
}

/// Taint an argument passes in property `prop`: what the object holds there, or all of it when the
/// whole value is tainted.
pub(super) fn arg_prop_taint(
    arg: &Expr,
    prop: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    // Reading a property of anything else gives null.
    if !value_may_hold_object(arg, ctx, db, file) {
        return Taint::NONE;
    }
    let whole = expr_taint(arg, ctx, db, file);
    let whole = match &unwrap_parens(arg).kind {
        // A `string|Foo` value's taint may be the string's alone, while `Foo` tracks its properties.
        ExprKind::Variable(var) if only_classes_beside_scalars(&ctx.get_var(var)) => Taint::NONE,
        // A parameter passed on whole: its own property of the same name.
        ExprKind::Variable(var) => param_prop_labels(var, prop, whole, ctx),
        _ => whole,
    };
    whole | receiver_prop_taint(Some(arg), prop, ctx, db, file)
}

/// Whether `ty` holds values other than objects, and only declared classes among its objects.
fn only_classes_beside_scalars(ty: &mir_types::Type) -> bool {
    use mir_types::Atomic;
    !holds_only_objects(ty)
        && ty.types.iter().all(|atom| match atom {
            Atomic::TObject | Atomic::TMixed | Atomic::TTemplateParam { .. } => false,
            Atomic::TNamedObject { fqcn, .. } => !fqcn.as_str().eq_ignore_ascii_case("stdClass"),
            _ => true,
        })
}

/// Taint an argument passes as the value under `key`: that element of a literal array or of a
/// variable whose keys are tracked (nothing when the array lacks it), else the whole value.
pub(super) fn arg_element_taint(
    arg: &Expr,
    key: mir_types::Name,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    if key == crate::frameworks::drupal::children_key() {
        return arg_children_taint(arg, ctx, db, file);
    }
    match &unwrap_parens(arg).kind {
        ExprKind::Array(elements)
            if elements
                .iter()
                .all(|el| crate::expr::assignment::literal_key_name(el.key.as_ref()).is_some()) =>
        {
            elements
                .iter()
                .filter(|el| {
                    crate::expr::assignment::literal_key_name(el.key.as_ref()) == Some(key)
                })
                .fold(Taint::NONE, |acc, el| {
                    acc | value_taint(el.value(), ctx, db, file)
                })
        }
        ExprKind::Variable(name) if ctx.key_taints(name).is_some() => {
            param_element_labels(name, key, ctx.key_taint(name, key), ctx)
        }
        // A parameter passed on whole: its own element under the same key.
        ExprKind::Variable(name) => {
            param_element_labels(name, key, value_taint(arg, ctx, db, file), ctx)
        }
        _ => match crate::expr::assignment::value_key_taints(arg, ctx, db, file) {
            Some(keys) => keys.get(key),
            None => value_taint(arg, ctx, db, file),
        },
    }
}

/// Taint of the child elements of the render array `arg` passes: its keys that don't start with `#`.
fn arg_children_taint(
    arg: &Expr,
    ctx: &FlowState,
    db: &dyn crate::db::MirDatabase,
    file: &str,
) -> Taint {
    use crate::frameworks::drupal::is_child_key;
    match &unwrap_parens(arg).kind {
        ExprKind::Array(elements) => elements
            .iter()
            .filter(|el| match &el.key {
                None => true,
                Some(key) => crate::expr::assignment::literal_key_name(Some(key))
                    .is_none_or(|name| is_child_key(name.as_str())),
            })
            .fold(Taint::NONE, |acc, el| {
                acc | value_taint(el.value(), ctx, db, file)
            }),
        ExprKind::Variable(name) => {
            super::propagation::child_elements_taint(name.trim_start_matches('$'), ctx)
        }
        _ => match crate::expr::assignment::value_key_taints(arg, ctx, db, file) {
            Some(keys) => keys
                .keys
                .iter()
                .filter(|(key, _)| is_child_key(key.as_str()))
                .fold(keys.rest, |acc, (_, taint)| acc | *taint),
            None => value_taint(arg, ctx, db, file),
        },
    }
}
