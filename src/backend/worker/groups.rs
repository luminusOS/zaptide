use super::*;

impl Worker {
    pub(super) fn request_group_info(&mut self, id: &str, force: bool) {
        if force {
            self.group_info.group_info_requested.remove(id);
        } else {
            let known = self.archive.chat(id).ok().flatten().is_some_and(|chat| {
                chat.name != fallback_name(id) && !chat.participants.is_empty()
            });
            if known {
                return;
            }
        }
        if !self.group_info.group_info_requested.insert(id.to_owned()) {
            return;
        }
        if force {
            self.group_info.group_info_queue.push_front(id.to_owned());
        } else {
            self.group_info.group_info_queue.push_back(id.to_owned());
        }
    }

    /// Names every participating group with one `participating` query, so
    /// groups whose history arrived without a subject do not wait for the
    /// per-group metadata queue, which is not kept across restarts.
    pub(super) fn fetch_group_names(&self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let commands = self.commands.clone();
        let generation = self.session_generation;
        tokio::spawn(async move {
            let query = async {
                client
                    .groups()
                    .list_participating()
                    .await
                    .map(|groups| {
                        groups
                            .into_iter()
                            .map(|group| (group.id.to_non_ad_string(), group.subject))
                            .collect()
                    })
                    .map_err(|_| ())
            };
            complete_group_names(Duration::from_secs(30), generation, &commands, query).await;
        });
    }

    /// Renames known group chats to their current subjects.
    pub(super) fn apply_group_names(&mut self, names: Vec<(ChatId, String)>) {
        for (id, name) in names {
            if !id.ends_with("@g.us") || name.trim().is_empty() {
                continue;
            }
            self.group_info
                .pending_names
                .insert(id.clone(), name.clone());
            if self
                .archive
                .chat(&id)
                .ok()
                .flatten()
                .is_some_and(|chat| chat.name != name)
                && self.archive.rename_chat(&id, &name).is_ok()
            {
                self.emit_chat(&id);
            }
        }
    }

    pub(super) fn group_retry_delay(tries: u32) -> Duration {
        Duration::from_secs(30 * 2u64.pow(tries.saturating_sub(1).min(5)))
            .min(Duration::from_secs(600))
    }

    /// Sends a limited number of group metadata requests per tick.
    pub(super) fn pump_group_info(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = {
            let (due, later): (Vec<_>, Vec<_>) =
                std::mem::take(&mut self.group_info.group_info_retry)
                    .into_iter()
                    .partition(|(at, _)| *at <= now);
            self.group_info.group_info_retry = later;
            due.into_iter().map(|(_, id)| id).collect()
        };
        for id in due {
            if self.group_info.group_info_requested.insert(id.clone()) {
                self.group_info.group_info_queue.push_back(id);
            }
        }
        for _ in 0..2 {
            let Some(id) = self.group_info.group_info_queue.pop_front() else {
                return;
            };
            self.query_group_info(&id);
        }
    }

    /// Schedules metadata retry with backoff, or stops on permanent failure.
    pub(super) fn handle_failed_group(&mut self, chat: String, permanent: bool) {
        self.group_info.group_info_requested.remove(&chat);
        if permanent {
            self.group_info.group_info_tries.remove(&chat);
        } else {
            let tries = self
                .group_info
                .group_info_tries
                .entry(chat.clone())
                .or_insert(0);
            *tries += 1;
            if *tries <= 7 {
                self.group_info
                    .group_info_retry
                    .push((Instant::now() + Self::group_retry_delay(*tries), chat));
            }
        }
    }

    pub(super) fn query_group_info(&mut self, id: &str) {
        let (Some(client), Some(jid)) = (self.client.clone(), Self::jid_of(id)) else {
            // Requeue until the link is available.
            self.group_info.group_info_requested.remove(id);
            let tries = self
                .group_info
                .group_info_tries
                .entry(id.to_owned())
                .or_insert(0);
            *tries += 1;
            self.group_info.group_info_retry.push((
                Instant::now() + Self::group_retry_delay(*tries),
                id.to_owned(),
            ));
            return;
        };
        let commands = self.commands.clone();
        let chat = id.to_owned();
        let me: Vec<String> = [self.identity.me_pn.clone(), self.identity.me_lid.clone()]
            .into_iter()
            .flatten()
            .collect();
        let lids = self.identity.lid_to_pn.clone();
        let session_generation = self.session_generation;
        tokio::spawn(async move {
            match client.groups().fetch_metadata(&jid).await {
                Ok(metadata) => {
                    let canonical = |jid: &Jid| -> String {
                        if jid.is_lid()
                            && let Some(pn) = lids.get(jid.user_base())
                        {
                            return format!("{pn}@s.whatsapp.net");
                        }
                        jid.to_non_ad_string()
                    };
                    let mut participants = Vec::new();
                    let mut admin = false;
                    for participant in &metadata.participants {
                        let id = participant
                            .phone_number
                            .as_ref()
                            .map(canonical)
                            .unwrap_or_else(|| canonical(&participant.jid));
                        let mine = me.contains(&id)
                            || participant
                                .lid
                                .as_ref()
                                .is_some_and(|lid| me.contains(&lid.to_non_ad_string()))
                            || me.contains(&participant.jid.to_non_ad_string());
                        if mine && participant.is_admin() {
                            admin = true;
                        }
                        participants.push(id);
                    }
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::GroupInfo {
                            admin,
                            chat,
                            name: metadata
                                .subject
                                .clone()
                                .filter(|subject| !subject.is_empty()),
                            participants,
                            read_only: metadata.is_announcement && !admin,
                            // GroupEphemeralSettings carries a trigger mode, not a
                            // timestamp; a zero setting timestamp keeps later
                            // authoritative updates (protocol messages) able to
                            // override the value fetched here.
                            ephemeral_expiration: metadata
                                .ephemeral
                                .as_ref()
                                .and_then(|value| value.expiration),
                            ephemeral_setting_timestamp: None,
                        },
                    }
                    .send(&commands);
                }
                Err(error) => {
                    let permanent = failures::group_lookup_is_final(&error);
                    log::warn!("could not fetch group metadata");
                    let _ = Completion {
                        generation: session_generation,
                        done: Done::GroupInfoFailed { chat, permanent },
                    }
                    .send(&commands);
                }
            }
        });
    }
}

async fn complete_group_names(
    timeout: Duration,
    generation: u64,
    commands: &mpsc::UnboundedSender<Command>,
    query: impl std::future::Future<Output = Result<Vec<(ChatId, Option<String>)>, ()>>,
) {
    let names = match tokio::time::timeout(timeout, query).await {
        Ok(Ok(groups)) => groups
            .into_iter()
            .filter_map(|(id, subject)| {
                let subject = subject.filter(|subject| !subject.trim().is_empty())?;
                Some((id, subject))
            })
            .collect(),
        _ => {
            log::warn!("could not list participating groups");
            return;
        }
    };
    let _ = Completion {
        generation,
        done: Done::GroupNames { names },
    }
    .send(commands);
}

#[cfg(test)]
mod group_names_tests {
    use super::*;

    #[tokio::test]
    async fn completion_contains_only_named_groups_and_its_session() {
        let (commands, mut inbox) = mpsc::unbounded_channel();
        let groups = vec![
            ("120363000000000001@g.us".into(), Some("Synthetic".into())),
            ("120363000000000002@g.us".into(), None),
            ("120363000000000003@g.us".into(), Some("  ".into())),
        ];
        complete_group_names(Duration::from_secs(1), 17, &commands, async { Ok(groups) }).await;
        match inbox.try_recv().unwrap() {
            Command::Completed(Completion {
                generation,
                done: Done::GroupNames { names },
            }) => {
                assert_eq!(generation, 17);
                assert_eq!(
                    names,
                    vec![("120363000000000001@g.us".into(), "Synthetic".into())]
                );
            }
            other => panic!("unexpected completion: {other:?}"),
        }
    }

    #[tokio::test]
    async fn failed_or_timed_out_group_query_does_not_send_completion() {
        let (commands, mut inbox) = mpsc::unbounded_channel();
        complete_group_names(Duration::from_secs(1), 1, &commands, async { Err(()) }).await;
        complete_group_names(Duration::ZERO, 1, &commands, std::future::pending()).await;
        assert!(inbox.try_recv().is_err());
    }
}
