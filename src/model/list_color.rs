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
    use super::list_color_slot;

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
