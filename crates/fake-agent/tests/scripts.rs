//! The example scripts in `scripts/` parse and build; scripts are checked strictly.

use std::fs;
use std::path::Path;

use ros2studio_fake_agent::{FakeAgent, FakeError, Script};

#[test]
fn example_scripts_build() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
    let mut count = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let script = Script::parse(&fs::read_to_string(&path).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        script.build(FakeAgent::new(&script.robot_id)).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        count += 1;
    }
    assert!(count >= 3);
}

#[test]
fn script_errors() {
    let parse = |text: &str| Script::parse(text).err().map(|e| e.to_string());
    assert!(parse(r#"{"robot_id": "r", "events": [{"after_ms": 1, "action": "explode"}]}"#).unwrap().contains("unknown variant `explode`"));
    assert!(parse(r#"{"robot_id": "r", "colour": 1}"#).unwrap().contains("unknown field `colour`"));
    // A message that does not fit its type fails when the script is built.
    let script = Script::parse(
        r#"{"robot_id": "r", "types": {"std_msgs/msg/String": "string data"},
            "topics": [{"name": "/t", "type": "std_msgs/msg/String", "messages": [{"data": 5}]}]}"#,
    )
    .unwrap();
    let err = script.build(FakeAgent::new("r")).err().unwrap();
    assert!(matches!(err, FakeError::Json(_)), "{err}");
    assert_eq!(err.to_string(), "invalid message: `data` is not a `string` value");
}

#[test]
fn rates_out_of_range_are_refused() {
    use ros2studio_domain::error::{CodedError, ErrorCode};
    for rate in ["1e-30", "1e10", "-1"] {
        let script = Script::parse(&format!(
            r#"{{"robot_id": "r", "types": {{"std_msgs/msg/String": "string data"}},
                "topics": [{{"name": "/t", "type": "std_msgs/msg/String", "rate_hz": {rate}, "messages": [{{"data": "x"}}]}}]}}"#
        ))
        .unwrap();
        let err = script.build(FakeAgent::new("r")).err().unwrap();
        assert!(matches!(err, FakeError::Script(_)), "{rate}: {err}");
        assert_eq!(err.code(), ErrorCode::InvalidArgument);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        // `run` publishes nothing at a negative rate, and refuses the others.
        assert_eq!(script.run(&FakeAgent::new("r"), runtime.handle()).is_err(), rate != "-1", "{rate}");
    }
}

/// Events keep their times while the Agent is offline; overlapping windows end with the
/// last of them.
#[test]
fn events_during_an_offline_window_keep_their_times() {
    let script = Script::parse(
        r#"{"robot_id": "r", "events": [
            {"after_ms": 1000, "action": "offline", "for_ms": 2000},
            {"after_ms": 1500, "action": "offline", "for_ms": 500},
            {"after_ms": 1600, "action": "add_node", "name": "/during"}
        ]}"#,
    )
    .unwrap();
    let agent = script.build(FakeAgent::new("r")).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
    script.run(&agent, runtime.handle()).unwrap();
    runtime.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(1700)).await;
        assert!(!agent.is_online());
        // The second window has passed, the first has not.
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        assert!(!agent.is_online());
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        assert!(agent.is_online());
    });
    let graph = runtime.block_on(ros2studio_application::port::RosLink::get_graph(&agent)).unwrap();
    assert!(graph.nodes.iter().any(|n| n.name == "/during"));
}

/// Aborting the script's tasks also stops the end of an offline window.
#[test]
fn aborting_the_script_stops_its_offline_windows() {
    let script = Script::parse(r#"{"robot_id": "r", "events": [{"after_ms": 100, "action": "offline", "for_ms": 1000}]}"#).unwrap();
    let agent = script.build(FakeAgent::new("r")).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
    let tasks = script.run(&agent, runtime.handle()).unwrap();
    runtime.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!agent.is_online());
        for task in &tasks {
            task.abort();
        }
        tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
        // Nobody brings it back: the script stopped.
        assert!(!agent.is_online());
    });
}
