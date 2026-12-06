use super::*;

const FLOOR_KEY: &str = "custom_list_id_floor";
const RECOVERY_KEY: &str = "custom_lists_recovery";

/// How the last snapshot request for the account's lists ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecoveryOutcome {
    #[default]
    Never,
    /// Recorded before the request starts, so an interrupted run still counts.
    Started,
    Complete,
    Incomplete,
    /// The server refuses the collection. Asking again gets the same answer.
    Refused,
    Failed,
}

impl RecoveryOutcome {
    const fn code(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Started => "started",
            Self::Complete => "complete",
            Self::Incomplete => "incomplete",
            Self::Refused => "refused",
            Self::Failed => "failed",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        [
            Self::Never,
            Self::Started,
            Self::Complete,
            Self::Incomplete,
            Self::Refused,
            Self::Failed,
        ]
        .into_iter()
        .find(|outcome| outcome.code() == code)
    }
}

/// What this device has already asked the server for to recover the lists.
/// It holds counts, a time and an outcome code, never a name or an identifier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListRecovery {
    pub attempts: u32,
    /// Unix seconds of the last attempt, zero when there was none.
    pub last: u64,
    pub outcome: RecoveryOutcome,
}

impl ListRecovery {
    fn encode(self) -> String {
        format!(
            "attempts={};last={};outcome={}",
            self.attempts,
            self.last,
            self.outcome.code()
        )
    }

    fn decode(value: &str) -> Option<Self> {
        let mut fields = value.split(';');
        let attempts = fields.next()?.strip_prefix("attempts=")?.parse().ok()?;
        let last = fields.next()?.strip_prefix("last=")?.parse().ok()?;
        let outcome = RecoveryOutcome::from_code(fields.next()?.strip_prefix("outcome=")?)?;
        if (attempts == 0 && (last != 0 || outcome != RecoveryOutcome::Never))
            || (attempts != 0 && (last == 0 || outcome == RecoveryOutcome::Never))
        {
            return None;
        }
        fields.next().is_none().then_some(Self {
            attempts,
            last,
            outcome,
        })
    }
}

impl Archive {
    /// The recovery record of the account, or the empty one. An unreadable
    /// record is an error: recovery must fail closed rather than start over.
    pub fn list_recovery(&self) -> Result<ListRecovery> {
        match self.meta(RECOVERY_KEY)? {
            None => Ok(ListRecovery::default()),
            Some(value) => ListRecovery::decode(&value).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    "unreadable list recovery record".into(),
                )
            }),
        }
    }

    pub fn set_list_recovery(&self, recovery: ListRecovery) -> Result<()> {
        self.set_meta(RECOVERY_KEY, &recovery.encode())
    }

    pub(crate) fn list_recovery_archive_counts(&self) -> Result<[i64; 6]> {
        self.connection.query_row(
            "SELECT COUNT(*), COUNT(CASE WHEN pinned != 0 THEN 1 END),
                    COUNT(muted_until), COUNT(CASE WHEN archived != 0 THEN 1 END),
                    (SELECT COUNT(*) FROM messages),
                    (SELECT COUNT(*) FROM messages WHERE kind = 'call')
             FROM chats",
            [],
            |row| {
                Ok([
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ])
            },
        )
    }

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

    #[test]
    fn a_fresh_archive_has_no_recovery_history() {
        assert_eq!(
            Archive::in_memory().unwrap().list_recovery().unwrap(),
            ListRecovery::default()
        );
    }

    #[test]
    fn a_recovery_record_round_trips_for_every_outcome() {
        let archive = Archive::in_memory().unwrap();
        for outcome in [
            RecoveryOutcome::Started,
            RecoveryOutcome::Complete,
            RecoveryOutcome::Incomplete,
            RecoveryOutcome::Refused,
            RecoveryOutcome::Failed,
        ] {
            let record = ListRecovery {
                attempts: 2,
                last: 1_800_000_123,
                outcome,
            };
            archive.set_list_recovery(record).unwrap();
            assert_eq!(archive.list_recovery().unwrap(), record);
        }
    }

    #[test]
    fn the_recovery_record_holds_only_counts_a_time_and_a_code() {
        let archive = Archive::in_memory().unwrap();
        archive
            .set_list_recovery(ListRecovery {
                attempts: 1,
                last: 42,
                outcome: RecoveryOutcome::Started,
            })
            .unwrap();
        assert_eq!(
            archive.meta(RECOVERY_KEY).unwrap().as_deref(),
            Some("attempts=1;last=42;outcome=started")
        );
    }

    #[test]
    fn an_unreadable_recovery_record_is_an_error_not_a_fresh_start() {
        let archive = Archive::in_memory().unwrap();
        for value in [
            "",
            "attempts=x;last=1;outcome=failed",
            "attempts=1;last=1;outcome=unknown",
            "attempts=1;last=1",
            "attempts=1;last=1;outcome=failed;extra=1",
            "attempts=0;last=1;outcome=failed",
            "attempts=1;last=0;outcome=started",
        ] {
            archive.set_meta(RECOVERY_KEY, value).unwrap();
            assert!(archive.list_recovery().is_err(), "{value:?}");
        }
    }
}
