//! `RosLink` implementation over the ROS2 Studio Agent protocol `ros2studio.agent.v1` (gRPC, spec §6).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Protocol DTOs stay private to this crate: the public API
//! is [`AgentLink`] and its constants.
//!
//! - DTO → Port types in `convert`; gRPC status → [`LinkError`](ros2studio_application::port::LinkError)
//!   in `status` (the error code of the status details, never the peer's text).
//! - Message payloads arrive as `bytes::Bytes` slices of tonic's receive buffer and reach
//!   `domain::cdr::decode` without a copy; small ones are copied out
//!   ([`cdr::retain`](ros2studio_domain::cdr::retain)) so that they do not pin the buffer.

mod convert;
mod link;
mod status;
#[cfg(test)]
mod tests;

pub use link::{AgentLink, CALL_TIMEOUT, CONNECT_TIMEOUT, DEFAULT_PORT, MAX_GRAPH_BYTES};

/// Code generated from `contracts/proto` (messages, the `Agent` gRPC client, and for tests
/// the server). Crate-private: protocol DTOs never leave this crate (spec §4.3-3).
#[allow(dead_code, unreachable_pub, clippy::all, clippy::pedantic)]
pub(crate) mod proto {
    tonic::include_proto!("ros2studio.agent.v1");
}

#[cfg(test)]
mod dto_tests {
    use super::proto;
    use prost::Message;

    #[test]
    fn messages_round_trip() {
        let hello = proto::HelloRequest {
            header: Some(proto::RequestHeader { correlation_id: "c-1".into(), session_id: String::new() }),
            protocol_version: Some(proto::ProtocolVersion { major: 1, minor: 0 }),
            client_id: "studio-test".into(),
            token: String::new(),
            previous_session_id: "0123".into(),
        };
        let bytes = hello.encode_to_vec();
        assert_eq!(proto::HelloRequest::decode(bytes.as_slice()).expect("decode"), hello);
    }

    #[test]
    fn optional_times_stay_absent() {
        let m = proto::RawMessage { receive_time_ns: 5, size: 4, cdr: vec![0, 1, 0, 0].into(), ..Default::default() };
        let back = proto::RawMessage::decode(m.encode_to_vec().as_slice()).expect("decode");
        assert_eq!(back.publish_time_ns, None);
        assert_eq!(back.sequence, None);
    }

    #[test]
    fn subscribe_stream_starts_with_subscribed() {
        let event = proto::SubscribeEvent {
            event: Some(proto::subscribe_event::Event::Subscribed(proto::Subscribed {
                subscription_id: 7,
                r#type: "std_msgs/msg/String".into(),
                qos: None,
                definition: None,
            })),
        };
        let back = proto::SubscribeEvent::decode(event.encode_to_vec().as_slice()).expect("decode");
        assert!(matches!(back.event, Some(proto::subscribe_event::Event::Subscribed(s)) if s.subscription_id == 7));
    }

    #[test]
    fn error_codes_match_the_spec() {
        // Spec §7.4 lists 13 codes; the enum adds UNSPECIFIED = 0.
        assert_eq!(proto::ErrorCode::ResyncRequired as i32, 12);
        assert_eq!(proto::ErrorCode::Internal as i32, 13);
        assert_eq!(proto::ErrorCode::from_str_name("ERROR_CODE_NOT_FOUND"), Some(proto::ErrorCode::NotFound));
    }

    #[test]
    fn the_client_type_exists() {
        // The generated client compiles against tonic's channel (no connection made).
        fn takes(_: Option<proto::agent_client::AgentClient<tonic::transport::Channel>>) {}
        takes(None);
    }
}
