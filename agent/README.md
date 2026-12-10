# ROS Agent

C++17 rclcpp 节点 + gRPC 服务端（§6），ament_cmake / colcon 构建；是仓库中唯一链接 ROS 的部分。

- 只做 ROS I/O 与机器人端采集（Graph、订阅转发、写操作、录制、系统指标、Topic 统计、资源获取），不解码消息（§6.5 可选转换模块除外），不含业务逻辑。
- 协议定义在 `../contracts/proto/`（`ros2studio.agent.v1`），CMake 构建时用 gRPC 构建产物里的 protoc 和 `grpc_cpp_plugin` 生成 C++ 代码；另一位置可用 `-DROS2STUDIO_PROTO_DIR=...` 指定。
- **gRPC 来自 git 子模块 `../third_party/grpc`（v1.86.0）**，连同其中的 protobuf、abseil、c-ares、re2，编成静态库；OpenSSL 与 zlib 用系统的（rosdep 键 `libssl-dev`、`zlib`）。不使用系统的 gRPC / protobuf 包。
  - `cargo xtask agent` 会自动浅检出 gRPC 及构建所需的 10 个嵌套子模块（不需要 `git clone --recursive`，那会拉取全部嵌套子模块），并把 gRPC 安装到 `target/agent/<env>/grpc-<key>/`；`key` 取子模块提交号与编译选项的哈希，二者不变就不重新编译。
  - 直接用 colcon 构建时须传 `--cmake-args -DROS2STUDIO_GRPC_PREFIX=<该目录的绝对路径>`。
  - 测试用的消息包 `test_msgs/`（`ros2studio_agent_test_msgs`）在本包目录里面，colcon 和 rosdep 不会自己找到它：要么把它的路径也交给 colcon（`--base-paths agent agent/test_msgs`，`cargo xtask agent` 就是这样做的），要么不管它，这时 `test_type_definitions` 和 `test_subscribe` 被跳过；`rosdep install` 时加 `--skip-keys ros2studio_agent_test_msgs`。
  - 升级 gRPC：`git -C third_party/grpc fetch --depth 1 origin tag <新版本> && git -C third_party/grpc checkout <新版本>`，再 `git add third_party/grpc` 提交。

## 构建与测试

```sh
cargo xtask agent --container [jazzy]   # 在 ros:<distro>-ros-base（加 rosdep 依赖）中构建和测试，无需本机 ROS
cargo xtask agent [--deps]              # 在已 source 的 ROS 环境中；--deps 先 rosdep install（需 root）
```

colcon 的 build / install / log 目录在 `target/agent/<distro>[-container]/`。

端到端测试（Agent + ROS 发布者 + CLI，P2-04）：

```sh
cargo xtask agent --container [jazzy] --e2e   # 主机上构建 CLI，容器里构建 Agent 后运行 tools/e2e.sh
cargo xtask agent --e2e                       # 在已 source 的 ROS 环境中
```

容器里运行的是主机构建的 CLI，所以主机与镜像的 glibc 要同代（Ubuntu 24.04 主机配 Jazzy 镜像；CI 同此）。连接 Agent 的命令行用法：`ros2studio-cli --agent http://127.0.0.1:50151 graph | echo <topic> [--json]`。

### ARM64（机器人）

两种方式，产物相同（arm64 的 `install/` 目录，拷到装有同一 ROS Distribution 的机器人上 `source install/setup.bash` 即可运行）：

```sh
cargo xtask agent --container jazzy --arch arm64   # x86_64 主机上交叉编译，测试在 qemu-aarch64 中运行
cargo xtask agent --container jazzy                # 在 arm64 主机（ARM 开发板、CI 的 ubuntu-24.04-arm）上原生构建
```

交叉编译：
- 镜像 `ros2studio-agent-cross:<distro>-arm64-*`：在原生构建镜像上加 `g++-aarch64-linux-gnu`、`qemu-user`，以及作为 `/sysroot` 的 arm64 `ros:<distro>-ros-base` 文件系统（按 digest 拉取，不会改动本地 `ros:<distro>-ros-base` 标签的架构）和 arm64 的 OpenSSL、zlib 开发包。整个过程不需要 binfmt / 特权容器。
- gRPC 编两份：x86_64 版（`target/agent/<distro>-container/grpc-*`，与原生构建共用）提供 protoc 和 `grpc_cpp_plugin`；arm64 版（`target/agent/<distro>-arm64-cross/grpc-*`）提供库。
- Agent 用 `cmake/aarch64-linux-gnu.cmake` 构建；ament 的 linter 只在原生构建中运行，gtest 可执行文件逐个在 `qemu-aarch64 -L /sysroot` 下运行。qemu-user 中不同 DDS participant 之间发现不了彼此，所以依赖其他 participant 的用例（`*WithPeers.*`）在 qemu 下跳过；它们在 arm64 原生构建（CI 的 `ubuntu-24.04-arm`）中运行。
- 产物在 `target/agent/<distro>-arm64-cross/install/`。

## 运行

```sh
source target/agent/jazzy/install/setup.bash
ros2 launch ros2studio_agent agent.launch.py [params_file:=my_agent.yaml]
ros2 run ros2studio_agent agent --ros-args --params-file config/agent.yaml
```

参数见 `config/agent.yaml`：监听地址与端口（默认 `127.0.0.1:50151`；非回环地址在支持 TLS 与令牌（P7-02）之前拒绝启动）、`robot_id`、心跳间隔、会话数与各项限额（订阅数、限速、单条消息大小、每个会话的发送队列）、Graph 增量历史长度与可选的轮询周期。

订阅只能用于 Agent 所在 ROS 环境里装了的消息类型（`GenericSubscription` 要加载该类型的 type support 库）：机器人上自定义的消息包要在启动 Agent 的同一个环境里 source。类型定义从同一环境的 `share/<包>/msg/*.msg` 读取。

## 结构

| 路径 | 内容 |
| --- | --- |
| `src/config.cpp` | 参数声明、校验（§14.1） |
| `src/session.cpp` | 会话表：Hello 打开，Heartbeat 续期，三个心跳周期未续期即过期 |
| `src/agent_service.cpp` | gRPC 服务（callback API）：Hello / Heartbeat、GetGraph / WatchGraph、Subscribe / GetTypeDefinition，其余 rpc 暂为 UNIMPLEMENTED |
| `src/graph.cpp` | Graph 状态、差分、Action 推断；`GraphStore`：单调 cursor 与有界增量历史 |
| `src/graph_monitor.cpp` | 独立线程：收到 ROS Graph 事件后采集整张 Graph 交给 `GraphStore` 差分 |
| `src/streams.cpp` | 服务端流登记表：有新数据时唤醒，会话过期或 Agent 退出时结束流 |
| `src/topic_hub.cpp` | 共享的 ROS 订阅（`GenericSubscription`）：同一 Topic、类型、QoS 的客户端共用一个，最后一个离开时释放；TRANSIENT_LOCAL 的每个客户端单独一个，各自从 DDS 拿到发布端的历史消息 |
| `src/qos.cpp` | QoS 与协议互转；按发布者自适应的默认 QoS（同 rosbag2）与客户端覆盖 |
| `src/send_queue.cpp` | 每个会话的有界发送队列：每个订阅限速、超大消息只留元数据，满时丢弃整个会话最旧的消息 |
| `src/subscribe_stream.cpp` | Subscribe 流：先发 `Subscribed`，再从发送队列取批次 |
| `src/type_definitions.cpp` | 从 ament 索引拼出类型定义（主类型 + 依赖，与 rosbag2 相同的格式），带缓存 |
| `src/agent.cpp` | 组装节点 `ros2studio_agent` 与 gRPC 服务端；gRPC 在自己的线程上，与 rclcpp executor 互不阻塞 |
| `test/` | 配置、会话、握手（gRPC 测试客户端）、Graph 模型与 GetGraph / WatchGraph、发送队列、类型定义、Subscribe、目标 Distribution 能力探测 |
| `test_msgs/` | 包 `ros2studio_agent_test_msgs`：只给测试用的自定义消息类型（Agent 不以它构建），与 Agent 一起由 colcon 构建 |
| `cmake/aarch64-linux-gnu.cmake` | arm64 交叉编译的 CMake toolchain 文件 |

## tools/

在 ROS 环境里运行的开发工具，不属于 Agent 本身，也不参与 colcon 构建。

- `cdr_samples.sh generate|check [distro]`：在官方容器 `ros:<distro>-ros-base` 中运行 `cdr_samples.py`，生成或核对 `tests/fixtures/cdr/<distro>/` 的 CDR 对照样本（P1-03）。CI 的 agent 任务每次运行 `check`。
- `e2e.sh <ros2studio-cli> <install>`：Agent + CLI 端到端测试（`cargo xtask agent --e2e` 调用）。启动 Agent、`ros2 topic pub` 发布标准类型和 `ros2studio_agent_test_msgs/Custom`，用 CLI 检查 connect、graph、echo（文本与 JSON，自定义类型按 Agent 发来的定义解码），以及 Agent 重启后 echo 自动接上。每次用随机的 `ROS_DOMAIN_ID` 与端口，发现范围限于本机。
- `bench.sh <link_bench> <install> [秒]` 与 `load_pub.py`：回环上的传输初测（P2-04）：1 kHz × 100 B、10 Hz × 1 MB，以及大流量期间每 100 ms 一次 `GetGraph` 的往返时间。`link_bench` 是 `crates/agent-client/examples/link_bench.rs`（`cargo build --release -p ros2studio_agent_client --example link_bench`）。
