//! Path-safety checks shared by everything that turns a name into a path.

use std::path::{Component, Path};

/// Is `name` a single, ordinary path component?
///
/// Table names become directory names and row filenames become files inside
/// them, so a separator or a `..` component is never legitimate in either —
/// `path.join()` would follow it out of the database. Backtick-quoted
/// identifiers carry their contents through verbatim, which is how
/// ``INSERT INTO `../other` (…)`` once wrote a row file outside the database.
///
/// The table-name and filename checks each held their own copy of this
/// predicate. One copy, two callers, which keep their own error wording.
pub fn is_plain_component(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}
