# ROS2 Studio — Claude Code 工作约定

ROS2 Studio 是跨平台的 ROS 2 数据可视化与运行监控平台。Studio（Rust Core + Qt 6.12 桌面端）**不链接 ROS**；本机和远程机器人一律通过 gRPC 连接跑在 ROS 机器上的 C++ rclcpp **ROS Agent**。

- 规范（唯一依据）：`docs/spec/ros2-studio-v1.3.md`，下文用 `§x.y` 引用其章节。
- 任务清单：`docs/tasks/README.md`；每个阶段一个文件 `docs/tasks/P0.md` … `P10.md`。
- 桌面端结构沿用《Rust + Qt 模板工程》：`docs/design/rust-qt-template-design.md`（规范中的“模板工程”）。

## 执行任务的流程

1. 读 `docs/tasks/README.md`，确认任务的依赖都已完成；再读该任务全文和它引用的规范章节。
2. 只做任务“范围”里的内容；“不做”里的内容和其他任务的内容不要顺手做。
3. 先写或同时写测试；完成后运行 `cargo xtask check`、`cargo xtask test`，以及任务验收里列出的其他命令。
4. 逐条核对任务的“验收标准”，全部满足才算完成。
5. 在 `docs/tasks/README.md` 把状态改为“完成”，并在任务的“完成记录”里写：做了什么、偏离规范之处及原因、遗留问题。
6. 规范有歧义或与现实冲突时（例如某个 rclcpp API 在目标 Distribution 上不可用）：不得自行改变冻结项（§16.3）；把问题和建议方案写进完成记录，停下来告诉用户。
7. 带 🔬 的任务含技术验证（§16.1），结论必须写进完成记录。

## 不可违反的架构规则（§2.2、§2.3、§3.3、§4.3、§16.3）

- Rust workspace 的任何 crate 不得依赖 ROS；`agent/` 是唯一链接 ROS 的部分。本机数据也经本机 Agent（回环地址）。
- 依赖只向下：`apps/*` → `application` → `domain`。`application` 不依赖 Qt、cxx-qt、Protobuf、gRPC、Wasmtime 或任何 Port 实现 crate；只通过 Port trait（`RosLink`、`DataSource`、`RecordSink`、`PluginRuntime`、`WorkspaceStore`）使用外部能力。
- 协议 DTO、Wasmtime 类型只出现在各自的实现 crate 内部。
- **服务之间只经 Service Broker 协作**：不互相持有引用，不建无类型的全局 API；高频数据不走事件总线；事件在当前调用返回后才分发（不重入）。
- **五类对象分层**：Component 不访问任何服务；Panel 只经 Broker 取得服务，不自行订阅、缓存或管理时间；Plugin 只经 WIT 和 Broker；Workspace 只保存引用与配置。
- 时间统一由 Data Engine 的 Timeline 管理；所有 Panel 按同一时间游标取数据。
- Agent 只做 ROS I/O 与机器人端采集（录制、系统指标、Topic 统计、资源获取），**不解码消息**；唯一例外是 §6.5 的可选转换模块。
- 对机器人的写操作，权限判定在 Agent；Broker 的能力检查主要约束插件。
- 插件只能使用 WIT 接口和 §11.1 Component 目录中公开的组件；不能提供 QML、JS 或原生代码。
- V1 不启停进程、不管理 Launch（Agent 的 Runtime Adapter 只预留位置）。

## 线程与服务形状（§7）

- 服务与 Broker 是住在 UI 线程（CLI 为主循环）上的**单线程同步对象**；方法立即返回，耗时操作返回 `op_id`，结果以事件送达。服务里不出现 `async`。
- 后台：tokio（`RosLink`、下载）、解码线程池、文件线程池（MCAP、查询、Studio 端录制）、插件线程池（WASM）。结果经 `Poster<M> = Arc<dyn Fn(M) + Send + Sync>` 投递回服务线程。
- `Generation` 两级：连接代号、请求代号；不是当前代号的消息直接丢弃，并取消对应的流或调用。
- 高频数据：队列由空变非空时投递一次 `Wake`，UI 每帧 `tick()` 取空队列；列表一律走 `ListOps` / `list::run` 并按帧合并；测试用 `testing::StrictList`。
- 适配层每次调用后先处理事件，再同步状态，`status` 最后变。

## 代码约定

- Rust 1.95+（MSRV，§14.4），edition 2021；提交 `Cargo.lock`；`rustfmt` + `clippy -D warnings` 必须干净。示例插件目标 `wasm32-wasip2`。
- 错误：每个模块一个 `enum`，实现 `code()` 与 `retryable()`；错误码见 §7.4。不 panic 到线程边界之外；不用 `Result<_, String>`。插件 trap 只让该插件进入 `Failed`。
- ID 一律不透明 newtype；时间字段缺失用 `None`，不伪造（§8.3）。
- 所有队列、缓存、消息大小、查询结果、插件内存都有上限（§8.8、§12.2、§14）。
- 日志用 `tracing`，带 `correlation_id`；不记录令牌。
- 代码标识符、注释用英文；文档、任务记录用中文。
- Agent：C++17、ament_cmake、ROS 2 代码风格；代码保持小。

## 常用命令（§14.4）

| 命令 | 说明 |
| --- | --- |
| `cargo xtask doctor` | 检查工具链 |
| `cargo xtask check` | fmt + clippy + 依赖方向检查 |
| `cargo xtask test` | 无 Qt、无 ROS 的全部测试 |
| `cargo xtask proto` / `cargo xtask wit` | 生成并检查协议 / WIT 兼容性 |
| `cargo xtask plugins` | 构建示例插件 |
| `cargo xtask run [--agent 地址]` | 运行桌面端（需要 Qt 6.12，`QMAKE` 指向它） |
| `cargo xtask agent` | 在已 source 的 ROS 环境中构建并测试 Agent |
| `cargo xtask dist` | 打包桌面端 |

## cxx-qt 0.10 注意

- 可安全调用的 `#[inherit]` 方法（如 `index`）和继承的信号放在 `unsafe extern "RustQt"` 块；`begin*` / `end*` 声明为 `unsafe fn`。
- Qt 在 `begin*` 时可能同步回调 `rowCount()` / `data()`，调用原语时不得持有服务的可变借用。
- 头文件列在 `cpp_files` 才会跑 moc；新 QML 文件要加到 `build.rs` 的 `qml_files`。
