use super::{Archive, Result};

const KEY: &str = "shared_link_texts";

impl Archive {
    pub(crate) fn shared_link_texts(&self) -> Result<Vec<String>> {
        let Some(value) = self.meta(KEY)? else {
            return Ok(Vec::new());
        };
        serde_json::from_str(&value).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
    }

    pub(crate) fn add_shared_link_text(&self, text: String) -> Result<()> {
        let mut texts = self.shared_link_texts()?;
        texts.push(text);
        let value = serde_json::to_string(&texts)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        self.set_meta(KEY, &value)
    }

    pub(crate) fn remove_shared_link_text(&self, index: usize, expected: &str) -> Result<bool> {
        let mut texts = self.shared_link_texts()?;
        if texts.get(index).is_none_or(|text| text != expected) {
            return Ok(false);
        }
        texts.remove(index);
        let value = serde_json::to_string(&texts)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        self.set_meta(KEY, &value)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_texts_survive_reopening_and_corruption_does_not_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("archive.db");
        {
            let archive = Archive::open_encrypted_for_test(&path, &[42; 32]).unwrap();
            archive
                .add_shared_link_text("synthetic text".into())
                .unwrap();
            archive.add_shared_link_text("second text".into()).unwrap();
        }
        let archive = Archive::open_encrypted_for_test(&path, &[42; 32]).unwrap();
        assert_eq!(
            archive.shared_link_texts().unwrap(),
            ["synthetic text", "second text"]
        );
        assert!(
            archive
                .remove_shared_link_text(0, "synthetic text")
                .unwrap()
        );
        assert_eq!(archive.shared_link_texts().unwrap(), ["second text"]);
        archive.set_meta(KEY, "{invalid").unwrap();
        assert!(archive.add_shared_link_text("third".into()).is_err());
        assert_eq!(archive.meta(KEY).unwrap().as_deref(), Some("{invalid"));
    }

    #[test]
    fn removal_does_not_delete_a_different_link_after_the_list_changes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("archive.db");
        let archive = Archive::open_encrypted_for_test(&path, &[42; 32]).unwrap();
        archive.add_shared_link_text("first".into()).unwrap();
        archive.add_shared_link_text("second".into()).unwrap();
        assert!(archive.remove_shared_link_text(0, "first").unwrap());
        assert!(!archive.remove_shared_link_text(0, "first").unwrap());
        assert_eq!(archive.shared_link_texts().unwrap(), ["second"]);
    }

    #[test]
    fn shared_texts_are_isolated_between_account_archives() {
        let directory = tempfile::tempdir().unwrap();
        let first_path = directory.path().join("first.db");
        let second_path = directory.path().join("second.db");
        {
            let first = Archive::open_encrypted_for_test(&first_path, &[41; 32]).unwrap();
            let second = Archive::open_encrypted_for_test(&second_path, &[42; 32]).unwrap();
            first.add_shared_link_text("first account".into()).unwrap();
            second
                .add_shared_link_text("second account".into())
                .unwrap();
        }
        let first = Archive::open_encrypted_for_test(&first_path, &[41; 32]).unwrap();
        let second = Archive::open_encrypted_for_test(&second_path, &[42; 32]).unwrap();
        assert_eq!(first.shared_link_texts().unwrap(), ["first account"]);
        assert_eq!(second.shared_link_texts().unwrap(), ["second account"]);
    }
}
