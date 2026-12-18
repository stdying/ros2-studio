# tests

- `integration/`：Core + Fake Agent 集成测试（§15.1）。
- `compatibility/`：CDR、MCAP、rosbag2 与官方工具 / 真实 ROS 样本的对照测试。是一个只有测试的 crate（`ros2studio_compatibility`），因为对照要同时用到几个 Port crate（rosbag2 的 MCAP 存储由 `source-mcap` 读），而 Port crate 之间不能互相依赖（§4.2）。CDR 样本的对照在 `crates/domain` 里。
- `fixtures/`：测试样本（msg 定义、CDR 样本、录制文件），注明来源 Distribution。
