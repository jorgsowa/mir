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
/// packed nine to a word, none straddling two.
///
/// Kinds that don't fit in the words ([`Taint::SQL_UNQUOTED`], [`Taint::REGEX`], [`Taint::ENV`])
/// live in `extra`, one bit per slot, slot 0 first, each kind [`EXTRA_STRIDE`] bits apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Taint {
    words: [u128; WORDS],
    extra: u128,
}

const KIND_BITS: u32 = 14;
const KIND_MASK: u128 = (1 << KIND_BITS) - 1;
const SLOTS_PER_WORD: u32 = 9;
const WORDS: usize = 3;
pub const MAX_TRACKED_PARAMS: usize = WORDS * SLOTS_PER_WORD as usize - 1;
const EXTRA_STRIDE: u32 = MAX_TRACKED_PARAMS as u32 + 1;
/// The label slot parameters past [`MAX_TRACKED_PARAMS`] share with the last tracked one.
pub const SHARED_PARAM_SLOT: usize = MAX_TRACKED_PARAMS - 1;
const ALL_SLOTS: u128 = (1 << EXTRA_STRIDE) - 1;
/// Slot 0 of each extra kind.
const EXTRA_SOURCE: u128 = 1 | 1 << EXTRA_STRIDE | 1 << (2 * EXTRA_STRIDE);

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
const fn replicate_extra(kinds: Taint) -> u128 {
    (kinds.extra & EXTRA_SOURCE) * ALL_SLOTS
}

/// `kinds` in slot `slot`, the source slot being 0.
const fn in_slot(slot: u32, kinds: Taint) -> Taint {
    let mut words = [0; WORDS];
    words[(slot / SLOTS_PER_WORD) as usize] =
        (kinds.words[0] & KIND_MASK) << ((slot % SLOTS_PER_WORD) * KIND_BITS);
    Taint {
        words,
        extra: (kinds.extra & EXTRA_SOURCE) << slot,
    }
}

/// Kinds held in slot `slot`, the source slot being 0.
const fn slot_kinds(taint: Taint, slot: u32) -> Taint {
    let word = taint.words[(slot / SLOTS_PER_WORD) as usize];
    let mut words = [0; WORDS];
    words[0] = (word >> ((slot % SLOTS_PER_WORD) * KIND_BITS)) & KIND_MASK;
    Taint {
        words,
        extra: (taint.extra >> slot) & EXTRA_SOURCE,
    }
}

const fn kind(bit: u32) -> Taint {
    let mut words = [0; WORDS];
    words[0] = 1 << bit;
    Taint { words, extra: 0 }
}

const fn extra_kind(index: u32) -> Taint {
    Taint {
        words: [0; WORDS],
        extra: 1 << (index * EXTRA_STRIDE),
    }
}

/// Each word of `a` combined with the same word of `b`.
const fn zip_words(a: [u128; WORDS], b: [u128; WORDS], op: u8) -> [u128; WORDS] {
    let mut out = [0; WORDS];
    let mut i = 0;
    while i < WORDS {
        out[i] = match op {
            0 => a[i] & b[i],
            1 => a[i] & !b[i],
            _ => a[i] | b[i],
        };
        i += 1;
    }
    out
}

/// Each word of `a` masked with `mask`, kept (`keep`) or cleared.
const fn mask_words(a: [u128; WORDS], mask: u128, keep: bool) -> [u128; WORDS] {
    let mut out = [0; WORDS];
    let mut i = 0;
    while i < WORDS {
        out[i] = if keep { a[i] & mask } else { a[i] & !mask };
        i += 1;
    }
    out
}

impl Taint {
    pub const NONE: Taint = Taint {
        words: [0; WORDS],
        extra: 0,
    };
    pub const HTML: Taint = kind(0);
    /// Unsafe in SQL: [`Taint::SQL_QUOTED`] and [`Taint::SQL_UNQUOTED`]. Removing it removes both.
    pub const SQL: Taint = Taint {
        words: kind(1).words,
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
        words: {
            let mut words = [0; WORDS];
            words[0] = KIND_MASK;
            words
        },
        extra: EXTRA_SOURCE,
    };

    pub const fn is_empty(self) -> bool {
        let mut i = 0;
        while i < WORDS {
            if self.words[i] != 0 {
                return false;
            }
            i += 1;
        }
        self.extra == 0
    }

    pub const fn intersects(self, other: Taint) -> bool {
        !self.intersection(other).is_empty()
    }

    /// Remove `kinds` from the source slot and every parameter slot.
    pub const fn without(self, kinds: Taint) -> Taint {
        Taint {
            words: mask_words(self.words, replicate_word(kinds.words[0]), false),
            extra: self.extra & !replicate_extra(kinds),
        }
    }

    /// Keep only `kinds` in every slot.
    pub const fn restrict_to(self, kinds: Taint) -> Taint {
        Taint {
            words: mask_words(self.words, replicate_word(kinds.words[0]), true),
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
        let mut words = self.words;
        words[0] &= !KIND_MASK;
        Taint {
            words,
            extra: self.extra & !EXTRA_SOURCE,
        }
    }

    /// Taint from real sources only.
    pub const fn concrete(self) -> Taint {
        let mut words = [0; WORDS];
        words[0] = self.words[0] & KIND_MASK;
        Taint {
            words,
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
            words: zip_words(self.words, other.words, 0),
            extra: self.extra & other.extra,
        }
    }

    pub const fn difference(self, other: Taint) -> Taint {
        Taint {
            words: zip_words(self.words, other.words, 1),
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
            words: zip_words(self.words, rhs.words, 2),
            extra: self.extra | rhs.extra,
        }
    }
}

impl std::ops::BitOrAssign for Taint {
    fn bitor_assign(&mut self, rhs: Taint) {
        *self = *self | rhs;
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
