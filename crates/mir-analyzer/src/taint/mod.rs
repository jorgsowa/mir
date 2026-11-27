/// Taint analysis helpers.
///
/// A value is "tainted" when it originates from user-controlled input
/// (superglobals, request headers, `@taint-source` calls). Taint is tracked
/// per [`Taint`] kind and propagates through assignments, string operations,
/// array access and pass-through builtins; a sanitizer removes only the kinds
/// it neutralizes.
///
/// When data tainted for a sink's kind reaches it, the matching `Tainted*`
/// issue is emitted.
use php_ast::owned::{Expr, ExprKind, StringPart};

use crate::flow_state::FlowState;

/// Set of sink kinds a value is still dangerous for.
///
/// The low [`KIND_BITS`] hold taint from real sources. While a function body
/// is analyzed for its [`TaintSummary`], each of the first
/// [`MAX_TRACKED_PARAMS`] label slots gets its own group of the same width: a
/// parameter's, or a property's, guard's or array element's past the
/// parameters, so a sanitizer applied to it is remembered per label. Slots are
/// packed nine to a word, none straddling the two.
///
/// Kinds that don't fit in the words ([`Taint::SQL_UNQUOTED`], [`Taint::REGEX`], [`Taint::ENV`])
/// live in `extra`, one bit per slot, slot 0 first, each kind [`EXTRA_STRIDE`] bits apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Taint {
    low: u128,
    high: u128,
    extra: u64,
}

const KIND_BITS: u32 = 14;
const KIND_MASK: u128 = (1 << KIND_BITS) - 1;
const SLOTS_PER_WORD: u32 = 9;
pub const MAX_TRACKED_PARAMS: usize = 17;
const EXTRA_STRIDE: u32 = MAX_TRACKED_PARAMS as u32 + 1;
const ALL_SLOTS: u64 = (1 << EXTRA_STRIDE) - 1;
/// Slot 0 of each extra kind.
const EXTRA_SOURCE: u64 = 1 | 1 << EXTRA_STRIDE | 1 << (2 * EXTRA_STRIDE);

/// `kinds` copied into every slot of a word.
const fn replicate_word(kinds: u128) -> u128 {
    let kinds = kinds & KIND_MASK;
    let mut out = 0;
    let mut slot = 0;
    while slot < SLOTS_PER_WORD {
        out |= kinds << (slot * KIND_BITS);
        slot += 1;
    }
    out
}

/// The `extra` bits of every slot for the extra kinds `kinds` holds.
const fn replicate_extra(kinds: Taint) -> u64 {
    (kinds.extra & EXTRA_SOURCE) * ALL_SLOTS
}

/// `kinds` in slot `slot`, the source slot being 0.
const fn in_slot(slot: u32, kinds: Taint) -> Taint {
    let words = kinds.low & KIND_MASK;
    let extra = (kinds.extra & EXTRA_SOURCE) << slot;
    if slot < SLOTS_PER_WORD {
        Taint {
            low: words << (slot * KIND_BITS),
            high: 0,
            extra,
        }
    } else {
        Taint {
            low: 0,
            high: words << ((slot - SLOTS_PER_WORD) * KIND_BITS),
            extra,
        }
    }
}

/// Kinds held in slot `slot`, the source slot being 0.
const fn slot_kinds(taint: Taint, slot: u32) -> Taint {
    let low = if slot < SLOTS_PER_WORD {
        (taint.low >> (slot * KIND_BITS)) & KIND_MASK
    } else {
        (taint.high >> ((slot - SLOTS_PER_WORD) * KIND_BITS)) & KIND_MASK
    };
    Taint {
        low,
        high: 0,
        extra: (taint.extra >> slot) & EXTRA_SOURCE,
    }
}

const fn kind(bit: u32) -> Taint {
    Taint {
        low: 1 << bit,
        high: 0,
        extra: 0,
    }
}

const fn extra_kind(index: u32) -> Taint {
    Taint {
        low: 0,
        high: 0,
        extra: 1 << (index * EXTRA_STRIDE),
    }
}

impl Taint {
    pub const NONE: Taint = Taint {
        low: 0,
        high: 0,
        extra: 0,
    };
    pub const HTML: Taint = kind(0);
    /// Unsafe in SQL: [`Taint::SQL_QUOTED`] and [`Taint::SQL_UNQUOTED`]. Removing it removes both.
    pub const SQL: Taint = Taint {
        low: 1 << 1,
        high: 0,
        extra: 1,
    };
    /// Unsafe inside a quoted SQL literal; quote escaping (`addslashes()`) removes only this.
    pub const SQL_QUOTED: Taint = kind(1);
    /// Unsafe in SQL outside quotes, where escaping quotes doesn't help: `id = $x`.
    pub const SQL_UNQUOTED: Taint = extra_kind(0);
    pub const SHELL: Taint = kind(2);
    pub const HEADER: Taint = kind(3);
    pub const COOKIE: Taint = kind(4);
    pub const FILE: Taint = kind(5);
    pub const UNSERIALIZE: Taint = kind(6);
    pub const EVAL: Taint = kind(7);
    pub const LLM_PROMPT: Taint = kind(8);
    pub const LDAP: Taint = kind(9);
    pub const XPATH: Taint = kind(10);
    /// Any `@taint-sink` kind without a dedicated bit.
    pub const OTHER: Taint = kind(11);
    pub const SSRF: Taint = kind(12);
    pub const CALLABLE: Taint = kind(13);
    pub const REGEX: Taint = extra_kind(1);
    /// Unsafe as a process environment variable's value.
    pub const ENV: Taint = extra_kind(2);
    pub const ALL: Taint = Taint {
        low: KIND_MASK,
        high: 0,
        extra: EXTRA_SOURCE,
    };

    pub const fn is_empty(self) -> bool {
        self.low == 0 && self.high == 0 && self.extra == 0
    }

    pub const fn intersects(self, other: Taint) -> bool {
        self.low & other.low != 0 || self.high & other.high != 0 || self.extra & other.extra != 0
    }

    /// Remove `kinds` from the source slot and every parameter slot.
    pub const fn without(self, kinds: Taint) -> Taint {
        let mask = replicate_word(kinds.low);
        Taint {
            low: self.low & !mask,
            high: self.high & !mask,
            extra: self.extra & !replicate_extra(kinds),
        }
    }

    /// Keep only `kinds` in every slot.
    pub const fn restrict_to(self, kinds: Taint) -> Taint {
        let mask = replicate_word(kinds.low);
        Taint {
            low: self.low & mask,
            high: self.high & mask,
            extra: self.extra & replicate_extra(kinds),
        }
    }

    /// Add `kinds` to every slot that is already tainted.
    pub fn restore(self, kinds: Taint) -> Taint {
        let mut out = self;
        for slot in 0..=MAX_TRACKED_PARAMS as u32 {
            if !slot_kinds(self, slot).is_empty() {
                out |= in_slot(slot, kinds);
            }
        }
        out
    }

    /// Parameter labels only.
    pub const fn labels(self) -> Taint {
        Taint {
            low: self.low & !KIND_MASK,
            high: self.high,
            extra: self.extra & !EXTRA_SOURCE,
        }
    }

    /// Taint from real sources only.
    pub const fn concrete(self) -> Taint {
        Taint {
            low: self.low & KIND_MASK,
            high: 0,
            extra: self.extra & EXTRA_SOURCE,
        }
    }

    /// The label seeded into parameter `index` for summary analysis.
    pub const fn param(index: usize) -> Taint {
        in_slot(index as u32 + 1, Taint::ALL)
    }

    /// This value without parameter `index`'s label.
    pub const fn without_label(self, index: usize) -> Taint {
        self.difference(Taint::param(index))
    }

    /// Kinds of parameter `index`'s label this value still carries.
    pub const fn param_kinds(self, index: usize) -> Taint {
        slot_kinds(self, index as u32 + 1)
    }

    /// `kinds` in label slot `slot`.
    pub const fn label(slot: usize, kinds: Taint) -> Taint {
        in_slot(slot as u32 + 1, kinds)
    }

    /// Every kind of each label slot this value carries.
    pub fn label_slots(self) -> Taint {
        (0..MAX_TRACKED_PARAMS)
            .filter(|slot| !self.param_kinds(*slot).is_empty())
            .fold(Taint::NONE, |acc, slot| acc | Taint::param(slot))
    }

    pub const fn intersection(self, other: Taint) -> Taint {
        Taint {
            low: self.low & other.low,
            high: self.high & other.high,
            extra: self.extra & other.extra,
        }
    }

    pub const fn difference(self, other: Taint) -> Taint {
        Taint {
            low: self.low & !other.low,
            high: self.high & !other.high,
            extra: self.extra & !other.extra,
        }
    }

    /// Quote-escaped: unsafe outside SQL quotes only.
    pub const fn is_sql_quote_escaped(self) -> bool {
        self.intersects(Taint::SQL_UNQUOTED) && !self.intersects(Taint::SQL_QUOTED)
    }
}

impl std::ops::BitOr for Taint {
    type Output = Taint;
    fn bitor(self, rhs: Taint) -> Taint {
        Taint {
            low: self.low | rhs.low,
            high: self.high | rhs.high,
            extra: self.extra | rhs.extra,
        }
    }
}

impl std::ops::BitOrAssign for Taint {
    fn bitor_assign(&mut self, rhs: Taint) {
        self.low |= rhs.low;
        self.high |= rhs.high;
        self.extra |= rhs.extra;
    }
}

mod callbacks;
mod escapers;
mod key_names;
mod objects;
mod propagation;
mod routes;
mod sinks;
mod sources;
mod stored;
mod summaries;
mod templates;
mod thrown;
mod trace;
mod untraced;

pub use self::callbacks::*;
pub use self::escapers::*;
pub use self::key_names::*;
pub use self::objects::*;
pub use self::propagation::*;
pub use self::routes::*;
pub use self::sinks::*;
pub use self::sources::*;
pub use self::stored::*;
pub use self::summaries::*;
pub use self::templates::*;
pub use self::thrown::*;
pub use self::trace::*;
pub use self::untraced::*;
