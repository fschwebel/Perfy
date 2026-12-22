//! One Timeline cache for the window (item 297 SHARED-TIME, DEC-214): Bottlenecks and Measurements' lanes item
//! (item 298, whose legend gives the limiter shares since item 299) read the classifier's runs from it. The pages share one time context
//! (`HistoryState::timeline_range`), so that they ask the same keys: an answer is kept under its [`Key`], the range
//! as the service accepts it ([`super::service_range`]), the resolution and the workload filter, and a key answered on
//! the current connection, or in flight, is not asked again ([`ask`]).
//!
//! - A request the session replaced unsent with a newer Timeline request (item 289, BC-2963: only the newest is sent)
//!   is forgotten when the session says so ([`TimelineCache::superseded`]); the next page that needs its key asks it
//!   again.
//! - "Refresh" (F5) and a new connection make the answers stale ([`TimelineCache::refresh`]): each is asked again by
//!   the next page that needs it, and stays readable until its new answer replaces it.
//! - An error is an answer: its key is not asked again until it is stale (BC-91: a refusal that persists is not asked
//!   at every frame).
//! - At most [`MAX_ENTRIES`] keys are kept; the least recently asked one without a request in flight leaves first.
//! - Item 310: the answers kept hold at most [`MAX_BYTES`] ([`answer_bytes`]): past it, the least recently asked key
//!   leaves, never the key just answered, the key asked last nor a key in flight. The entry bound alone let 16
//!   answers filled to the wire's caps hold about 233 MiB.
//!
//! - Item 531: an answer holds the reply and the spans whose stored labels were not read ([`Answered`]), made safe
//!   to draw when the answer is taken.
//!
//! The replies are shared (`Arc`), so that a page keeps the one it shows without copying its runs at every frame.
//! Each answer taken has a revision of its own ([`TimelineCache::revised`]): Bottlenecks keeps what it builds from
//! the answer it shows under that revision (P-F21 of the 0.2.4 audit).

use crate::ui::app::App;
use crate::ui::kept::Tracked;
use crate::ui::source::{Command, SourceError};
use perfy_model::time::Timestamp;
use perfy_wire::advice::{EventLine, Line, Share};
use perfy_wire::timeline::{
    EpisodeLine, MAX_NOT_READ, Name, NameSeconds, SessionLine, TimelineNotRead, TimelinePer,
    TimelineReply, TimelineRequest, TimelineRun,
};
use std::mem::size_of;
use std::sync::Arc;

/// The keys kept at most.
pub const MAX_ENTRIES: usize = 16;

/// The bytes the answers kept hold at most ([`answer_bytes`]), unless the answers of the key just answered, of the key
/// asked last and of the keys in flight hold more by themselves (item 310). Each answer holds at most about 14.6 MiB
/// (every cap of the wire filled: `the_largest_answers_are_kept_within_max_bytes`); 16 answers of 31 days per minute
/// of the development PC held 12.7 MiB on 2026-12-21, so the bound leaves real answers alone.
pub const MAX_BYTES: usize = 32 << 20;

/// What one Timeline request asks: its range (as the service accepts it), resolution and workload filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub from: Timestamp,
    pub to: Timestamp,
    pub per: TimelinePer,
    pub workload: Option<u8>,
}

impl Key {
    /// The key of `range` at `per` for `workload`, the range kept within what the service accepts once it rounds it
    /// out to whole units ([`super::service_range`], TL-31D).
    pub fn of(range: (Timestamp, Timestamp), per: TimelinePer, workload: Option<u8>) -> Key {
        let (from, to) = super::service_range(range, per);
        Key {
            from,
            to,
            per,
            workload,
        }
    }

    /// The range asked.
    pub fn range(&self) -> (Timestamp, Timestamp) {
        (self.from, self.to)
    }
}

/// An answer: the reply, shared, or why there is none.
pub type Answer = Result<Arc<Answered>, SourceError>;

/// A Timeline reply as the window keeps it (item 531): the reply, which it derefs to, and the spans of its range whose
/// stored labels were not read (none from a service of protocol 9 or older). The spans are those the service sent made
/// safe to draw whatever it sent (AGENTS.md section 15): cut to the reply's range, the empty and reversed ones left
/// out, sorted, those that overlap or touch merged, at most [`MAX_NOT_READ`] (the newest), so that a page looks one up
/// and draws it without checking it.
#[derive(Debug, Clone, PartialEq)]
pub struct Answered {
    pub reply: TimelineReply,
    pub not_read: Vec<(Timestamp, Timestamp)>,
    /// Review 531-window-2: the not-read spans left out, older than those kept: the service's count and those this
    /// window left out past its own cap. Their seconds read as gaps, so the pages say that some were left out.
    pub not_read_left_out: u32,
}

impl Answered {
    /// The not-read span that holds the second `t`, if any.
    pub fn not_read_at(&self, t: Timestamp) -> Option<(Timestamp, Timestamp)> {
        let i = self.not_read.partition_point(|s| s.1 <= t);
        self.not_read.get(i).copied().filter(|s| s.0 <= t)
    }
}

impl std::ops::Deref for Answered {
    type Target = TimelineReply;

    fn deref(&self) -> &TimelineReply {
        &self.reply
    }
}

impl From<TimelineReply> for Answered {
    fn from(reply: TimelineReply) -> Answered {
        Answered {
            reply,
            not_read: Vec::new(),
            not_read_left_out: 0,
        }
    }
}

impl From<TimelineNotRead> for Answered {
    fn from(t: TimelineNotRead) -> Answered {
        let (from, to) = (t.reply.from, t.reply.to);
        let mut spans: Vec<(Timestamp, Timestamp)> = t
            .not_read
            .iter()
            .map(|s| (s.from.max(from), s.to.min(to)))
            .filter(|(a, b)| a < b)
            .collect();
        spans.sort_unstable();
        let mut not_read: Vec<(Timestamp, Timestamp)> = Vec::with_capacity(spans.len());
        for (a, b) in spans {
            match not_read.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => not_read.push((a, b)),
            }
        }
        let over = not_read.len().saturating_sub(MAX_NOT_READ);
        not_read.drain(..over);
        Answered {
            reply: t.reply,
            not_read,
            not_read_left_out: t
                .not_read_left_out
                .saturating_add(u32::try_from(over).unwrap_or(u32::MAX)),
        }
    }
}

/// The bytes `answer` holds on the heap (item 310): the reply with the two counters of its `Arc`, and the capacity of
/// each of its lists and texts; an error's text. The allocator's own overhead is left out.
pub fn answer_bytes(answer: &Answer) -> usize {
    match answer {
        Ok(a) => {
            let Answered {
                reply,
                not_read,
                not_read_left_out: _,
            } = &**a;
            reply_bytes(reply)
                .saturating_add(list_bytes(not_read, |_| 0))
                .saturating_add(size_of::<Answered>() - size_of::<TimelineReply>())
                .saturating_add(2 * size_of::<usize>())
        }
        Err(e) => e.detail.capacity(),
    }
}

/// The bytes of `reply` and of every list and text it holds. Every field is named, so that a field added to the wire
/// types fails to compile here until it is counted.
pub fn reply_bytes(reply: &TimelineReply) -> usize {
    let TimelineReply {
        from: _,
        to: _,
        per: _,
        workload: _,
        runs,
        runs_left_out: _,
        episodes,
        episodes_left_out: _,
        sessions,
        sessions_left_out: _,
        events,
        notes,
    } = reply;
    [
        size_of::<TimelineReply>(),
        list_bytes(runs, run_bytes),
        list_bytes(episodes, episode_bytes),
        list_bytes(sessions, session_bytes),
        list_bytes(events, |e| {
            let EventLine {
                at: _,
                kind: _,
                text,
            } = e;
            line_bytes(text)
        }),
        list_bytes(notes, line_bytes),
    ]
    .into_iter()
    .fold(0, usize::saturating_add)
}

/// The capacity of `items` and what each item holds besides (`heap`).
fn list_bytes<T>(items: &Vec<T>, heap: impl Fn(&T) -> usize) -> usize {
    items.iter().map(heap).fold(
        items.capacity().saturating_mul(size_of::<T>()),
        usize::saturating_add,
    )
}

/// A name's text: decoded or cut to its length exactly (`Name` does not give its capacity).
fn name_bytes(name: &Name) -> usize {
    name.as_str().len()
}

fn line_bytes(line: &Line) -> usize {
    line.0.capacity()
}

fn share_bytes(share: &Share) -> usize {
    let Share { name, share: _ } = share;
    line_bytes(name)
}

fn run_bytes(run: &TimelineRun) -> usize {
    let TimelineRun {
        from: _,
        to: _,
        seconds: _,
        state: _,
        limiter,
        also_on,
        workload: _,
        confidence: _,
        reason,
        tags,
    } = run;
    [
        limiter.as_ref().map_or(0, name_bytes),
        list_bytes(also_on, name_bytes),
        reason.as_ref().map_or(0, name_bytes),
        list_bytes(tags, name_bytes),
    ]
    .into_iter()
    .fold(0, usize::saturating_add)
}

fn episode_bytes(episode: &EpisodeLine) -> usize {
    let EpisodeLine {
        start: _,
        end: _,
        resource,
        sustained: _,
        confidence: _,
        workload: _,
        tags,
        top,
    } = episode;
    name_bytes(resource)
        .saturating_add(list_bytes(tags, name_bytes))
        .saturating_add(list_bytes(top, share_bytes))
}

fn session_bytes(session: &SessionLine) -> usize {
    let SessionLine {
        start: _,
        end: _,
        workload: _,
        seconds: _,
        limiters,
        top,
        fps_p50: _,
        fps_p1: _,
    } = session;
    let limiter = |l: &NameSeconds| {
        let NameSeconds { name, seconds: _ } = l;
        name_bytes(name)
    };
    list_bytes(limiters, limiter).saturating_add(list_bytes(top, share_bytes))
}

#[derive(Debug, Clone)]
struct Entry {
    key: Key,
    /// The request in flight, if any.
    request: Option<u64>,
    /// The latest answer, with a revision that each answer taken renews ([`TimelineCache::revised`]).
    answer: Tracked<Option<Answer>>,
    /// "Refresh" was asked since the answer: it is asked again.
    stale: bool,
    /// The connection (`Model::connected_at`) the answer came over, or the request was sent on.
    connection: Option<Timestamp>,
    /// When the key was last asked for, by the cache's counter: the least recently asked key leaves first.
    used: u64,
    /// The bytes the answer holds ([`answer_bytes`]), 0 without one.
    bytes: usize,
}

impl Entry {
    /// Whether the key is to be sent on `connection`: nothing in flight, and no answer, or a stale one, or one of an
    /// earlier connection.
    fn due(&self, connection: Option<Timestamp>) -> bool {
        self.request.is_none()
            && (self.answer.is_none() || self.stale || self.connection != connection)
    }
}

/// The window's Timeline answers by key, and the requests in flight.
#[derive(Debug, Clone, Default)]
pub struct TimelineCache {
    entries: Vec<Entry>,
    /// Counts the asks, for [`Entry::used`].
    clock: u64,
}

impl TimelineCache {
    /// The latest answer of `key`, if any (possibly stale while it is asked again).
    pub fn answer(&self, key: &Key) -> Option<&Answer> {
        self.entry(key).and_then(|e| e.answer.as_ref())
    }

    /// The latest answer of `key` as [`TimelineCache::answer`] gives it, with its revision: another one at each answer
    /// taken, of this key or of any other, so that a page keeps what it builds from an answer under its revision
    /// (P-F21, BC-2976).
    pub fn revised(&self, key: &Key) -> Option<(u64, &Answer)> {
        let entry = self.entry(key)?;
        entry
            .answer
            .as_ref()
            .map(|answer| (entry.answer.revision(), answer))
    }

    /// Whether a request of `key` is in flight.
    pub fn is_pending(&self, key: &Key) -> bool {
        self.entry(key).is_some_and(|e| e.request.is_some())
    }

    /// The number of keys kept.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The bytes the answers kept hold ([`answer_bytes`]).
    pub fn bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|e| e.bytes)
            .fold(0, usize::saturating_add)
    }

    /// Whether no key is kept.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn entry(&self, key: &Key) -> Option<&Entry> {
        self.entries.iter().find(|e| e.key == *key)
    }

    /// Takes the answer of `request` over the connection `connection`; `false` if it is not a request of the cache
    /// (a late answer of a request already superseded included).
    pub fn accept(
        &mut self,
        request: u64,
        result: Result<impl Into<Answered>, SourceError>,
        connection: Option<Timestamp>,
    ) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.request == Some(request)) else {
            return false;
        };
        let answer = result.map(|r| Arc::new(r.into()));
        entry.bytes = answer_bytes(&answer);
        entry.request = None;
        *entry.answer = Some(answer);
        entry.stale = false;
        entry.connection = connection;
        let key = entry.key;
        self.shed(key);
        true
    }

    /// Item 310: while the answers kept hold more than [`MAX_BYTES`], the least recently asked key leaves; never
    /// `taken` (the key just answered), the key asked last (the page shown asks its key at every pass) nor a key in
    /// flight, whose answer stays readable until its new one replaces it.
    fn shed(&mut self, taken: Key) {
        let last = self.entries.iter().map(|e| e.used).max();
        while self.bytes() > MAX_BYTES {
            let Some(i) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    e.key != taken && Some(e.used) != last && e.request.is_none() && e.bytes > 0
                })
                .min_by_key(|(_, e)| e.used)
                .map(|(i, _)| i)
            else {
                return;
            };
            self.entries.swap_remove(i);
        }
    }

    /// Forgets `request`, which the session did not send because a newer Timeline request replaced it (BC-2963): its
    /// key is asked again by the next page that needs it. `false` if it is not a request of the cache.
    pub fn superseded(&mut self, request: u64) -> bool {
        match self.entries.iter_mut().find(|e| e.request == Some(request)) {
            Some(entry) => {
                entry.request = None;
                true
            }
            None => false,
        }
    }

    /// "Refresh" or F5: every answer is asked again by the next page that needs it; each stays readable until then.
    pub fn refresh(&mut self) {
        for e in &mut self.entries {
            e.stale = true;
        }
    }

    /// Whether `key` is to be sent on `connection`, and counts the ask (the key is kept rather than another).
    fn due(&mut self, key: Key, connection: Option<Timestamp>) -> bool {
        self.clock = self.clock.saturating_add(1);
        let clock = self.clock;
        match self.entries.iter_mut().find(|e| e.key == key) {
            Some(e) => {
                e.used = clock;
                e.due(connection)
            }
            None => true,
        }
    }

    /// Records `request`, sent for `key` on `connection`; a new key takes the place of the least recently asked one
    /// without a request in flight once [`MAX_ENTRIES`] are kept.
    fn sent(&mut self, key: Key, request: u64, connection: Option<Timestamp>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.request = Some(request);
            e.connection = connection;
            return;
        }
        if self.entries.len() >= MAX_ENTRIES
            && let Some(i) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.request.is_none())
                .min_by_key(|(_, e)| e.used)
                .map(|(i, _)| i)
        {
            self.entries.swap_remove(i);
        }
        self.entries.push(Entry {
            key,
            request: Some(request),
            answer: Tracked::default(),
            stale: false,
            connection,
            used: self.clock,
            bytes: 0,
        });
    }
}

/// Asks the runs of `key` unless they are answered on this connection or in flight; nothing while the service is not
/// connected (the answers kept stay readable).
pub fn ask(app: &mut App, key: Key) {
    let connection = app.model.connected_at;
    if !app.model.is_connected() || !app.timelines.due(key, connection) {
        return;
    }
    let request = app.request_id();
    app.timelines.sent(key, request, connection);
    app.send(Command::Timeline {
        request,
        query: TimelineRequest {
            from: key.from,
            to: key.to,
            per: key.per,
            workload: key.workload,
        },
    });
}

#[cfg(test)]
#[path = "cache_bytes_tests.rs"]
mod bytes_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::source::ErrorKind;

    fn t(s: i64) -> Timestamp {
        Timestamp::from_secs(1_791_072_000 + s)
    }

    fn key(s: i64) -> Key {
        Key::of((t(s), t(s + 900)), TimelinePer::Second, None)
    }

    fn reply(s: i64) -> TimelineReply {
        TimelineReply {
            from: t(s),
            to: t(s + 900),
            per: TimelinePer::Second,
            workload: None,
            runs: Vec::new(),
            runs_left_out: 0,
            episodes: Vec::new(),
            episodes_left_out: 0,
            sessions: Vec::new(),
            sessions_left_out: 0,
            events: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// The requests `cache` sends for `keys` in turn on `connection`, numbered from `first`.
    fn ask_all(
        cache: &mut TimelineCache,
        keys: &[Key],
        connection: Option<Timestamp>,
        first: u64,
    ) -> Vec<u64> {
        let mut sent = Vec::new();
        for (i, k) in keys.iter().enumerate() {
            if cache.due(*k, connection) {
                let request = first + i as u64;
                cache.sent(*k, request, connection);
                sent.push(request);
            }
        }
        sent
    }

    /// Item 297: a key in flight or answered on the connection is not asked again; another key is.
    #[test]
    fn one_request_per_key() {
        let mut c = TimelineCache::default();
        let on = Some(t(-5));
        assert_eq!(ask_all(&mut c, &[key(0), key(0), key(0)], on, 1), [1]);
        assert!(c.is_pending(&key(0)));
        assert!(c.accept(1, Ok(reply(0)), on));
        assert!(!c.is_pending(&key(0)));
        assert_eq!(ask_all(&mut c, &[key(0)], on, 2), Vec::<u64>::new());
        assert_eq!(ask_all(&mut c, &[key(10)], on, 3), [3]);
        // Another filter or resolution is another key.
        let filtered = Key::of((t(0), t(900)), TimelinePer::Second, Some(3));
        let minutes = Key::of((t(0), t(900)), TimelinePer::Minute, None);
        assert_eq!(ask_all(&mut c, &[filtered, minutes], on, 4), [4, 5]);
    }

    /// Item 297 (BC-91): an error is an answer: its key is not asked again at every frame, only once stale.
    #[test]
    fn a_refused_key_is_not_asked_again_until_refreshed() {
        let mut c = TimelineCache::default();
        let on = Some(t(-5));
        ask_all(&mut c, &[key(0)], on, 1);
        let refused = SourceError::new(ErrorKind::Server, "refused");
        assert!(c.accept(1, Err::<TimelineReply, _>(refused), on));
        for i in 0..10 {
            assert!(ask_all(&mut c, &[key(0)], on, 10 + i).is_empty());
        }
        assert!(matches!(c.answer(&key(0)), Some(Err(_))));
        c.refresh();
        assert_eq!(ask_all(&mut c, &[key(0)], on, 30), [30]);
    }

    /// Item 289 (BC-2963): a request the session replaced unsent is asked again; its late answer is not taken.
    #[test]
    fn a_superseded_request_is_asked_again() {
        let mut c = TimelineCache::default();
        let on = Some(t(-5));
        ask_all(&mut c, &[key(0)], on, 1);
        assert!(c.superseded(1));
        assert!(!c.superseded(1), "once");
        assert!(!c.is_pending(&key(0)));
        assert_eq!(ask_all(&mut c, &[key(0)], on, 2), [2]);
        assert!(!c.accept(1, Ok(reply(0)), on), "the replaced request");
        assert!(c.accept(2, Ok(reply(0)), on));
        assert!(
            !c.accept(99, Ok(reply(0)), on),
            "not a request of the cache"
        );
    }

    /// "Refresh" and a new connection ask a key again; the former answer stays readable until the new one arrives.
    #[test]
    fn refresh_and_a_new_connection_ask_again_keeping_the_answer() {
        let mut c = TimelineCache::default();
        let (first, second) = (Some(t(-5)), Some(t(500)));
        ask_all(&mut c, &[key(0)], first, 1);
        c.accept(1, Ok(reply(0)), first);
        c.refresh();
        assert_eq!(ask_all(&mut c, &[key(0)], first, 2), [2]);
        assert!(matches!(c.answer(&key(0)), Some(Ok(_))), "kept meanwhile");
        assert!(ask_all(&mut c, &[key(0)], first, 3).is_empty(), "in flight");
        c.accept(2, Ok(reply(0)), first);
        assert!(ask_all(&mut c, &[key(0)], first, 4).is_empty());
        assert_eq!(ask_all(&mut c, &[key(0)], second, 5), [5]);
        assert!(matches!(c.answer(&key(0)), Some(Ok(_))), "kept meanwhile");
        // A request sent before a reconnection is answered over the new connection: it is current.
        c.accept(5, Ok(reply(0)), second);
        assert!(ask_all(&mut c, &[key(0)], second, 6).is_empty());
    }

    /// P-F21 (BC-2976): each answer taken has a revision of its own, of the same key or of another, also an answer
    /// equal to the one before; reading, asking again and an answer of another key leave it.
    #[test]
    fn each_answer_taken_has_a_revision_of_its_own() {
        let mut c = TimelineCache::default();
        let on = Some(t(-5));
        let revision = |c: &TimelineCache, k: Key| c.revised(&k).map(|(r, _)| r);
        assert_eq!(revision(&c, key(0)), None);
        ask_all(&mut c, &[key(0), key(10)], on, 1);
        assert_eq!(revision(&c, key(0)), None, "asked, not answered");
        c.accept(1, Ok(reply(0)), on);
        let first = revision(&c, key(0)).expect("answered");
        assert!(matches!(c.revised(&key(0)), Some((_, Ok(_)))));
        assert_eq!(revision(&c, key(0)), Some(first), "a read leaves it");
        c.accept(2, Ok(reply(10)), on);
        assert_eq!(revision(&c, key(0)), Some(first), "another key's answer");
        assert_ne!(revision(&c, key(10)), Some(first), "another key");
        c.refresh();
        ask_all(&mut c, &[key(0)], on, 3);
        assert_eq!(revision(&c, key(0)), Some(first), "kept while asked again");
        c.accept(3, Ok(reply(0)), on);
        assert_ne!(
            revision(&c, key(0)),
            Some(first),
            "an equal answer taken again"
        );
    }

    fn span(from: Timestamp, to: Timestamp) -> perfy_wire::timeline::NotReadSpan {
        perfy_wire::timeline::NotReadSpan {
            from,
            to,
            cause: perfy_wire::timeline::NotReadCause::Undecodable,
        }
    }

    /// Item 531 (AGENTS.md section 15): spans as no service sends them are made safe to draw when the answer is taken:
    /// cut to the reply's range, the reversed, empty and outside ones left out, sorted, overlapping or touching ones
    /// merged, at most `MAX_NOT_READ` (the newest), those left out added to the count the service sent (saturated); a
    /// second is looked up in them, the end exclusive.
    #[test]
    fn not_read_spans_are_cut_sorted_merged_and_bounded() {
        let answered = Answered::from(TimelineNotRead {
            reply: reply(0),
            not_read: vec![
                span(t(800), t(2_000)),
                span(t(150), t(300)),
                span(t(-10), t(10)),
                span(t(50), t(40)),
                span(t(60), t(60)),
                span(t(100), t(200)),
                span(t(1_000), t(1_100)),
                span(t(300), t(310)),
            ],
            not_read_left_out: 0,
        });
        assert_eq!(
            answered.not_read,
            vec![(t(0), t(10)), (t(100), t(310)), (t(800), t(900))]
        );
        let at = |s| answered.not_read_at(t(s));
        assert_eq!(
            (at(0), at(10), at(309), at(310), at(899), at(-1)),
            (
                Some((t(0), t(10))),
                None,
                Some((t(100), t(310))),
                None,
                Some((t(800), t(900))),
                None
            )
        );
        let absurd = Answered::from(TimelineNotRead {
            reply: reply(0),
            not_read: vec![span(
                Timestamp::from_micros(i64::MIN),
                Timestamp::from_micros(i64::MAX),
            )],
            not_read_left_out: 0,
        });
        assert_eq!(absurd.not_read, vec![(t(0), t(900))]);
        let many = Answered::from(TimelineNotRead {
            reply: reply(0),
            not_read: (0..450).map(|i| span(t(i * 2), t(i * 2 + 1))).collect(),
            not_read_left_out: u32::MAX - 100,
        });
        assert_eq!(
            (
                many.not_read.len(),
                many.not_read.first().copied(),
                many.not_read_left_out
            ),
            (MAX_NOT_READ, Some((t(388), t(389))), u32::MAX)
        );
    }

    /// At most `MAX_ENTRIES` keys: the least recently asked one without a request in flight leaves first.
    #[test]
    fn the_least_recently_asked_answer_leaves_first() {
        let mut c = TimelineCache::default();
        let on = Some(t(-5));
        let keys: Vec<Key> = (0..MAX_ENTRIES as i64).map(|i| key(i * 60)).collect();
        let sent = ask_all(&mut c, &keys, on, 1);
        // The first stays in flight; the others are answered.
        for r in sent.iter().skip(1) {
            c.accept(*r, Ok(reply(0)), on);
        }
        // The second key was asked again last: the third is the least recently asked one answered.
        assert!(ask_all(&mut c, &[keys[1]], on, 100).is_empty());
        ask_all(&mut c, &[key(10_000)], on, 101);
        assert_eq!(c.len(), MAX_ENTRIES);
        assert!(c.is_pending(&keys[0]), "a key in flight is kept");
        assert!(c.answer(&keys[1]).is_some());
        assert!(c.answer(&keys[2]).is_none(), "left");
        assert!(c.is_pending(&key(10_000)));
    }
}
