//! Rules for the name of a custom list, shared by the dialog and the worker.

/// Longest name a new list may have, in characters.
///
/// Provisional: neither the SDK nor WhatsApp documents a limit. Names that
/// already exist and are longer, such as those made on the phone, are kept.
pub const LIST_NAME_LIMIT: usize = 25;

/// Why a name cannot be used for a new list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListNameProblem {
    Empty,
    TooLong,
    Taken,
}

/// The name that is stored and compared.
pub fn normalized(name: &str) -> &str {
    name.trim()
}

/// What is wrong with `name` as the name of a new list, given the names of
/// the lists that already exist or are being created.
pub fn problem<'a>(
    name: &str,
    existing: impl IntoIterator<Item = &'a str>,
) -> Option<ListNameProblem> {
    let name = normalized(name);
    if name.is_empty() {
        return Some(ListNameProblem::Empty);
    }
    if name.chars().count() > LIST_NAME_LIMIT {
        return Some(ListNameProblem::TooLong);
    }
    let wanted = name.to_lowercase();
    existing
        .into_iter()
        .any(|existing| normalized(existing).to_lowercase() == wanted)
        .then_some(ListNameProblem::Taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_name_is_trimmed() {
        assert_eq!(normalized("  Sunday \n"), "Sunday");
        assert_eq!(normalized("Sun day"), "Sun day");
    }

    #[test]
    fn a_blank_name_is_empty() {
        for name in ["", "   ", "\t\n"] {
            assert_eq!(problem(name, []), Some(ListNameProblem::Empty), "{name:?}");
        }
    }

    #[test]
    fn the_limit_counts_characters_after_trimming() {
        assert_eq!(problem(&"a".repeat(25), []), None);
        assert_eq!(problem(&format!("  {}  ", "é".repeat(25)), []), None);
        assert_eq!(problem(&"a".repeat(26), []), Some(ListNameProblem::TooLong));
    }

    #[test]
    fn a_name_is_taken_regardless_of_case_and_surrounding_space() {
        let existing = ["Saturday", "  Friday  "];
        assert_eq!(
            problem(" SATURDAY ", existing),
            Some(ListNameProblem::Taken)
        );
        assert_eq!(problem("friday", existing), Some(ListNameProblem::Taken));
        assert_eq!(problem("Sunday", existing), None);
    }

    #[test]
    fn accents_still_tell_names_apart() {
        assert_eq!(problem("Café", ["Cafe"]), None);
        assert_eq!(problem("CAFÉ", ["café"]), Some(ListNameProblem::Taken));
    }

    #[test]
    fn a_blank_name_is_empty_before_it_can_be_taken() {
        assert_eq!(problem("", [""]), Some(ListNameProblem::Empty));
    }
}
