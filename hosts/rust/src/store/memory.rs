//! The events in a vector, behind a lock: a store to try a model out
//! with, nothing to start first. Gone when the process ends.

use std::sync::{Mutex, MutexGuard};

use super::{AppendCondition, AppendError, Event, Position, QueryItem, SequencedEvent};

#[derive(Default)]
pub struct Memory(Mutex<Vec<Event>>);

/// An item matches an event of one of its types (any, when it names
/// none) carrying all its tags.
fn matches(items: &[QueryItem], event: &Event) -> bool {
    items.iter().any(|item| {
        (item.types.is_empty() || item.types.contains(&event.event_type))
            && item.tags.iter().all(|tag| event.tags.contains(tag))
    })
}

/// Positions count from 1: the event at index i is at position i + 1,
/// so a position is also how many events there are up to it.
fn position(count: usize) -> Position {
    count.to_string()
}

impl Memory {
    fn events(&self) -> Result<MutexGuard<'_, Vec<Event>>, String> {
        self.0.lock().map_err(|e| e.to_string())
    }

    pub fn head(&self) -> Result<Option<Position>, String> {
        let events = self.events()?;
        Ok((!events.is_empty()).then(|| position(events.len())))
    }

    pub fn read(&self, items: &[QueryItem]) -> Result<Vec<SequencedEvent>, String> {
        let events = self.events()?;
        Ok(events
            .iter()
            .enumerate()
            .filter(|(_, event)| matches(items, event))
            .map(|(i, event)| SequencedEvent { position: position(i + 1), event: event.clone() })
            .collect())
    }

    pub fn append(&self, events: Vec<Event>, condition: Option<AppendCondition>) -> Result<Position, AppendError> {
        let mut stored = self.events().map_err(AppendError::Other)?;
        if let Some(condition) = condition {
            // No `after` is the whole log.
            let after = match &condition.after {
                None => 0,
                Some(after) => after.parse().map_err(|_| AppendError::Other(format!("there is no position {after:?}")))?,
            };
            if stored.iter().skip(after).any(|event| matches(&condition.fail_if_events_match, event)) {
                return Err(AppendError::Integrity);
            }
        }
        stored.extend(events);
        Ok(position(stored.len()))
    }
}
