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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Taint {
    low: u128,
    high: u128,
}

const KIND_BITS: u32 = 14;
const KIND_MASK: u128 = (1 << KIND_BITS) - 1;
const SLOTS_PER_WORD: u32 = 9;
pub const MAX_TRACKED_PARAMS: usize = 17;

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

/// `kinds` in slot `slot`, the source slot being 0.
const fn in_slot(slot: u32, kinds: u128) -> Taint {
    let kinds = kinds & KIND_MASK;
    if slot < SLOTS_PER_WORD {
        Taint {
            low: kinds << (slot * KIND_BITS),
            high: 0,
        }
    } else {
        Taint {
            low: 0,
            high: kinds << ((slot - SLOTS_PER_WORD) * KIND_BITS),
        }
    }
}

/// Kinds held in slot `slot`, the source slot being 0.
const fn slot_kinds(taint: Taint, slot: u32) -> u128 {
    if slot < SLOTS_PER_WORD {
        (taint.low >> (slot * KIND_BITS)) & KIND_MASK
    } else {
        (taint.high >> ((slot - SLOTS_PER_WORD) * KIND_BITS)) & KIND_MASK
    }
}

const fn kind(bit: u32) -> Taint {
    Taint {
        low: 1 << bit,
        high: 0,
    }
}

impl Taint {
    pub const NONE: Taint = Taint { low: 0, high: 0 };
    pub const HTML: Taint = kind(0);
    pub const SQL: Taint = kind(1);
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
    pub const ALL: Taint = Taint {
        low: KIND_MASK,
        high: 0,
    };

    pub const fn is_empty(self) -> bool {
        self.low == 0 && self.high == 0
    }

    pub const fn intersects(self, other: Taint) -> bool {
        self.low & other.low != 0 || self.high & other.high != 0
    }

    /// Remove `kinds` from the source slot and every parameter slot.
    pub const fn without(self, kinds: Taint) -> Taint {
        let mask = replicate_word(kinds.low);
        Taint {
            low: self.low & !mask,
            high: self.high & !mask,
        }
    }

    /// Keep only `kinds` in every slot.
    pub const fn restrict_to(self, kinds: Taint) -> Taint {
        let mask = replicate_word(kinds.low);
        Taint {
            low: self.low & mask,
            high: self.high & mask,
        }
    }

    /// Add `kinds` to every slot that is already tainted.
    pub fn restore(self, kinds: Taint) -> Taint {
        let mut out = self;
        for slot in 0..=MAX_TRACKED_PARAMS as u32 {
            if slot_kinds(self, slot) != 0 {
                out |= in_slot(slot, kinds.low);
            }
        }
        out
    }

    /// Parameter labels only.
    pub const fn labels(self) -> Taint {
        Taint {
            low: self.low & !KIND_MASK,
            high: self.high,
        }
    }

    /// Taint from real sources only.
    pub const fn concrete(self) -> Taint {
        Taint {
            low: self.low & KIND_MASK,
            high: 0,
        }
    }

    /// The label seeded into parameter `index` for summary analysis.
    pub const fn param(index: usize) -> Taint {
        in_slot(index as u32 + 1, KIND_MASK)
    }

    /// This value without parameter `index`'s label.
    pub const fn without_label(self, index: usize) -> Taint {
        self.difference(Taint::param(index))
    }

    /// Kinds of parameter `index`'s label this value still carries.
    pub const fn param_kinds(self, index: usize) -> Taint {
        Taint {
            low: slot_kinds(self, index as u32 + 1),
            high: 0,
        }
    }

    /// `kinds` in label slot `slot`.
    pub const fn label(slot: usize, kinds: Taint) -> Taint {
        in_slot(slot as u32 + 1, kinds.low)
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
        }
    }

    pub const fn difference(self, other: Taint) -> Taint {
        Taint {
            low: self.low & !other.low,
            high: self.high & !other.high,
        }
    }
}

impl std::ops::BitOr for Taint {
    type Output = Taint;
    fn bitor(self, rhs: Taint) -> Taint {
        Taint {
            low: self.low | rhs.low,
            high: self.high | rhs.high,
        }
    }
}

impl std::ops::BitOrAssign for Taint {
    fn bitor_assign(&mut self, rhs: Taint) {
        self.low |= rhs.low;
        self.high |= rhs.high;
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
mod summaries;
mod thrown;
mod trace;

pub use self::callbacks::*;
pub use self::escapers::*;
pub use self::key_names::*;
pub use self::objects::*;
pub use self::propagation::*;
pub use self::routes::*;
pub use self::sinks::*;
pub use self::sources::*;
pub use self::summaries::*;
pub use self::thrown::*;
pub use self::trace::*;
