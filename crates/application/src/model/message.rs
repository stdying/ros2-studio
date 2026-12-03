//! Messages on the timeline and time (spec §8.3, §8.4).

use std::sync::Arc;

use ros2studio_domain::cdr::DecodedMessage;
use serde::{Deserialize, Serialize};

use super::ids::SourceId;

/// A decoded message with its time semantics (spec §8.3). Missing times are `None`; they
/// are never made up or substituted with another kind of time.
#[derive(Clone, Debug)]
pub struct MessageEnvelope {
    pub source_id: SourceId,
    pub topic: String,
    pub type_name: String,
    /// Time in the source's clock domain.
    pub log_time_ns: i64,
    /// `log_time_ns` mapped onto the unified timeline (spec §8.5).
    pub timeline_time_ns: i64,
    pub publish_time_ns: Option<i64>,
    pub receive_time_ns: Option<i64>,
    pub header_time_ns: Option<i64>,
    pub frame_id: Option<String>,
    pub sequence: Option<u64>,
    pub value: Arc<DecodedMessage>,
}

impl MessageEnvelope {
    /// The message's time on `axis` (spec §8.4), if it has one.
    pub fn time(&self, axis: TimeAxis) -> Option<i64> {
        match axis {
            TimeAxis::Log => Some(self.log_time_ns),
            TimeAxis::Receive => self.receive_time_ns,
            TimeAxis::Header => self.header_time_ns,
        }
    }
}

/// Which time places messages on the timeline (spec §8.4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeAxis {
    #[default]
    Log,
    Receive,
    Header,
}

/// Live (the cursor follows the newest data) or playback (the Player moves it).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineMode {
    #[default]
    Live,
    Playback,
}

/// A half-open time interval `[start_ns, end_ns)` in nanoseconds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct TimeRange {
    start_ns: i64,
    end_ns: i64,
}

impl TimeRange {
    /// `None` if `end_ns < start_ns`.
    pub fn new(start_ns: i64, end_ns: i64) -> Option<TimeRange> {
        (start_ns <= end_ns).then_some(TimeRange { start_ns, end_ns })
    }

    /// Every representable time.
    pub const ALL: TimeRange = TimeRange { start_ns: i64::MIN, end_ns: i64::MAX };

    pub fn start_ns(&self) -> i64 {
        self.start_ns
    }

    pub fn end_ns(&self) -> i64 {
        self.end_ns
    }

    pub fn contains(&self, t_ns: i64) -> bool {
        self.start_ns <= t_ns && t_ns < self.end_ns
    }

    pub fn is_empty(&self) -> bool {
        self.start_ns == self.end_ns
    }

    pub fn duration_ns(&self) -> u64 {
        self.end_ns.abs_diff(self.start_ns)
    }

    /// The overlap of two ranges, if any.
    pub fn intersect(&self, other: &TimeRange) -> Option<TimeRange> {
        let range = TimeRange { start_ns: self.start_ns.max(other.start_ns), end_ns: self.end_ns.min(other.end_ns) };
        (range.start_ns < range.end_ns).then_some(range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use ros2studio_domain::cdr::decode;
    use ros2studio_domain::msgdef::TypeRegistry;

    #[test]
    fn envelopes_report_only_the_times_they_have() {
        let ty = TypeRegistry::new().add_message("std_msgs/UInt8", "uint8 data").unwrap();
        let value = Arc::new(decode(&ty, &Bytes::from_static(&[0, 1, 0, 0, 7])).unwrap());
        let envelope = MessageEnvelope {
            source_id: SourceId::new("file:a"),
            topic: "/n".into(),
            type_name: "std_msgs/msg/UInt8".into(),
            log_time_ns: 100,
            timeline_time_ns: 105,
            publish_time_ns: None,
            receive_time_ns: Some(101),
            header_time_ns: None,
            frame_id: None,
            sequence: None,
            value,
        };
        assert_eq!(envelope.time(TimeAxis::Log), Some(100));
        assert_eq!(envelope.time(TimeAxis::Receive), Some(101));
        assert_eq!(envelope.time(TimeAxis::Header), None, "no header time is made up");
    }

    #[test]
    fn time_ranges_are_half_open() {
        let r = TimeRange::new(10, 20).unwrap();
        assert!(r.contains(10) && r.contains(19) && !r.contains(20));
        assert_eq!(r.duration_ns(), 10);
        assert_eq!(TimeRange::new(20, 10), None);
        assert!(TimeRange::new(5, 5).unwrap().is_empty());
        assert_eq!(r.intersect(&TimeRange::new(15, 30).unwrap()), TimeRange::new(15, 20));
        assert_eq!(r.intersect(&TimeRange::new(20, 30).unwrap()), None);
        assert!(TimeRange::ALL.contains(i64::MIN) && TimeRange::ALL.duration_ns() == u64::MAX);
    }
}
