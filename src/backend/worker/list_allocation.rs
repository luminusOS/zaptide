//! Identifier, colour and position of a new custom list.
//!
//! The SDK upserts a label by its identifier and neither allocates nor
//! reserves one, so an identifier is chosen here and never reused.

/// New lists never use an identifier below this. Predefined labels of a
/// business account can have low positive identifiers that the SDK's view of
/// custom lists does not show, so the range is left to them. Unverified.
pub(super) const MIN_NEW_LIST_ID: i32 = 100;

/// Colour indices both generations of WhatsApp clients agree on. The
/// legacy palette is `0..=19` and the list-pill palette `0..=21` with `0` and
/// `10` reserved for AI lists.
pub(super) const LIST_COLORS: [i32; 18] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19,
];

/// The identifier of the next list, or `None` when the range is used up.
///
/// It is above every canonical positive decimal identifier shown, above
/// `reserved_floor` and at least [`MIN_NEW_LIST_ID`]. Identifiers that are not
/// canonical, such as system labels or `0100`, do not raise the maximum but
/// still count as occupied under any spelling that parses to a number.
pub(super) fn next_list_id<'a>(
    shown: impl IntoIterator<Item = &'a str>,
    reserved_floor: i32,
) -> Option<i32> {
    let mut highest = reserved_floor.max(MIN_NEW_LIST_ID - 1);
    let mut occupied = Vec::new();
    for id in shown {
        let Ok(number) = id.parse::<i32>() else {
            continue;
        };
        occupied.push(number);
        if number > 0 && number.to_string() == id {
            highest = highest.max(number);
        }
    }
    let mut candidate = highest.checked_add(1)?;
    while occupied.contains(&candidate) {
        candidate = candidate.checked_add(1)?;
    }
    Some(candidate)
}

/// The permitted colour that the fewest lists use; the lowest on a tie.
pub(super) fn least_used_color(used: impl IntoIterator<Item = Option<i32>>) -> i32 {
    let mut counts = LIST_COLORS.map(|color| (color, 0_usize));
    for color in used.into_iter().flatten() {
        if let Some((_, count)) = counts.iter_mut().find(|(candidate, _)| *candidate == color) {
            *count += 1;
        }
    }
    counts
        .into_iter()
        .min_by_key(|(color, count)| (*count, *color))
        .map_or(LIST_COLORS[0], |(color, _)| color)
}

/// The position after the last list that has one, or `None` when no list has
/// a position or the range is used up.
pub(super) fn next_order_index(shown: impl IntoIterator<Item = Option<i32>>) -> Option<i32> {
    shown.into_iter().flatten().max()?.checked_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_identifier_leaves_the_low_range_alone() {
        assert_eq!(next_list_id([], 0), Some(100));
        assert_eq!(next_list_id(["1", "7", "99"], 0), Some(100));
    }

    #[test]
    fn the_next_identifier_follows_the_highest_decimal_one() {
        assert_eq!(next_list_id(["100", "250", "17"], 0), Some(251));
    }

    #[test]
    fn system_and_unusual_identifiers_do_not_raise_the_maximum() {
        assert_eq!(
            next_list_id(["-1004", "abc", "+500", "0600", "1e3", " 700", "7"], 0),
            Some(100)
        );
    }

    #[test]
    fn an_identifier_in_any_decimal_spelling_is_occupied() {
        assert_eq!(next_list_id(["0100"], 0), Some(101));
        assert_eq!(next_list_id(["0100", "0101", "99"], 0), Some(102));
    }

    #[test]
    fn the_persisted_floor_keeps_a_deleted_identifier_from_returning() {
        assert_eq!(next_list_id(["150"], 400), Some(401));
        assert_eq!(next_list_id(["150"], 10), Some(151));
    }

    #[test]
    fn the_range_ends_at_i32_max_without_wrapping() {
        assert_eq!(next_list_id(["2147483646"], 0), Some(i32::MAX));
        assert_eq!(next_list_id(["2147483647"], 0), None);
        assert_eq!(next_list_id([], i32::MAX), None);
    }

    #[test]
    fn first_eight_allocations_use_distinct_palette_slots() {
        let mut used = Vec::new();
        for expected in 1..=8 {
            let color = least_used_color(used.iter().copied().map(Some));
            assert_eq!(color, expected);
            assert_eq!(
                crate::model::list_color::list_color_slot(Some(color)),
                Some((expected - 1) as u8)
            );
            used.push(color);
        }
    }

    #[test]
    fn colours_stay_in_the_range_both_palettes_share() {
        assert_eq!(LIST_COLORS.len(), 18);
        assert!(LIST_COLORS.iter().all(|c| (1..=19).contains(c) && *c != 10));
        assert_eq!(least_used_color([]), 1);
    }

    #[test]
    fn the_least_used_colour_wins_and_the_lowest_breaks_ties() {
        let used = (1..=19).filter(|c| *c != 10 && *c != 4).map(Some);
        assert_eq!(least_used_color(used), 4);
        assert_eq!(least_used_color([Some(1), Some(1), Some(2)]), 3);
        assert_eq!(least_used_color([Some(1), Some(2)]), 3);
    }

    #[test]
    fn colours_outside_the_range_are_not_counted_and_never_chosen() {
        assert_eq!(
            least_used_color([Some(0), Some(10), Some(20), Some(21), None, Some(-3)]),
            1
        );
    }

    #[test]
    fn the_new_list_goes_after_the_last_positioned_one() {
        assert_eq!(
            next_order_index([Some(3), None, Some(9), Some(4)]),
            Some(10)
        );
        assert_eq!(next_order_index([Some(0)]), Some(1));
    }

    #[test]
    fn no_position_is_chosen_when_none_exists_or_the_range_ends() {
        assert_eq!(next_order_index([None, None]), None);
        assert_eq!(next_order_index([]), None);
        assert_eq!(next_order_index([Some(i32::MAX)]), None);
    }
}
