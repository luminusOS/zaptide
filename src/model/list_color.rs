/// Colour indices both generations of WhatsApp clients agree on. The
/// legacy palette is `0..=19` and the list-pill palette `0..=21` with `0` and
/// `10` reserved for AI lists.
pub const LIST_COLORS: [i32; 18] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19,
];

/// The index written for each swatch of the colour picker, in display order.
pub const LIST_COLOR_CHOICES: [i32; 8] = [1, 4, 2, 3, 6, 7, 8, 5];

/// The permitted colour that the fewest lists use; the lowest on a tie.
pub fn least_used_color(used: impl IntoIterator<Item = Option<i32>>) -> i32 {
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

/// The swatch that shows `color`, if the picker has one for its palette slot.
pub fn list_color_choice(color: Option<i32>) -> Option<usize> {
    let slot = list_color_slot(color)?;
    LIST_COLOR_CHOICES
        .iter()
        .position(|choice| list_color_slot(Some(*choice)) == Some(slot))
}

/// The swatch of the colour a new list receives when none is chosen.
pub fn default_list_color_choice(used: impl IntoIterator<Item = Option<i32>>) -> usize {
    list_color_choice(Some(least_used_color(used))).unwrap_or(0)
}

pub fn list_color_slot(index: Option<i32>) -> Option<u8> {
    match index? {
        1 | 9 | 18 => Some(0),
        2 | 11 | 19 => Some(1),
        3 | 12 => Some(2),
        4 | 13 => Some(3),
        5 | 14 => Some(4),
        6 | 15 => Some(5),
        7 | 16 => Some(6),
        8 | 17 => Some(7),
        _ => None,
    }
}

pub fn list_color_class(slot: Option<u8>) -> &'static str {
    match slot {
        Some(0) => "zaptide-list-color-0",
        Some(1) => "zaptide-list-color-1",
        Some(2) => "zaptide-list-color-2",
        Some(3) => "zaptide-list-color-3",
        Some(4) => "zaptide-list-color-4",
        Some(5) => "zaptide-list-color-5",
        Some(6) => "zaptide-list-color-6",
        Some(7) => "zaptide-list-color-7",
        _ => "zaptide-list-neutral",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LIST_COLORS, default_list_color_choice, least_used_color, list_color_choice,
        list_color_slot,
    };

    #[test]
    fn first_eight_allocations_use_distinct_palette_slots() {
        let mut used = Vec::new();
        for expected in 1..=8 {
            let color = least_used_color(used.iter().copied().map(Some));
            assert_eq!(color, expected);
            assert_eq!(list_color_slot(Some(color)), Some((expected - 1) as u8));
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
    fn every_stored_colour_of_a_known_slot_selects_its_swatch() {
        for (color, swatch) in [(1, 0), (9, 0), (18, 0), (4, 1), (13, 1), (2, 2), (11, 2)] {
            assert_eq!(list_color_choice(Some(color)), Some(swatch), "{color}");
        }
        for color in LIST_COLORS {
            assert!(list_color_choice(Some(color)).is_some(), "{color}");
        }
        for color in [None, Some(0), Some(10), Some(20), Some(-1)] {
            assert_eq!(list_color_choice(color), None, "{color:?}");
        }
    }

    #[test]
    fn the_default_swatch_is_the_colour_the_worker_would_allocate() {
        assert_eq!(default_list_color_choice([]), 0);
        assert_eq!(default_list_color_choice([Some(1)]), 2);
        assert_eq!(default_list_color_choice([Some(1), Some(2), Some(3)]), 1);
        let all_but_nine = (1..=19).filter(|c| *c != 10 && *c != 9).map(Some);
        assert_eq!(default_list_color_choice(all_but_nine), 0);
    }

    #[test]
    fn picker_follows_board_order_with_existing_palette_tokens() {
        assert_eq!(super::LIST_COLOR_CHOICES, [1, 4, 2, 3, 6, 7, 8, 5]);
        assert_eq!(
            super::LIST_COLOR_CHOICES.map(|color| list_color_slot(Some(color))),
            [
                Some(0),
                Some(3),
                Some(1),
                Some(2),
                Some(5),
                Some(6),
                Some(7),
                Some(4)
            ]
        );
    }

    #[test]
    fn palette_maps_allocated_indices_and_rejects_unknown_values() {
        for (index, expected) in [
            (1, 0),
            (9, 0),
            (18, 0),
            (2, 1),
            (11, 1),
            (19, 1),
            (3, 2),
            (12, 2),
            (4, 3),
            (13, 3),
            (5, 4),
            (14, 4),
            (6, 5),
            (15, 5),
            (7, 6),
            (16, 6),
            (8, 7),
            (17, 7),
        ] {
            assert_eq!(
                list_color_slot(Some(index)),
                Some(expected),
                "index {index}"
            );
        }
        for index in [
            None,
            Some(-1),
            Some(0),
            Some(10),
            Some(20),
            Some(21),
            Some(22),
        ] {
            assert_eq!(list_color_slot(index), None, "index {index:?}");
        }
    }
}
