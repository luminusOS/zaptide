use super::*;

const FLOOR_KEY: &str = "custom_list_id_floor";

impl Archive {
    /// The highest list identifier this device has ever reserved for the
    /// account, or zero.
    pub fn custom_list_id_floor(&self) -> Result<i32> {
        match self.meta(FLOOR_KEY)? {
            None => Ok(0),
            Some(value) => value.parse().map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            }),
        }
    }

    /// Records `id` as reserved. A lower value never replaces a higher one.
    pub fn reserve_custom_list_id(&self, id: i32) -> Result<()> {
        if id > self.custom_list_id_floor()? {
            self.set_meta(FLOOR_KEY, &id.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_archive_has_reserved_nothing() {
        assert_eq!(
            Archive::in_memory()
                .unwrap()
                .custom_list_id_floor()
                .unwrap(),
            0
        );
    }

    #[test]
    fn a_reservation_persists_and_only_ever_rises() {
        let archive = Archive::in_memory().unwrap();
        archive.reserve_custom_list_id(150).unwrap();
        assert_eq!(archive.custom_list_id_floor().unwrap(), 150);
        archive.reserve_custom_list_id(120).unwrap();
        assert_eq!(archive.custom_list_id_floor().unwrap(), 150);
        archive.reserve_custom_list_id(151).unwrap();
        assert_eq!(archive.custom_list_id_floor().unwrap(), 151);
    }

    #[test]
    fn an_unreadable_floor_is_an_error_not_zero() {
        let archive = Archive::in_memory().unwrap();
        archive.set_meta(FLOOR_KEY, "not a number").unwrap();
        assert!(archive.custom_list_id_floor().is_err());
        assert!(archive.reserve_custom_list_id(100).is_err());
    }
}
