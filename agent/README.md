# ROS Agent（占位）

C++17 rclcpp 节点 + gRPC 服务端（§6），ament_cmake / colcon 构建；是仓库中唯一链接 ROS 的部分。

- 只做 ROS I/O 与机器人端采集（Graph、订阅转发、写操作、录制、系统指标、Topic 统计、资源获取），不解码消息（§6.5 可选转换模块除外），不含业务逻辑。
- 协议定义在 `../contracts/proto/`（`ros2studio.agent.v1`）。
- 目前只是供 CI 构建的空 ament_cmake 包（P0-03）；完整包结构与构建在 P2-01 建立；`cargo xtask agent` 封装 `colcon build` / `colcon test`。

## tools/

在 ROS 环境里运行的开发工具，不属于 Agent 本身，也不参与 colcon 构建。

- `cdr_samples.sh generate|check [distro]`：在官方容器 `ros:<distro>-ros-base` 中运行 `cdr_samples.py`，生成或核对 `tests/fixtures/cdr/<distro>/` 的 CDR 对照样本（P1-03）。
