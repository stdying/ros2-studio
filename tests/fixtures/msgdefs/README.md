# msgdefs

msg/srv 定义原文，供 `crates/domain` 的定义解析测试使用（P1-01，`crates/domain/tests/msgdefs.rs`）。

- 来源：ROS 2 **Jazzy** 二进制安装（`/opt/ros/jazzy/share/<包>/{msg,srv}/`），2026-12-02 复制，未作修改。
- 目录：`jazzy/<包>/{msg,srv}/`；不含 `action/`（V1 不解析 action 定义）。
- `builtin_interfaces` 不在任务列出的包里，是其他包的依赖（`Time`、`Duration`），一并复制。
- `test_msgs` 是 rosidl 的测试接口，覆盖全部基本类型、定长/有界/无界数组、默认值、常量和 `wstring`，供 CDR 编解码对照样本使用（P1-03）。本机未安装，2026-12-03 从官方容器 `ros:jazzy-ros-base` 安装 `ros-jazzy-test-msgs` 后复制。

| 包 | 版本 | msg | srv | 许可证 |
| --- | --- | --- | --- | --- |
| builtin_interfaces | 2.0.4 | 2 | 0 | Apache-2.0 |
| std_msgs | 5.3.8 | 30 | 0 | Apache-2.0 |
| geometry_msgs | 5.3.8 | 33 | 0 | Apache-2.0 |
| sensor_msgs | 5.3.8 | 27 | 1 | Apache-2.0 |
| nav_msgs | 5.3.8 | 8 | 4 | Apache-2.0 |
| tf2_msgs | 0.36.23 | 2 | 1 | BSD-3-Clause |
| diagnostic_msgs | 5.3.8 | 3 | 2 | Apache-2.0 |
| visualization_msgs | 5.3.8 | 12 | 1 | Apache-2.0 |
| rcl_interfaces | 2.0.4 | 13 | 8 | Apache-2.0 |
| lifecycle_msgs | 2.0.4 | 4 | 4 | Apache-2.0 |
| test_msgs | 2.0.4 | 13 | 3 | Apache-2.0 |

新增 Distribution 时放到同级目录（如 `humble/`），并在测试里加上对应的遍历。
