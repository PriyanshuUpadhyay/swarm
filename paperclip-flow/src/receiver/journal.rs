use super::{BAD_SIGNATURE_INTERVAL, Event, EventResult, Source, trigger::clear_waking};
use crate::{
    flow_event::{EVENTS_FILE, Line, read_line},
    invalid, needs,
    resolve::{self, Delivery},
};
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{self, BufReader, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

pub(super) struct Journal {
    state: PathBuf,
    file: Option<File>,
    seen: HashSet<Delivery>,
    last_bad_signature: Option<u64>,
    items: HashMap<String, Binding>,
    unknown: HashMap<Delivery, Event>,
    pending_needs: HashSet<Delivery>,
    resolved: HashSet<Delivery>,
}

#[derive(Clone)]
pub(super) enum Binding {
    Uncertain(Delivery),
    Run { routine: String, issue: String },
}

impl Journal {
    pub(super) fn open(state: &Path) -> io::Result<Self> {
        let path = state.join(EVENTS_FILE);
        let file = match OpenOptions::new().read(true).append(true).open(path) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };

        let mut journal = Self {
            state: state.into(),
            file: None,
            seen: HashSet::new(),
            last_bad_signature: None,
            items: HashMap::new(),
            unknown: HashMap::new(),
            pending_needs: HashSet::new(),
            resolved: HashSet::new(),
        };
        let Some(mut file) = file else {
            return Ok(journal);
        };

        let mut incomplete = HashMap::new();
        let mut reader = BufReader::new(&mut file);
        let mut line = Vec::new();
        let mut start = 0;
        loop {
            match read_line(&mut reader, &mut line)? {
                Line::End => break,
                Line::Partial => {
                    reader.get_mut().set_len(start)?;
                    reader.get_mut().sync_all()?;
                    break;
                }
                Line::Complete => start += line.len() as u64,
            }

            let event: Event = serde_json::from_slice(&line)
                .map_err(|_| invalid("invalid complete event journal line"))?;
            journal.apply(&event)?;

            if let Some(key) = delivery_key(&event) {
                if event.result == EventResult::Waking {
                    incomplete.insert(key, event);
                } else if event.result != EventResult::Duplicate {
                    incomplete.remove(&key);
                }
            }
        }

        journal.file = Some(file);
        let mut incomplete = incomplete.into_values().collect::<Vec<_>>();
        incomplete.sort_by_key(|event| (event.at_unix_secs, delivery_key(event)));
        for mut event in incomplete {
            event.result = EventResult::WakeUnknown;
            event.error = Some("wake outcome unknown after receiver restart".into());
            clear_waking(&mut event);
            journal.append(&event)?;
        }
        Ok(journal)
    }

    pub(super) fn next_bad_signature(&self, now: u64) -> Option<Instant> {
        let last = self.last_bad_signature?;
        // Disk times have whole seconds, so wait out the remaining fraction too.
        let remaining =
            (BAD_SIGNATURE_INTERVAL.as_secs() + 1).saturating_sub(now.saturating_sub(last));
        (remaining != 0).then(|| Instant::now() + Duration::from_secs(remaining))
    }

    pub(super) fn has_delivery(&self, event: &Event) -> bool {
        delivery_key(event).is_some_and(|key| self.seen.contains(&key))
    }

    pub(super) fn binding(&self, event: &Event) -> Option<Binding> {
        self.items.get(event.item_key.as_deref()?).cloned()
    }

    pub(super) fn append(&mut self, event: &Event) -> io::Result<()> {
        let missing = self.file.is_none();
        if missing {
            self.file = Some(
                OpenOptions::new()
                    .create_new(true)
                    .append(true)
                    .mode(0o600)
                    .open(self.state.join(EVENTS_FILE))?,
            );
        }

        let file = self.file.as_mut().expect("journal file is open");
        let mut line = serde_json::to_vec(event).map_err(io::Error::other)?;
        line.push(b'\n');

        if file.write(&line)? != line.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        file.sync_all()?;
        if missing {
            File::open(&self.state)?.sync_all()?;
        }

        self.apply(event)
    }

    pub(super) fn flush_needs(&mut self, deadline: std::time::Instant) -> io::Result<()> {
        while let Some(key) = self.pending_needs.iter().next().cloned() {
            let event = &self.unknown[&key];
            let entry = needs::Entry::new(
                "",
                &key.run_id(),
                needs::WAKE_UNKNOWN,
                "Paperclip did not confirm this wake",
                event.at_unix_secs,
            );
            needs::upsert_until(&self.state, entry, deadline)?;
            self.pending_needs.remove(&key);
        }
        Ok(())
    }

    pub(super) fn resolve(&mut self, request: &resolve::Request) -> io::Result<bool> {
        let key = &request.delivery;
        if self.resolved.contains(key) {
            return Ok(true);
        }
        let Some(event) = self.unknown.get(key) else {
            return Ok(false);
        };
        // Replay can contain a later reservation for the same item than this unknown row.
        if !matches!(self.binding(event), Some(Binding::Uncertain(ref current)) if current == key) {
            return Ok(false);
        }

        let mut event = event.clone();
        event.at_unix_secs = request.at;

        match &request.offer {
            resolve::Verified::NoRun => {
                event.result = EventResult::WakeFailed;
                event.error = Some("resolved by owner: no run started".into());
            }

            resolve::Verified::RunStarted {
                routine_run_id,
                issue_id,
            } => {
                event.result = EventResult::RunStarted;
                event.routine_run_id = Some(routine_run_id.clone());
                event.issue_id = Some(issue_id.clone());
                event.error = None;
            }
        }

        self.append(&event)?;
        Ok(true)
    }

    fn mark_resolved(&mut self, key: Delivery) {
        if self.unknown.remove(&key).is_some() {
            self.pending_needs.remove(&key);
            self.resolved.insert(key);
        }
    }

    fn apply(&mut self, event: &Event) -> io::Result<()> {
        let key = delivery_key(event);
        if event.verified != key.is_some() {
            return Err(invalid("event journal verification and delivery disagree"));
        }

        if event.result == EventResult::BadSignature && event.source == Source::Linear {
            self.last_bad_signature = Some(event.at_unix_secs);
        }
        if let Some(key) = &key {
            self.seen.insert(key.clone());
        }

        match event.result {
            EventResult::Waking | EventResult::RunStarted => {
                let delivery = key.ok_or_else(|| invalid("wake has no verified delivery"))?;
                let item = event
                    .item_key
                    .as_ref()
                    .ok_or_else(|| invalid("wake has no item"))?;

                let binding = if event.result == EventResult::RunStarted {
                    let run = |id: Option<&str>| {
                        id.filter(|id| crate::paperclip::path_id(id).is_ok())
                            .map(str::to_owned)
                            .ok_or_else(|| invalid("wake result has no valid linked ID"))
                    };
                    let binding = Binding::Run {
                        routine: run(event.routine_run_id.as_deref())?,
                        issue: run(event.issue_id.as_deref())?,
                    };
                    self.mark_resolved(delivery);
                    binding
                } else {
                    Binding::Uncertain(delivery)
                };

                self.items.insert(item.clone(), binding);
            }

            EventResult::WakeUnknown => {
                if let Some(key) = key
                    && matches!(self.binding(event), Some(Binding::Uncertain(current)) if current == key)
                {
                    self.pending_needs.insert(key.clone());
                    self.unknown.insert(key, event.clone());
                }
            }

            EventResult::WakeFailed | EventResult::IgnoredStopped => {
                if let Some(item) = &event.item_key
                    && let Some(Binding::Uncertain(reserved)) = self.items.get(item)
                    && Some(reserved) == key.as_ref()
                {
                    self.items.remove(item);
                    if let Some(key) = key {
                        self.mark_resolved(key);
                    }
                }
            }

            _ => (),
        }
        Ok(())
    }
}

fn delivery_key(event: &Event) -> Option<Delivery> {
    Some(Delivery {
        source: event.source,
        id: event.delivery_id.clone()?,
    })
}
