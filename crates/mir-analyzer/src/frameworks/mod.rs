//! Knowledge of one framework's functions, which applies only to code written for it.
//!
//! A rule keyed on a function name (WordPress's `esc_html()`, Laravel's `e()`) would misread a
//! same-named function of another program, so it runs only while its framework is active: named
//! in the config's `<frameworks>`, or, without that, detected from marker text in a file the
//! session holds. Rules keyed on a
//! framework class need no gate: the class only appears in code that uses the framework.

use crate::db::MirDatabase;

pub(crate) mod container;
pub(crate) mod controller_access;
pub(crate) mod drupal;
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

/// The frameworks each ingested file marks, kept so a file's edit or removal withdraws its marks.
#[derive(Default)]
pub(crate) struct FrameworkMarks {
    by_file: rustc_hash::FxHashMap<std::sync::Arc<str>, FrameworkSet>,
    files_per_framework: [u32; Framework::ALL.len()],
}

impl FrameworkMarks {
    /// Record that `path` now marks `found`; returns the frameworks any file marks.
    pub(crate) fn set(&mut self, path: &std::sync::Arc<str>, found: FrameworkSet) -> FrameworkSet {
        let old = if found == FrameworkSet::EMPTY {
            self.by_file.remove(path)
        } else {
            self.by_file.insert(path.clone(), found)
        };
        self.count(old.unwrap_or(FrameworkSet::EMPTY), found)
    }

    /// Forget `path`'s marks; returns the frameworks any remaining file marks.
    pub(crate) fn remove(&mut self, path: &str) -> FrameworkSet {
        let old = self.by_file.remove(path).unwrap_or(FrameworkSet::EMPTY);
        self.count(old, FrameworkSet::EMPTY)
    }

    fn count(&mut self, old: FrameworkSet, new: FrameworkSet) -> FrameworkSet {
        let mut union = FrameworkSet::EMPTY;
        for (i, framework) in Framework::ALL.into_iter().enumerate() {
            let files = &mut self.files_per_framework[i];
            if old.contains(framework) {
                *files -= 1;
            }
            if new.contains(framework) {
                *files += 1;
            }
            if *files > 0 {
                union = union.with(framework);
            }
        }
        union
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_follow_edits_and_removals() {
        let mut marks = FrameworkMarks::default();
        let (plugin, theme) = (
            std::sync::Arc::from("plugin.php"),
            std::sync::Arc::from("theme.php"),
        );
        let wp = FrameworkSet::EMPTY.with(Framework::WordPress);
        assert_eq!(marks.set(&plugin, wp), wp);
        assert_eq!(marks.set(&theme, wp), wp);
        assert_eq!(marks.remove("plugin.php"), wp);
        assert_eq!(marks.set(&theme, FrameworkSet::EMPTY), FrameworkSet::EMPTY);
        assert_eq!(marks.remove("theme.php"), FrameworkSet::EMPTY);
    }
}
