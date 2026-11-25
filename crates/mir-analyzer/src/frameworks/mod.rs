//! Knowledge of one framework's functions, which applies only to code written for it.
//!
//! A rule keyed on a function name (WordPress's `esc_html()`, Laravel's `e()`) would misread a
//! same-named function of another program, so it runs only while its framework is active: named
//! in the config's `<frameworks>`, or, without that, detected from marker text in a file the
//! session holds. Rules keyed on a
//! framework class need no gate: the class only appears in code that uses the framework.

use crate::db::MirDatabase;

pub(crate) mod controller_access;
pub(crate) mod laravel;
pub(crate) mod wordpress;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Framework {
    WordPress,
    Laravel,
}

impl Framework {
    pub const ALL: [Framework; 2] = [Framework::WordPress, Framework::Laravel];

    /// The name used in the config, case-insensitive.
    pub fn from_name(name: &str) -> Option<Framework> {
        Framework::ALL
            .into_iter()
            .find(|f| f.name().eq_ignore_ascii_case(name))
    }

    pub fn name(self) -> &'static str {
        match self {
            Framework::WordPress => "wordpress",
            Framework::Laravel => "laravel",
        }
    }

    const fn bit(self) -> u8 {
        1 << self as u8
    }

    /// Text only code written for this framework contains.
    fn markers(self) -> &'static [&'static str] {
        match self {
            // `defined('ABSPATH')` guards nearly every plugin and theme file.
            Framework::WordPress => &[
                "add_action(",
                "add_filter(",
                "Plugin Name:",
                "Theme Name:",
                "ABSPATH",
            ],
            Framework::Laravel => &["Illuminate\\"],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FrameworkSet(u8);

impl FrameworkSet {
    pub const EMPTY: FrameworkSet = FrameworkSet(0);
    const ALL: FrameworkSet = FrameworkSet((1 << Framework::ALL.len()) - 1);

    pub fn with(self, framework: Framework) -> FrameworkSet {
        FrameworkSet(self.0 | framework.bit())
    }

    pub fn contains(self, framework: Framework) -> bool {
        self.0 & framework.bit() != 0
    }

    pub(crate) fn bits(self) -> u8 {
        self.0
    }

    pub(crate) fn from_bits(bits: u8) -> FrameworkSet {
        FrameworkSet(bits)
    }
}

impl FromIterator<Framework> for FrameworkSet {
    fn from_iter<I: IntoIterator<Item = Framework>>(iter: I) -> Self {
        iter.into_iter()
            .fold(FrameworkSet::EMPTY, FrameworkSet::with)
    }
}

/// Frameworks whose marker text `text` contains, in one pass over it.
pub(crate) fn frameworks_in(text: &str) -> FrameworkSet {
    static MARKERS: std::sync::LazyLock<(aho_corasick::AhoCorasick, Vec<Framework>)> =
        std::sync::LazyLock::new(|| {
            let (patterns, owners): (Vec<&str>, Vec<Framework>) = Framework::ALL
                .into_iter()
                .flat_map(|f| f.markers().iter().map(move |m| (*m, f)))
                .unzip();
            let matcher = aho_corasick::AhoCorasick::new(patterns).expect("valid marker patterns");
            (matcher, owners)
        });
    let (matcher, owners) = &*MARKERS;
    let mut found = FrameworkSet::EMPTY;
    for m in matcher.find_iter(text) {
        found = found.with(owners[m.pattern().as_usize()]);
        if found == FrameworkSet::ALL {
            break;
        }
    }
    found
}

/// Whether rules for `framework` apply in this workspace.
pub(crate) fn active(db: &dyn MirDatabase, framework: Framework) -> bool {
    db.frameworks().contains(framework)
}
