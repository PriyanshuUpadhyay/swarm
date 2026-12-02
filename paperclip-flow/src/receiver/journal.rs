use super::{Event, EventResult, Source, linear::BAD_SIGNATURE_INTERVAL};
use crate::invalid;
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

const MAX_LINE: u64 = 64 * 1024;
pub(super) type Delivery = (Source, String);

pub(super) struct Journal {
    state: PathBuf,
    file: Option<File>,
    seen: HashSet<Delivery>,
    last_bad_signature: Option<u64>,
    items: HashMap<String, Binding>,
}

#[derive(Clone)]
pub(super) enum Binding {
    Uncertain(Delivery),
    Run { routine: String, issue: String },
}

impl Journal {
    pub(super) fn open(state: &Path) -> io::Result<Self> {
        let path = state.join("events.jsonl");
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
        };
        let Some(mut file) = file else {
            return Ok(journal);
        };

        let mut incomplete = HashMap::new();
        let mut reader = BufReader::new(&mut file);
        let mut line = Vec::new();
        let mut start = 0;
        loop {
            line.clear();
            let read = reader
                .by_ref()
                .take(MAX_LINE)
                .read_until(b'\n', &mut line)?;
            if read == 0 {
                break;
            }

            if line.last() != Some(&b'\n') {
                if !reader.fill_buf()?.is_empty() {
                    return Err(invalid("event journal line exceeds its limit"));
                }
                reader.get_mut().set_len(start)?;
                reader.get_mut().sync_all()?;
                break;
            }
            start += read as u64;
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
                    .open(self.state.join("events.jsonl"))?,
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
                    Binding::Run {
                        routine: run(event.routine_run_id.as_deref())?,
                        issue: run(event.issue_id.as_deref())?,
                    }
                } else {
                    Binding::Uncertain(delivery)
                };

                self.items.insert(item.clone(), binding);
            }
            EventResult::WakeFailed | EventResult::IgnoredStopped => {
                if let Some(item) = &event.item_key
                    && let Some(Binding::Uncertain(reserved)) = self.items.get(item)
                    && Some(reserved) == key.as_ref()
                {
                    self.items.remove(item);
                }
            }
            _ => (),
        }
        Ok(())
    }
}

fn delivery_key(event: &Event) -> Option<Delivery> {
    Some((event.source, event.delivery_id.clone()?))
}
