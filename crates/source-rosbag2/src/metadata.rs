//! `metadata.yaml` of a rosbag2 bag (the part the Studio uses; unknown fields are ignored,
//! so every version since Foxy reads).

use serde::Deserialize;

/// `metadata.yaml` larger than this is refused (real ones are a few KB per topic).
pub(crate) const MAX_METADATA_BYTES: u64 = 16 << 20;

#[derive(Deserialize, Debug)]
pub(crate) struct Metadata {
    pub(crate) rosbag2_bagfile_information: BagInfo,
}

#[derive(Deserialize, Debug, Default)]
#[serde(default)]
pub(crate) struct BagInfo {
    pub(crate) version: u32,
    pub(crate) storage_identifier: String,
    pub(crate) topics_with_message_count: Vec<TopicWithCount>,
    pub(crate) compression_format: String,
    pub(crate) compression_mode: String,
    pub(crate) relative_file_paths: Vec<String>,
}

#[derive(Deserialize, Debug)]
pub(crate) struct TopicWithCount {
    pub(crate) topic_metadata: TopicMetadata,
    #[serde(default)]
    pub(crate) message_count: u64,
}

#[derive(Deserialize, Debug)]
pub(crate) struct TopicMetadata {
    pub(crate) name: String,
    #[serde(rename = "type")]
    pub(crate) type_name: String,
    #[serde(default)]
    pub(crate) serialization_format: String,
}

pub(crate) fn parse(text: &str) -> Option<BagInfo> {
    yaml_serde::from_str::<Metadata>(text).ok().map(|m| m.rosbag2_bagfile_information)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_jazzy_and_humble_metadata() {
        // Humble (version 5): QoS profiles as a YAML string, no type hash.
        let humble = r#"
rosbag2_bagfile_information:
  version: 5
  storage_identifier: sqlite3
  duration:
    nanoseconds: 3000
  starting_time:
    nanoseconds_since_epoch: 1690000000000000000
  message_count: 3
  topics_with_message_count:
    - topic_metadata:
        name: /chatter
        type: std_msgs/msg/String
        serialization_format: cdr
        offered_qos_profiles: "- history: 3\n  depth: 0\n"
      message_count: 3
  compression_format: ""
  compression_mode: ""
  relative_file_paths:
    - b_0.db3
  files:
    - path: b_0.db3
      starting_time:
        nanoseconds_since_epoch: 1690000000000000000
      duration:
        nanoseconds: 3000
      message_count: 3
"#;
        let info = parse(humble).unwrap();
        assert_eq!((info.version, info.storage_identifier.as_str()), (5, "sqlite3"));
        assert_eq!(info.relative_file_paths, ["b_0.db3"]);
        let topic = &info.topics_with_message_count[0];
        assert_eq!(
            (topic.topic_metadata.name.as_str(), topic.topic_metadata.type_name.as_str(), topic.message_count),
            ("/chatter", "std_msgs/msg/String", 3)
        );
        let jazzy =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/bags/jazzy/mcap/metadata.yaml")).unwrap();
        let info = parse(&jazzy).unwrap();
        assert_eq!((info.version, info.storage_identifier.as_str(), info.relative_file_paths.len()), (9, "mcap", 3));
        assert_eq!(info.topics_with_message_count.len(), 4);
        assert!(parse("not: [a bag").is_none());
        assert!(parse("other: 1").is_none());
    }
}
