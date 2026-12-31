//! Each database has one queue. A listener has a place in it until it reads or leaves.
//! A commit takes its place in order while it has the engine, then waits for disk without holding the queue.

use super::types::{Type, array::Array, check_text, from_float};
use super::{Connection, State, Work};
use crate::{Error, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

const CAPACITY: usize = 64 << 20;

/// A message from a session in this database, delivered after its transaction commits.
#[derive(Debug, Eq, Hash, PartialEq)]
pub struct Notification {
    pub pid: i32,
    pub channel: String,
    pub payload: String,
}

impl Notification {
    fn size(&self) -> usize {
        size_of::<Notification>() + self.channel.len() + self.payload.len() + 64
    }
}

#[derive(Default)]
pub(super) struct Channels(pub(super) BTreeMap<String, u64>);

enum Change {
    Listen(String),
    Unlisten(Option<String>),
    Send(Arc<Notification>),
}

#[derive(Default)]
pub(super) struct Pending {
    changes: Vec<Change>,
    sent: HashSet<Arc<Notification>>,
    bytes: usize,
}

fn full() -> Error {
    Error::new("54000", "too many notifications in the NOTIFY queue")
}

impl Pending {
    pub fn len(&self) -> usize {
        self.changes.len()
    }

    pub fn truncate(&mut self, length: usize) {
        for change in self.changes.drain(length..) {
            if let Change::Send(event) = change {
                self.bytes -= event.size();
                self.sent.remove(&event);
            }
        }
    }

    pub fn listen(&mut self, name: &str) {
        self.changes.push(Change::Listen(name.to_owned()));
    }

    pub fn unlisten(&mut self, name: Option<String>) {
        self.changes.push(Change::Unlisten(name));
    }

    pub fn send(&mut self, pid: i32, channel: &str, payload: &str) -> Result<(), Error> {
        if channel.is_empty() {
            return Err(Error::new("22023", "channel name cannot be empty"));
        }
        if channel.len() >= 64 {
            return Err(Error::new("22023", "channel name too long"));
        }
        if payload.len() >= 8000 {
            return Err(Error::new("22023", "payload string too long"));
        }
        let event = Arc::new(Notification { pid, channel: channel.to_owned(), payload: payload.to_owned() });
        if !self.sent.contains(&event) {
            if self.bytes + event.size() > CAPACITY {
                return Err(full());
            }
            self.bytes += event.size();
            self.sent.insert(event.clone());
            self.changes.push(Change::Send(event));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Hub {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
struct Queue {
    next_ticket: u64,
    waiting: VecDeque<u64>,
    bytes: usize,
    events: VecDeque<Arc<Notification>>,
    first: u64,
    readers: HashMap<u64, u64>,
}

impl Queue {
    fn end(&self) -> u64 {
        self.first + self.events.len() as u64
    }

    fn trim(&mut self) {
        let next = self.readers.values().copied().min().unwrap_or_else(|| self.end());
        for event in self.events.drain(..(next - self.first) as usize) {
            self.bytes -= event.size();
        }
        self.first = next;
    }
}

pub(super) struct Ticket<'a> {
    hub: &'a Hub,
    number: u64,
    pending: Pending,
}

impl Hub {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn reserve(&self, pending: Pending) -> Result<Option<Ticket<'_>>, Error> {
        if pending.changes.is_empty() {
            return Ok(None);
        }
        let mut queue = self.lock();
        if queue.bytes + pending.bytes > CAPACITY {
            return Err(full());
        }
        queue.bytes += pending.bytes;
        let number = queue.next_ticket;
        queue.next_ticket += 1;
        queue.waiting.push_back(number);
        Ok(Some(Ticket { hub: self, number, pending }))
    }

    pub(super) fn leave(&self, session: u64) {
        let mut queue = self.lock();
        queue.readers.remove(&session);
        queue.trim();
    }
}

impl Ticket<'_> {
    pub(super) fn publish(mut self, session: u64, channels: &mut Channels) {
        let mut queue = self.hub.lock();
        while queue.waiting.front() != Some(&self.number) {
            queue = self.hub.changed.wait(queue).unwrap_or_else(PoisonError::into_inner);
        }
        let start = queue.end();
        for change in self.pending.changes.drain(..) {
            match change {
                Change::Listen(name) => {
                    channels.0.entry(name).or_insert(start);
                }
                Change::Unlisten(Some(name)) => {
                    channels.0.remove(&name);
                }
                Change::Unlisten(None) => channels.0.clear(),
                Change::Send(event) => queue.events.push_back(event),
            }
        }
        self.pending.bytes = 0;
        if channels.0.is_empty() {
            queue.readers.remove(&session);
        } else {
            queue.readers.entry(session).or_insert(start);
        }
        queue.trim();
    }
}

// Even a failed flush must release its reservation and let later commits proceed.
impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut queue = self.hub.lock();
        queue.bytes -= self.pending.bytes;
        queue.waiting.retain(|n| *n != self.number);
        self.hub.changed.notify_all();
    }
}

impl Connection {
    pub(crate) fn listening(&self) -> bool {
        self.state == State::Idle && !self.known.channels.0.is_empty()
    }

    /// Takes the notifications waiting for this session. An open transaction delays delivery.
    pub fn notifications(&mut self) -> Vec<Arc<Notification>> {
        if !self.listening() {
            return Vec::new();
        }
        let mut queue = self.store.notifications.lock();
        let end = queue.end();
        let Some(next) = queue.readers.insert(self.login.session, end) else { return Vec::new() };
        if next == end {
            return Vec::new();
        }
        let mut found = Vec::new();
        for position in next..end {
            let event = &queue.events[(position - queue.first) as usize];
            if self.known.channels.0.get(&event.channel).is_some_and(|since| *since <= position) {
                found.push(event.clone());
            }
        }
        queue.trim();
        found
    }
}

impl Work<'_> {
    pub(super) fn pg_notify(&self, values: &[Value]) -> Result<Value, Error> {
        fn text(value: &Value) -> Result<&str, Error> {
            if let Value::Text(bytes) = value { check_text(bytes) } else { Ok("") }
        }
        if self.plan.borrow().is_none() {
            self.known.events.borrow_mut().send(self.context.login.pid, text(&values[0])?, text(&values[1])?)?;
        }
        Ok(Value::Text(Vec::new()))
    }

    pub(super) fn channels(&self) -> Result<Value, Error> {
        let names = self.known.channels.0.keys().map(|name| Value::Text(name.as_bytes().to_vec()));
        Ok(Array::list(names)?.keep(Type::Text))
    }

    pub(super) fn queue_usage(&self) -> Value {
        Value::Int(from_float(self.store.notifications.lock().bytes as f64 / CAPACITY as f64))
    }
}
