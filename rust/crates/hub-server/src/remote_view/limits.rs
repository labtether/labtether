//! How many screens can be open, and how often a person can try.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::http_util::ApiError;

const MAX_FOR_PERSON: usize = 4;
const MAX_FOR_DEVICE: usize = 4;
const MAX_FOR_HUB: usize = 32;
/// Also slows down a person who guesses the password of a screen server.
const MAX_TRIES: usize = 10;
const TRIES_WITHIN: Duration = Duration::from_secs(60);

/// A person, or one of their API keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Person {
    pub id: String,
    pub key_id: Option<String>,
}

#[derive(Default)]
struct Counts {
    open: Vec<(Person, String)>,
    tries: HashMap<Person, VecDeque<Instant>>,
}

#[derive(Clone, Default)]
pub(super) struct Limits(Arc<Mutex<Counts>>);

/// A place for one open screen, free again when this is dropped.
pub(super) struct Place {
    limits: Limits,
    person: Person,
    device: String,
}

impl Limits {
    /// Counts one try to open a screen.
    pub fn count_try(&self, person: &Person) -> Result<(), ApiError> {
        let now = Instant::now();
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        counts.tries.retain(|_, tries| {
            tries.retain(|at| now.duration_since(*at) < TRIES_WITHIN);
            !tries.is_empty()
        });
        let tries = counts.tries.entry(person.clone()).or_default();
        if tries.len() >= MAX_TRIES {
            let oldest = tries.front().map_or(now, |at| *at);
            let wait = TRIES_WITHIN.saturating_sub(now.duration_since(oldest));
            let seconds = wait.as_secs() + 1;
            let message = format!("Too many tries. Try again in {seconds} s.");
            return Err(ApiError::too_many_requests(message).with_retry_after(seconds));
        }
        tries.push_back(now);
        Ok(())
    }

    /// Whether one more screen can open.
    pub fn check(&self, person: &Person, device: &str) -> Result<(), ApiError> {
        let counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        room(&counts, person, device)
    }

    pub fn take(&self, person: Person, device: String) -> Result<Place, ApiError> {
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        room(&counts, &person, &device)?;
        counts.open.push((person.clone(), device.clone()));
        Ok(Place {
            limits: self.clone(),
            person,
            device,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut counts = self.limits.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mine =
            |(person, device): &(Person, String)| *person == self.person && *device == self.device;
        if let Some(index) = counts.open.iter().position(mine) {
            counts.open.swap_remove(index);
        }
    }
}

fn room(counts: &Counts, person: &Person, device: &str) -> Result<(), ApiError> {
    let mine = counts.open.iter().filter(|(who, _)| who == person).count();
    let here = counts.open.iter().filter(|(_, at)| at == device).count();
    let refusal = if mine >= MAX_FOR_PERSON {
        "You have 4 screens open. Disconnect one of them first."
    } else if here >= MAX_FOR_DEVICE {
        "The screen of this device is open 4 times already."
    } else if counts.open.len() >= MAX_FOR_HUB {
        "This Hub has 32 screens open already."
    } else {
        return Ok(());
    };
    Err(ApiError::too_many_requests(refusal))
}
