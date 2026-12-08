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
