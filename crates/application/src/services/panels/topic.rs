//! `TopicPanelService` (spec §11.3 Topic / Raw Messages): the decoded messages of one topic
//! as they arrive, the value tree of one of them, the rate and the drops.

use std::sync::Arc;

use crate::broker::{ServiceRef, StreamHandle};
use crate::error::ErrorInfo;
use crate::interfaces::data::{DataEngine, DataError, StreamRequest};
use crate::list::ring::{self, RingList};
use crate::list::ListOps;
use crate::model::{MessageEnvelope, SourceId};

use super::value::{approx_bytes, summary, SUMMARY_CHARS};

/// The bounds of one Topic Panel (`CLAUDE.md`: every queue and list is bounded).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TopicPanelLimits {
    /// Message rows kept.
    pub rows: usize,
    /// What the kept messages weigh together, roughly ([`approx_bytes`]); the newest
    /// message stays whatever its size.
    pub bytes: u64,
    /// Messages the stream buffers between two frames before dropping the oldest.
    pub stream_capacity: usize,
    /// The rate asked of the Data Engine; `None`: every message.
    pub max_rate_hz: Option<f64>,
}

impl Default for TopicPanelLimits {
    fn default() -> TopicPanelLimits {
        TopicPanelLimits { rows: 1000, bytes: 64 << 20, stream_capacity: 1024, max_rate_hz: None }
    }
}

/// The topic a Topic Panel shows.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TopicBinding {
    pub source: SourceId,
    pub topic: String,
}

/// One message row.
#[derive(Clone, Debug)]
pub struct MessageRow {
    /// 1 for the first message after binding.
    pub number: u64,
    pub message: Arc<MessageEnvelope>,
    /// [`approx_bytes`] of the message.
    pub bytes: u64,
}

impl MessageRow {
    /// The message on one line ([`SUMMARY_CHARS`] characters at most).
    pub fn summary(&self) -> String {
        summary(&self.message.value, SUMMARY_CHARS)
    }
}

/// What the panel's stream is doing; counters are since the binding.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TopicPanelStatus {
    /// The type of the last message received.
    pub type_name: Option<String>,
    /// The source has an Agent session; otherwise the rows are the last data seen.
    pub online: bool,
    /// The stream is open; it closes when its source is removed.
    pub open: bool,
    /// Messages per second arriving from the Agent.
    pub rate_hz: f64,
    /// Messages received by the panel.
    pub received: u64,
    /// Dropped by the Agent's send queue.
    pub agent_dropped: u64,
    /// Dropped in the Studio before this panel showed them: the subscription's input queue
    /// (shared with other consumers; decoding did not keep up), this panel's stream, and its
    /// waiting messages (paused, or more than `rows` messages in one frame). Other
    /// consumers' drops are not counted.
    pub studio_dropped: u64,
    /// Why the Agent subscription is stopped.
    pub error: Option<ErrorInfo>,
    /// The failure passes: the subscription is retried.
    pub retrying: bool,
}

/// The Topic Panel's logic (spec §11.1: Panel logic in Core; the view only shows rows and
/// forwards the user's choices). It belongs to its view, not to the Broker; it reaches the
/// Data Engine through a [`ServiceRef`].
///
/// - [`bind`](Self::bind) opens one stream; every [`tick`](Self::tick) drains it into a
///   bounded [`RingList`] (count and bytes) shown with at most one head removal and one tail
///   insertion.
/// - Pausing freezes the rows (data keeps going to the Data Engine's cache, spec §8.4);
///   resuming shows the newest rows.
/// - The value tree shows the selected row's message, or the newest message while no row is
///   selected ([`shown`](Self::shown)).
/// - The stream survives reconnects: after the Agent comes back the rows continue with the
///   new session's messages; nothing of the old session arrives once the new one started
///   (the Data Engine drops it). While the source is offline the rows stay.
pub struct TopicPanelService {
    data: ServiceRef<dyn DataEngine>,
    wake: Arc<dyn Fn() + Send + Sync>,
    limits: TopicPanelLimits,
    binding: Option<TopicBinding>,
    stream: Option<StreamHandle<Arc<MessageEnvelope>>>,
    rows: RingList<MessageRow>,
    /// Messages received since the binding.
    received: u64,
    /// Counters at the binding: `(agent_dropped, input_dropped, ring dropped)` (the stream's
    /// own drops start at 0).
    baseline: (u64, u64, u64),
    selected: Option<Arc<MessageEnvelope>>,
    newest: Option<Arc<MessageEnvelope>>,
    status: TopicPanelStatus,
}

impl TopicPanelService {
    /// An unbound panel; `wake` is called (on any thread) when its stream turns non-empty.
    pub fn new(data: ServiceRef<dyn DataEngine>, wake: Arc<dyn Fn() + Send + Sync>, limits: TopicPanelLimits) -> TopicPanelService {
        TopicPanelService {
            data,
            wake,
            limits,
            binding: None,
            stream: None,
            rows: RingList::with_weight(limits.rows, limits.bytes, |row: &MessageRow| row.bytes),
            received: 0,
            baseline: (0, 0, 0),
            selected: None,
            newest: None,
            status: TopicPanelStatus::default(),
        }
    }

    pub fn binding(&self) -> Option<&TopicBinding> {
        self.binding.as_ref()
    }

    /// Shows `topic` of `source` from the next tick on, from its next message (the rows of
    /// the previous topic go). Binding the same topic again changes nothing while its stream
    /// is open; a closed one (its connection was removed) is opened again. If the topic
    /// cannot be subscribed, the panel keeps what it showed.
    pub fn bind(&mut self, source: SourceId, topic: String) -> Result<(), DataError> {
        let binding = TopicBinding { source, topic };
        if self.binding.as_ref() == Some(&binding) && self.stream.as_ref().is_some_and(|s| s.is_open()) {
            return Ok(());
        }
        let request = StreamRequest {
            source: binding.source.clone(),
            topic: binding.topic.clone(),
            max_rate_hz: self.limits.max_rate_hz,
            capacity: self.limits.stream_capacity,
            wake: Arc::clone(&self.wake),
        };
        let (stream, status) = self
            .data
            .call(|d, caller| {
                let stream = d.subscribe(caller, request)?;
                let status = d.stream_status(stream.id());
                Ok((stream, status))
            })
            .map_err(DataError::Broker)
            .and_then(|r| r)?;
        // Subscribed: only now the previous topic goes.
        self.unbind();
        let stats = status.map(|s| s.stats).unwrap_or_default();
        self.baseline = (stats.agent_dropped, stats.input_dropped, self.rows.dropped());
        self.stream = Some(stream);
        self.binding = Some(binding);
        self.refresh();
        Ok(())
    }

    /// Closes the stream and clears the rows (at the next tick).
    pub fn unbind(&mut self) {
        self.stream = None;
        self.binding = None;
        self.received = 0;
        self.selected = None;
        self.newest = None;
        self.rows.clear();
        self.status = TopicPanelStatus::default();
    }

    pub fn status(&self) -> &TopicPanelStatus {
        &self.status
    }

    pub fn is_paused(&self) -> bool {
        self.rows.is_paused()
    }

    pub fn pause(&mut self) {
        self.rows.pause();
    }

    pub fn resume(&mut self) {
        self.rows.resume();
    }

    /// Forgets the rows so far (at the next tick); the stream stays.
    pub fn clear(&mut self) {
        self.rows.clear();
        self.selected = None;
        self.newest = None;
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<&MessageRow> {
        self.rows.row(index)
    }

    /// What the kept and waiting messages weigh ([`approx_bytes`]); at most
    /// [`TopicPanelLimits::bytes`], or one message.
    pub fn bytes(&self) -> u64 {
        self.rows.weight()
    }

    /// Shows row `index` in the value tree; `None` (or a row that does not exist) follows the
    /// newest message again.
    pub fn select(&mut self, index: Option<usize>) {
        self.selected = index.and_then(|i| self.rows.row(i)).map(|r| Arc::clone(&r.message));
    }

    pub fn selected(&self) -> Option<&Arc<MessageEnvelope>> {
        self.selected.as_ref()
    }

    /// The message for the value tree: the selected one, else the newest row's.
    pub fn shown(&self) -> Option<&Arc<MessageEnvelope>> {
        self.selected.as_ref().or(self.newest.as_ref())
    }

    /// Once per frame: takes what the stream received, shows it in one commit, refreshes the
    /// status.
    pub fn tick(ops: &mut impl ListOps<TopicPanelService>) {
        ops.mutate(&mut |s| s.drain());
        ring::commit(ops, |s: &TopicPanelService| &s.rows, |s: &mut TopicPanelService| &mut s.rows);
        ops.mutate(&mut |s| {
            s.newest = s.rows.len().checked_sub(1).and_then(|last| s.rows.row(last)).map(|r| Arc::clone(&r.message));
            s.refresh();
        });
    }

    fn drain(&mut self) {
        let Some(stream) = &self.stream else { return };
        for message in stream.drain().items {
            self.received += 1;
            if self.status.type_name.as_deref() != Some(message.type_name.as_str()) {
                self.status.type_name = Some(message.type_name.clone());
            }
            let bytes = approx_bytes(&message.value);
            self.rows.push(MessageRow { number: self.received, message, bytes });
        }
    }

    fn refresh(&mut self) {
        let (Some(binding), Some(stream)) = (&self.binding, &self.stream) else { return };
        let id = stream.id();
        let (status, source) = self.data.call(|d, _| (d.stream_status(id), d.source(&binding.source))).unwrap_or_default();
        let (agent_base, input_base, ring_base) = self.baseline;
        let mut next = TopicPanelStatus {
            type_name: self.status.type_name.take(),
            online: source.is_some_and(|s| s.online),
            open: stream.is_open(),
            received: self.received,
            studio_dropped: self.rows.dropped() - ring_base,
            ..TopicPanelStatus::default()
        };
        if let Some(status) = status {
            next.rate_hz = status.stats.rate_hz;
            next.agent_dropped = status.stats.agent_dropped.saturating_sub(agent_base);
            next.studio_dropped += status.stats.input_dropped.saturating_sub(input_base) + status.dropped;
            next.error = status.error;
            next.retrying = status.retrying;
        }
        self.status = next;
    }
}
