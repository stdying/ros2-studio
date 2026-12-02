# ROS2 Studio V1.3 工程实施规范

Nov 26, 2026 · @且

## 0. 文档信息与变更摘要

V1.3 把 ROS2 Studio 从“监听、展示、编辑工具”扩展为**ROS 2 数据可视化与运行监控平台**：新增 Monitor、完整的 Data Engine（Timeline、多源同步、Recorder、Query Engine）、五个可视化 Panel、WASM 插件平台和作为核心治理层的 Service Broker。V1.2 的进程与通信架构保持不变：Studio 不链接 ROS，经机器人上的 Agent 接入。

| 项目 | 内容 |
| --- | --- |
| 版本 | V1.3 |
| 基于 | V1.2（2026-11-23）《架构方案（移除代码编辑器方向）》 |
| 产品定位 | ROS 2 数据可视化与运行监控平台 |
| 首发 UI | Qt 6.12 LTS / QML |
| Studio | Rust Core（库）+ Qt 桌面端，不链接 ROS |
| ROS 接入 | ROS Agent：C++ rclcpp 节点；本机和远程机器人一律经 Agent |
| 插件 | Wasmtime + WIT |

**V1.2 → V1.3 变更**

| # | 变更 | 章节 |
| --- | --- | --- |
| T1 | 产品定位改为“数据可视化与运行监控平台”；V1 仍不做 Launch / Process 管理 | §1 |
| T2 | Service Broker 升为 P0 核心治理层：服务注册与发现、生命周期、事件、权限、插件桥接 | §5 |
| T3 | Data Engine 扩展：数据源（Live、Remote、File）、Timeline、多源时间同步、Player、Recorder、Query Engine | §8 |
| T4 | Recorder 两端都支持：Agent 端完整录制 + 拉取文件；Studio 端录制所见数据，标注缺口 | §6.6、§8.6 |
| T5 | 新增 Monitor 模块：Diagnostics、系统资源、Topic 频率与延迟、QoS 兼容性、数据中断、Node 消失、TF 异常、错误事件；Agent 新增系统指标采集 | §9、§6.7 |
| T6 | 新增 MUST Panel：Image、基础 3D、Map、TF、Diagnostics | §11 |
| T7 | 明确 Component / Panel / Service / Plugin / Workspace 五类对象的分层 | §3.3、§11 |
| T8 | 插件平台改为 Wasmtime + WIT：后台插件 + 声明式 Panel | §12 |
| T9 | 本机数据（Live Source）经回环地址上的本机 Agent 获取，从而保持 Studio 不链接 ROS | §6、§8.2 |
| T10 | QUIC 作为 Agent 传输的预留选项（gRPC 仍为基线） | §6.1 |

**本版采用的假设**（来自讨论中的 Remote Source 描述，如有不同请指出）：

- Remote Source 描述里的 Live Source 直连本机 DDS，本版改为经本机 Agent，以维持“Studio 不链接 ROS”。
- Agent 里的 Message Decoder 不采用：Agent 仍不解码，只在可选的过滤与压缩模块里理解消息内容（§6.5）。
- Agent 里的 Runtime Adapter（远程进程与 Launch 管理）只预留位置，V1 不实现。

## 1. 产品定位与范围

ROS2 Studio 是面向机器人开发者的跨平台桌面平台，帮助观察、分析和诊断机器人运行过程：实时数据可视化、录制与回放、运行监控与故障诊断、参数与消息编辑、插件扩展。它不是代码编辑器，V1 也不启停进程。

### 1.1 规范级别

- **MUST**：V1 必须满足。
- **SHOULD**：强烈建议；偏离时记录原因。
- **MAY**：可选，不阻塞 V1 发布。

### 1.2 V1 能力

| 模块 | 能力 | 级别 |
| --- | --- | --- |
| 接入 | 本机与远程机器人一律经 ROS Agent；一个客户端可同时连接多个 Agent | MUST（多连接 SHOULD） |
| 接入 | 兼容连接 foxglove\_bridge | SHOULD |
| Graph | 发现 Node、Topic、Service、Action 及其关联；显示 QoS | MUST |
| Data Engine | 订阅任意类型 Topic（含自定义消息），Studio 侧无需编译消息类型 | MUST |
| Data Engine | Timeline：实时与回放共用时间轴；多数据源时间同步 | MUST |
| Data Engine | 打开 MCAP 并回放（播放、暂停、倍速、跳转） | MUST |
| Data Engine | 打开 rosbag2（MCAP 存储）；rosbag2 sqlite3 存储 | MUST；sqlite3 MAY |
| Data Engine | 录制 MCAP：Agent 端完整录制并拉取文件；Studio 端录制所见数据 | MUST |
| Data Engine | Query Engine：按时间范围、Topic、字段条件查询缓存和文件 | MUST |
| Monitor | Diagnostics、系统资源、Topic 频率与延迟、QoS 兼容性、数据中断、Node 消失、TF 异常、错误事件与告警 | MUST |
| 可视化 | Topic（Raw Messages）、Log、Table、Plot、Image、基础 3D、Map、TF、Diagnostics Panel | MUST |
| 编辑 | 参数读写、发布消息、调用 Service | MUST |
| 编辑 | Lifecycle 状态查询与切换 | MAY |
| 插件 | Wasmtime + WIT 后台插件（消息处理器、诊断规则、数据源）+ 声明式 Panel；本地安装 | MUST |
| 工作区 | 保存/恢复布局、Panel、数据源、Topic 选择、Dashboard、时间轴状态 | MUST |
| 自动化 | 不依赖 Qt 的 CLI：连接、Graph、订阅、编辑、录制、查询 | MUST |

### 1.3 V1 非目标

- 代码编辑器、通用 IDE、代码工程管理。
- 启动、停止、重启进程；执行或编辑 Launch；配置文件管理（Agent 保留 Runtime Adapter 位置，留待后续）。
- Studio 侧链接 ROS 库或编译消息类型。
- 完整替代 RViz2；3D 只做基础能力（§11.4）。
- 插件市场与在线分发（P2）；插件嵌入任意 QML 或原生代码。
- 多租户云平台；共享的服务端 Core。
- 移动端 App（架构预留）。

### 1.4 平台范围

| 组件 | Linux | Windows | macOS | iOS / Android |
| --- | --- | --- | --- | --- |
| Studio 桌面端（Qt 6.12 + Core） | MUST | SHOULD | SHOULD | — |
| CLI | MUST | SHOULD | SHOULD | — |
| Core 库（无 UI）可编译 | MUST | MUST | MUST | MAY（仅编译检查） |
| ROS Agent | MUST | MAY | — | — |

### 1.5 与定制业务网关的边界

Studio Agent 是通用网关：任意 Topic、原样转发、面向开发者。面向终端用户的产品 App 需要的定制业务网关（固定 Topic、业务 Protobuf、Draco 等）是独立产品，不属于 Studio V1，可与通用 Agent 同时运行在机器人上。

## 2. 总体架构

系统由 Studio 客户端进程和 ROS Agent 进程组成。客户端内部是模板工程的分层：QML 桌面壳与 Component System 在上，Rust Core 在下，所有服务经 Service Broker 注册与协作；唯一的跨进程边界是 Core 与 Agent 之间的版本化协议。

### 2.1 架构图

下图是组件与进程的对应关系；依赖只向下。

```text
Studio 客户端进程（Windows / macOS / Linux，不链接 ROS）
  Qt6 / QML 桌面壳                导航、Dock 布局、Dashboard、时间轴与播放控制
        │
  Panel Renderer + Component      Panel 由 Component 组成：Tree、Chart、ImageView、SceneView、MapView…
        │
  Qt 适配层（cxx-qt）             只转发：方法、信号、qproperty；帧注册表交付大数据
        │
  Service Broker                  注册与发现 · 生命周期 · 事件 · 权限与能力 · 插件桥接
        │
  ┌─────────────┬─────────────┬──────────────┬──────────────┬──────────────┐
  Data Engine    Monitor        Panel / 工作区   Graph / 编辑     Plugin Host
  数据源·时间轴    规则·告警        定义·绑定        参数·发布·TF     Wasmtime·WIT
  录制·查询        健康状态         布局保存
        │                                               │
  domain（纯计算：CDR、时间同步、TF 数学、查询表达式）     Port 实现（agent-client · MCAP/rosbag2 · plugin-host）
                                                        │
                                                        │ Agent 协议：gRPC + TLS（QUIC 预留）
                                                        ▼
ROS Agent（C++ rclcpp；每台机器人一个，本机为回环 Agent）
  ROS Graph       订阅转发          写操作            录制            系统指标
  快照·增量·QoS     CDR+类型定义      参数·发布         本地 MCAP        CPU·内存·网络
                   限速·可选转换      Service·审计      分段下载         Topic 统计
        │ DDS
ROS 2 节点（Studio 不启停）
```

Panel 只经 Service Broker 取得 Data Engine、Monitor 等服务；跨进程的只有 Port 实现到 Agent 这一步。Agent 的 Runtime Adapter（进程与 Launch 管理）只预留位置，V1 不实现。

### 2.2 五条边界

| 边界 | 负责 | 不负责 |
| --- | --- | --- |
| Agent 管接入 | ROS Graph、订阅转发、写操作、机器人端录制与系统指标采集、认证与权限 | 消息解码、缓存、业务状态 |
| Data Engine 管数据 | 数据源、解码、时间轴、同步、缓存、查询、录制、回放 | UI 绘制、健康判定 |
| Monitor 管健康 | 指标与事件的采集、规则、健康状态、告警 | 数据存储、进程控制 |
| Panel 管展示 | 业务呈现与交互；只通过 Data Engine、Monitor 等服务取数 | 自行订阅、缓存、时间管理 |
| Plugin 管扩展 | 经 WIT 接口扩展数据源、处理器、诊断规则、声明式 Panel | 绕过 Service Broker 访问内部模块 |

Workspace 管组合：保存以上对象的布局与配置。

### 2.3 架构原则

1. Studio 不链接 ROS；本机与远程的 ROS 交互都经 Agent 协议完成。
2. Agent 只做 ROS I/O 与机器人端采集，不解码消息（§6.5 可选转换除外）。
3. Core 不依赖 Qt；Qt 适配层只转发，QML 只做展示与组装。
4. 模块之间只经 Service Broker 登记的领域接口协作，不相互持有内部实现；不存在无边界的全局 API。
5. 同步调用、异步事件、流式数据是三种不同的接口形式，分别定义（§5.3）。
6. 先统一数据模型，再扩展可视化：Panel 不各自实现订阅、缓存或时间管理。
7. 插件在 WASM 沙箱内运行，只拥有显式授予的能力。
8. 判断代码放哪：换 UI 后还需要的放 Core；与时间有关的归 application，纯计算归 domain；换 ROS 接入方式后还需要的，不放 Agent。

### 2.4 部署方式

| 方式 | Studio | Agent | 连接 |
| --- | --- | --- | --- |
| 本机（Live Source） | Linux 开发机 | 同一台机器，监听回环地址 | 本机回环，仅限当前用户 |
| 远程（Remote Source） | Windows / macOS / Linux | 机器人或 Linux 主机 | gRPC + TLS，令牌认证 |
| 多机器人 | 一个客户端 | 多个 Agent | 每个 Agent 一个独立连接与数据源 |
| 多客户端 | 多个客户端 | 同一个 Agent | 各自订阅；写操作受授权控制 |

开发 PC 不需要加入机器人的 DDS 网络；断线重连、认证、压缩都在 Agent 协议层统一处理。Agent 由用户、systemd 或 Launch 启动，不归 Studio 管。

## 3. 模块职责与对象分层

Core 由 Service Broker 和九个服务组成；Agent 提供六类机器人端能力。Component、Panel、Service、Plugin、Workspace 五类对象分层明确，不混用。

### 3.1 Core 服务

| 服务 | 负责 | 不负责 |
| --- | --- | --- |
| Service Broker | 服务注册与发现、生命周期、事件总线、权限与能力、插件桥接（§5） | 业务逻辑；高频数据搬运 |
| ConnectionService | Agent 连接、版本协商、认证、重连、重新同步；每个连接对应一个数据源 | 业务数据 |
| GraphService | Graph 快照与增量、关联计算、QoS 信息 | 启停节点 |
| DataEngine | 数据源、解码、Timeline、同步、缓存、Player、Recorder、Query Engine（§8） | UI 绘制、健康判定 |
| MonitorService | 指标与事件采集、规则、健康状态、告警（§9） | 数据存储 |
| TransformService | TF 缓冲与坐标变换查询（供 3D、Map、TF Panel 与 Monitor 使用） | 绘制 |
| EditService | 参数读写、消息发布、Service 调用、Lifecycle；校验、历史、恢复 | 权限判定（由 Agent 做） |
| PanelService | Panel 定义、实例、配置、绑定、生命周期 | Renderer 实现 |
| WorkspaceService | 工作区持久化（§13.1） | 凭据明文存储 |
| PluginHost | WASM 插件的加载、隔离、资源限制、版本与依赖（§12） | 插件业务逻辑 |

### 3.2 Agent 能力

| 类别 | 能力 | 级别 |
| --- | --- | --- |
| Graph | Node、Topic、Service、Action、QoS 的快照与增量 | MUST |
| 订阅 | 转发 CDR 与类型定义；限速；可选转换 | MUST（转换 MAY） |
| 写 | 参数、发布、Service 调用 | MUST |
| 录制 | 机器人端 MCAP 录制、文件列表与分段下载 | MUST |
| 监控 | 系统资源采集；Topic 频率统计（不转发内容） | MUST |
| 运行时 | Runtime Adapter（进程与 Launch 管理） | 预留，V1 不实现 |

### 3.3 五类对象

| 对象 | 职责 | 所在层 | 示例 |
| --- | --- | --- | --- |
| Component | 可复用的 UI 基础组件，不含业务语义 | QML / 手写 C++ | Tree、Chart、ImageView、SceneView、TopicSelector、TimeSlider |
| Panel | 面向用户的业务可视化单元；由 Component 组合而成，逻辑在 Core | Core（定义、状态）+ QML（Renderer） | Plot、Image、3D、Map |
| Service | 后台业务能力，经 Service Broker 注册 | Core | DataEngine、Monitor、Recorder |
| Plugin | 可安装的扩展包，可提供 Service 实现和声明式 Panel；不一定有 UI | WASM（Core 内） | 自定义处理器、诊断规则 |
| Workspace | 用户保存的工作环境 | Core | 多 Panel 布局与配置 |

规则：Component 不访问任何服务；Panel 只通过 Service Broker 取得服务；Plugin 只通过 WIT 宿主接口访问服务；Workspace 只保存引用与配置，不保存运行时对象。

### 3.4 Node 与进程

ROS 2 Node 不是 OS 进程；一个进程可含多个 Node，普通 Node 也不一定实现 Lifecycle。V1 只处理 Node 层面的观察与编辑；进程级资源与 Node 的对应关系为 MAY（§6.7）。将来引入进程管理时，由 Agent 的 Runtime Adapter 在机器人端执行，并分别建模 Node、Process、Launch。

## 4. 仓库结构与依赖规则

一个仓库两套构建：Rust workspace（Studio，不需要 ROS）和 `agent/`（colcon）；两者只共享 `contracts/` 里的协议与 WIT 定义。

### 4.1 目录

```text
ros2-studio/
├── crates/
│   ├── domain/            # 纯计算：CDR 编解码、msg/srv 解析、时间与同步算法、TF 数学、查询表达式、监控规则求值
│   ├── application/       # Service Broker + 各服务（§3.1）+ Port trait + task/list/testing 设施
│   ├── agent-client/      # RosLink：自研 Agent 协议（gRPC）
│   ├── foxglove-client/   # RosLink：foxglove.websocket.v1（兼容连接）
│   ├── fake-agent/        # RosLink：测试用
│   ├── source-mcap/       # DataSource / RecordSink：MCAP 读写
│   ├── source-rosbag2/    # DataSource：rosbag2（MCAP 存储 MUST，sqlite3 MAY）
│   └── plugin-host/       # PluginRuntime 实现：Wasmtime + WIT 绑定
├── apps/
│   ├── desktop-qt/
│   │   ├── src/           # cxx-qt 适配层（只转发）
│   │   ├── cpp/           # 手写 C++ Component：ImageView、SceneView（3D）、MapView、Chart
│   │   └── qml/           # Shell、Component、Panel Renderer
│   └── cli/
├── agent/                 # colcon 包：C++ rclcpp ROS Agent
├── contracts/
│   ├── proto/             # Agent 协议
│   └── wit/               # 插件接口
├── plugins/examples/      # 示例插件（Rust → wasm32-wasip2）
├── xtask/
└── tests/{integration,compatibility,fixtures}/
```

### 4.2 依赖方向

```text
apps/desktop-qt ──► application ──► domain
apps/cli ──────────► application
apps/* ────────────► agent-client / foxglove-client / fake-agent / source-* / plugin-host（只在组装处注入）
Port 实现 crate ────► application 的 Port trait + domain
```

### 4.3 强制规则

1. `domain` 不依赖其他业务 crate，不依赖 Qt、Protobuf、异步运行时、网络或 Wasmtime。
2. `application` 不依赖 Qt、cxx-qt、Protobuf、Wasmtime 或任何 Port 实现 crate；只通过 Port trait（`RosLink`、`DataSource`、`RecordSink`、`PluginRuntime`、`WorkspaceStore`）使用外部能力。
3. 协议 DTO 与 Wasmtime 类型只出现在各自的实现 crate 内部。
4. Qt 适配层只转发；Component 不访问服务。
5. 同层服务不互相持有引用，只经 Service Broker 取得对方的领域接口；共享数据走注册表，只传不透明 ID。
6. Rust workspace 不得依赖 ROS；`agent/` 不得包含业务逻辑。
7. 依赖规则由 `cargo xtask check` 解析 `cargo metadata` 自动检查。

## 5. Service Broker（P0 核心治理层）

Service Broker 是 Core 内所有服务、Panel 和插件之间唯一的协作入口：负责服务注册与发现、生命周期、事件、权限与能力检查、插件桥接。它按领域接口工作，不提供无类型的全局 API；高频数据不经过它搬运。

### 5.1 服务注册与发现

```rust
pub struct ServiceDescriptor {
    pub id: ServiceId,                  // 如 "data.query"、"monitor.alerts"
    pub interface: InterfaceId,         // 接口名 + 主版本，如 "ros2studio:data/query@1"
    pub provider: Provider,             // Builtin | Plugin(PluginId)
    pub requires: Vec<Capability>,      // 调用方必须具备的能力
    pub depends_on: Vec<InterfaceId>,   // 启动依赖
}

impl ServiceBroker {
    pub fn register<S: ?Sized + 'static>(&mut self, d: ServiceDescriptor, s: Box<S>) -> Result<(), BrokerError>;
    pub fn get<S: ?Sized + 'static>(&self, caller: &Principal, iface: InterfaceId) -> Result<ServiceRef<S>, BrokerError>;
    pub fn discover(&self, query: ServiceQuery) -> Vec<ServiceDescriptor>;
}
```

- 内置服务以 Rust trait 对象注册，调用方拿到的是带类型的 `ServiceRef`；插件服务由 PluginHost 包装成同一接口的实现后注册，调用方无需区分。
- 同一接口可有多个提供者（如多个数据源、多个诊断规则），由 `discover` 列出。
- 接口主版本不兼容时拒绝注册或获取，错误中给出双方版本。

### 5.2 生命周期

`Registered → Starting → Running ⇄ Degraded → Stopping → Stopped`，另有 `Failed`。

- 按 `depends_on` 拓扑顺序启动，逆序停止；循环依赖在注册时拒绝。
- 提供者失效（如插件崩溃、连接断开）时进入 `Degraded` 或 `Failed`，发出 `broker.service_unavailable`；持有其 `ServiceRef` 的调用方得到 `UNAVAILABLE`，不崩溃。

### 5.3 三种交互形式

| 形式 | 用途 | 机制 |
| --- | --- | --- |
| 同步调用 | 读状态、发起操作 | 在 UI 线程上调用服务方法，立即返回；耗时操作返回 `op_id`，结果以事件送达，支持 `deadline` 与取消 |
| 事件 | 状态变化通知 | 按名称空间发布/订阅；事件带 `event_id`、`occurred_at_ns`、`correlation_id`、`schema_version` |
| 数据流 | Topic 消息、指标序列 | 不经过事件总线；Broker 只分发 `StreamHandle`，数据由 Data Engine 的有界队列 + `Wake` 按帧交付（§7.2） |

**事件不重入**：服务在处理一次调用时发出的事件先入队，当前调用返回后再依次分发；订阅者不会在发布者的调用栈中被同步回调。这与“先事件，后状态”配合，避免服务间的重入与借用冲突。

**事件命名**：`connection.*`、`graph.node_discovered`、`graph.node_lost`、`data.subscription_created`、`data.message_dropped`、`record.started`、`record.stopped`、`monitor.alert_raised`、`monitor.alert_cleared`、`panel.instance_created`、`panel.instance_disposed`、`plugin.loaded`、`plugin.failed`、`broker.service_unavailable`。

### 5.4 权限与能力

每个调用方是一个 `Principal`：内置模块、某个 Panel 实例、某个插件。Broker 在 `get` 和每次调用时检查能力。

| 能力 | 含义 |
| --- | --- |
| `data.read(<topic 模式>)` | 订阅与查询匹配的 Topic |
| `data.source` | 作为数据源向 Data Engine 提供数据 |
| `edit.parameters` / `edit.publish` / `edit.service` | 发起对应写操作 |
| `record.control` | 开始/停止录制、下载文件 |
| `monitor.rule` | 注册诊断规则、发出告警 |
| `fs.read(<路径>)` / `fs.write(<路径>)` | 访问指定文件路径（插件默认没有） |
| `net` | 网络访问（插件默认没有，V1 不授予） |

- 内置模块默认具备所需能力；插件的能力来自清单声明并经用户安装时确认（§12.4）。
- Studio 端的能力检查不替代 Agent 端权限：对机器人的写操作仍由 Agent 做最终判定（§14.1）。

### 5.5 插件桥接

PluginHost 把插件导出的 WIT 接口包装成 Broker 服务注册；插件导入的宿主接口（订阅、查询、发事件、日志）一律经 Broker 路由并做能力检查。插件无法取得任何 Rust 对象或指针。

### 5.6 可观测性

Broker 记录每个服务的状态、调用次数、耗时、错误率和权限拒绝次数，并在诊断面板中展示。

## 6. ROS Agent 与 Agent 协议

Agent 是跑在 ROS 机器上的 rclcpp 节点：把 ROS Graph、订阅、写操作、机器人端录制和系统指标翻译成版本化协议。它转发字节而不解码，所有解码与业务逻辑在 Core。本机数据同样经一个监听回环地址的本机 Agent。

### 6.1 传输

- 协议用 Protobuf 定义（`ros2studio.agent.v1`，`contracts/proto/`）。
- **gRPC（HTTP/2）为 V1 基线，已冻结**：Agent 与 `agent-client` 只实现 gRPC。
- **QUIC 预留**：用于弱网络下的多流独立传输（丢包时大数据流不阻塞控制流）。是否引入由 §16.1 的 Wi-Fi 实测决定；引入时复用同一套消息定义。
- WebSocket 仅作备选（浏览器客户端）；foxglove\_bridge 兼容连接见 §6.9。
- 默认只监听回环；监听其他地址必须启用 TLS 与令牌。

### 6.2 会话与能力协商

客户端发送 `Hello { protocol_version, client_id, token }`，Agent 回复 `Welcome { agent_version, ros_distro, rmw, domain_id, robot_id, capabilities, permissions }`。

- 主版本不一致 → 拒绝，客户端进入 `Incompatible`；令牌无效 → `Unauthorized`。
- `capabilities` 列出实际可用的操作（如 `service_call`、`record`、`metrics`、`transform.*`）；`robot_id` 用于多机器人区分数据源。
- `permissions` 为 `read` / `read_write`，另有独立的 `record` 权限。

### 6.3 接口

| 接口 | 形式 | 说明 |
| --- | --- | --- |
| `GetGraph` / `WatchGraph(cursor)` | 一元 / 服务端流 | Graph 快照与增量；cursor 过期返回 `RESYNC_REQUIRED` |
| `Subscribe` | 服务端流 | Topic、类型、QoS、`max_rate_hz`、`max_message_bytes`、可选 `transform`；先推送类型定义，再推送消息批次 |
| `GetTypeDefinition` | 一元 | 完整定义（含依赖类型） |
| `GetParameters` / `ListParameters` / `SetParameters` | 一元 | 参数值与描述符；逐个返回结果 |
| `Publish` / `CallService` | 一元 | CDR 请求；`deadline` |
| `StartRecording` / `StopRecording` | 一元 | §6.6 |
| `ListRecordings` / `FetchRecording(range)` | 一元 / 服务端流 | 列出录制文件；按字节范围分段下载，可断点续传 |
| `WatchMetrics` | 服务端流 | 系统指标与 Topic 统计（§6.7）；`FetchAsset(uri)` 获取 URDF 网格等资源文件（仅限 ROS 包目录内） |

### 6.4 消息批次与流控

- `MessageBatch { subscription_id, messages[], dropped_since_last, transform_applied }`；`RawMessage { receive_time_ns, publish_time_ns?, sequence?, cdr }`。
- 每个订阅按 `max_rate_hz` 限速；每个客户端使用有界发送队列，满时 DropOldest 并报告；超过 `max_message_bytes` 只发元数据。
- 多客户端订阅同一 Topic 共享一个 ROS 订阅；客户端断开释放其全部订阅。
- 图像优先订阅机器人上已有的压缩 Topic。

### 6.5 可选：按类型转换（MAY）

对 `PointCloud2`（体素降采样、距离裁剪）和无压缩 `Image`（分辨率缩放）提供可选转换，输出仍是同类型 CDR；Draco 压缩仅在降采样不够且 Rust 端可解码时引入。转换在握手中协商、在批次中标注、在 Panel 上显示，用户可随时关闭。这是 Agent 唯一理解消息内容的地方，以独立模块实现。

### 6.6 机器人端录制

- `StartRecording { topics | all, storage: mcap, compression, split_size, max_duration, output_dir }`；录制在 Agent 本地直接写 MCAP，不受网络限速影响，是完整数据的来源。
- 录制与转发独立：录制的订阅不共享转发的限速与丢弃策略。
- 实现优先复用 rosbag2 的录制能力（以库或子进程方式），技术验证后确定（§16.1）。
- 磁盘空间低于阈值时停止录制并发出事件；录制状态经 `WatchMetrics` 上报。
- 文件可经 `FetchRecording` 下载，或由 Studio 作为远程 MCAP 按需读取（§8.2）。

### 6.7 系统指标与 Topic 统计

- 系统指标：CPU（总体与每核）、内存、磁盘、网络接口吞吐、温度（可用时）；采样周期可配置。
- 进程级资源与 Node 的对应：MAY，需验证可靠的映射方式。
- Topic 统计：Agent 对指定 Topic 计数与测量频率、间隔、消息大小，**不转发内容**，供 Monitor 以极低带宽监控大量 Topic。
- 指标以普通的时间序列数据源进入 Data Engine，可由 Plot 展示、可被录制。

### 6.8 类型定义与实现约束

- 类型定义从 Agent 所在 ROS 环境的 ament 索引读取；未安装的类型返回 `NOT_FOUND`，Topic 仍可订阅但只展示字节大小。
- 单个可执行文件 + 参数文件（监听地址、TLS、令牌、写操作白名单、录制目录与配额、限速上限）。
- 不持久化业务状态（录制文件除外）；重启后客户端重新同步。
- 预留 Runtime Adapter 模块位置与协议 package（`ros2studio.agent.runtime.v1`），V1 不实现。

### 6.9 兼容连接：foxglove\_bridge（SHOULD）

Studio 可直接连接机器人上已安装的 foxglove\_bridge（`foxglove-client`，`foxglove.websocket.v1`）。能力以 bridge 声明为准：Graph、订阅、参数、发布、Service 可用；机器人端录制、系统指标、Topic 统计、按类型转换不可用。写操作默认关闭，用户需对该连接显式开启；状态栏标注“兼容模式”。

## 7. Core 线程模型、服务形状与错误

Core 的服务直接采用模板工程的 service 形状：住在 UI 线程上的单线程同步对象，后台工作的结果经 `Poster` 投递回来、用代号过滤。Service Broker 本身也在 UI 线程上。

### 7.1 服务形状

| 接口 | 方向 | 说明 |
| --- | --- | --- |
| 方法 | 调用方 → 服务，立即返回 | 耗时操作返回 `op_id` |
| 事件 | 服务 → Broker 事件总线 | 调用返回后再分发（不重入） |
| 状态（`state()`） | 服务 → 界面，随时可读 | 适配层同步到 `qproperty` |
| `handle(msg)` | 后台 → 服务 | 按代号过滤后更新状态、发事件 |

适配层每次调用后先处理事件，再同步状态，`status` 最后变。

### 7.2 线程

| 线程 | 做什么 | 不做什么 |
| --- | --- | --- |
| UI 线程 | Broker 与所有服务状态的修改；每帧取出已解码数据提交给 Panel | 网络、文件 I/O、解码、查询执行、插件代码 |
| tokio 运行时 | `RosLink` 连接、流读取、录制文件下载 | 修改服务状态 |
| 解码线程池 | CDR 解码、时间归一与同步、写入订阅队列 | 修改服务状态 |
| 文件线程池 | MCAP / rosbag2 读取与索引、Studio 端录制写入、查询执行 | 修改服务状态 |
| 插件线程池 | 运行 WASM 实例（带 epoch 中断与内存上限） | 直接访问服务状态 |
| 渲染线程 | Qt Quick 场景图与 3D 渲染 | 业务逻辑 |

- `Poster<M> = Arc<dyn Fn(M) + Send + Sync>`：Qt 里是 `qt_thread().queue(...)`，CLI 里是主循环通道，测试里是 `channel` + `pump`。
- `Generation` 两级：连接代号、请求代号；失效时同时取消对应的网络流或调用。
- 高频数据不逐条投递：队列由空变非空时投递一次 `Wake`，UI 每帧 `tick()` 取空队列。
- 列表变化一律走 `ListOps` / `list::run`，并按帧合并。

### 7.3 Port trait

| Port | 实现 | 用途 |
| --- | --- | --- |
| `RosLink` | `agent-client`、`foxglove-client`、`fake-agent` | Graph、订阅、写操作、录制控制、指标 |
| `DataSource` | `source-mcap`、`source-rosbag2`、插件数据源 | 文件与自定义数据源 |
| `RecordSink` | `source-mcap` | Studio 端录制写入 |
| `PluginRuntime` | `plugin-host` | 加载与执行 WASM 插件 |
| `WorkspaceStore` | 桌面端 / CLI 提供 | 工作区与密钥链 |

Port 只在后台任务里被调用；服务本身不出现 `async`。

### 7.4 错误模型

- domain / application：每个模块一个 `enum`，实现 `code()` 与 `retryable()`。
- Port 实现：把协议、文件、Wasmtime 错误映射为统一错误码；不信任对端或插件提供的文字。
- Qt 适配层：只把用户可读文字转成 `QString`。
- 错误码：`INVALID_ARGUMENT`、`NOT_FOUND`、`ALREADY_EXISTS`、`FAILED_PRECONDITION`、`PERMISSION_DENIED`、`UNAUTHENTICATED`、`UNAVAILABLE`、`UNIMPLEMENTED`、`DEADLINE_EXCEEDED`、`CANCELLED`、`RESOURCE_EXHAUSTED`、`RESYNC_REQUIRED`、`INTERNAL`。
- 任何层不得 panic 到线程边界之外；插件 trap 只导致该插件进入 `Failed`。

## 8. Data Engine

Data Engine 是平台的数据基础设施：把多个数据源的“CDR 字节 + 类型定义”变成带时间语义的消息，放到统一的时间轴上，并提供缓存、查询、录制与回放。实时与离线数据共享统一的访问接口，底层分别优化：实时重低延迟流式，离线重索引与随机访问。

### 8.1 组成

| 组件 | 职责 |
| --- | --- |
| Data Source Manager | 管理数据源的添加、移除、能力与状态 |
| Schema Registry | 按数据源缓存类型定义与类型树 |
| Message Pipeline | 解码、时间归一、同步、插件处理器、分发 |
| Message Cache | 按订阅的环形缓冲；条数、字节、时间窗口三重上限 |
| Timeline | 全局时间游标、实时/回放模式、时间轴选择 |
| Player | 播放、暂停、倍速、跳转、循环、区间 |
| Recorder | Studio 端录制；Agent 端录制的控制与下载 |
| Query Engine | 按时间、Topic、字段条件查询缓存与文件 |

### 8.2 数据源

| 数据源 | 来源 | 能力 |
| --- | --- | --- |
| Live Source | 本机 Agent（回环） | 订阅、限速、QoS、写操作、录制、指标 |
| Remote Source | 远程机器人上的 Agent（或 foxglove\_bridge） | 同上；另有断线缓存与压缩 |
| File Source | 本地 MCAP、rosbag2 | seek、倍速、时间范围、索引查询 |
| Remote File Source | Agent 上的录制文件，经 `FetchRecording` 按字节范围读取 | 同 File Source，按需下载所需块 |
| Metrics Source | Agent 的 `WatchMetrics` | 系统指标与 Topic 统计时间序列 |
| Plugin Source | WASM 插件（§12） | 插件声明的能力 |

每个数据源有 `SourceId`、所属 `robot_id`、时钟域和能力声明；一个工作区可同时打开多个数据源（多机器人、实时 + 文件对比）。

### 8.3 解码与 MessageEnvelope

- 解析 msg/srv 定义文本，按类型树解码与编码 CDR；大数组字段（`Image.data`、`PointCloud2.data`、`OccupancyGrid.data`）解码为对原始字节的切片，不逐元素展开。
- 编解码是 `domain` 中的同步普通函数；解码失败只影响该条消息。

```rust
pub struct MessageEnvelope {
    pub source_id: SourceId,
    pub topic: String,
    pub type_name: String,
    pub log_time_ns: i64,              // 该数据源时钟域下的时间
    pub timeline_time_ns: i64,         // 映射到统一时间轴后的时间（§8.5）
    pub publish_time_ns: Option<i64>,
    pub receive_time_ns: Option<i64>,
    pub header_time_ns: Option<i64>,
    pub frame_id: Option<String>,
    pub sequence: Option<u64>,
    pub value: Arc<DecodedMessage>,
}
```

缺少时间字段时用 `None`，不得伪造或混用。

### 8.4 Timeline 与 Player

- 整个工作区只有一个时间游标；所有 Panel 按同一游标取数，因此多个 Panel 天然同步。
- 模式：**实时**（游标跟随最新数据）与**回放**（游标由 Player 控制）。实时模式下暂停只冻结视图，数据继续进缓存；可在缓存窗口内回看。
- 时间轴选择：log、receive、header 时间三选一，工作区级默认，Panel 可覆盖。
- Player：播放、暂停、倍速（0.1×–10×，及“尽快”）、跳转、单步、循环、区间播放；跳转后各 Panel 通过 Query Engine 取得该时刻的最近状态（如最新一帧图像、TF 缓冲）。
- `/clock` 与仿真时间：数据源可声明使用仿真时钟，此时 header 时间按仿真时间解释。

### 8.5 多数据源时间同步

- 每个数据源属于一个时钟域（一台机器人、一个文件）。同步的任务是给每个时钟域一个到统一时间轴的偏移。
- 实时数据源：Agent 在心跳中上报自己的时钟，ConnectionService 用往返时间最小的样本估计偏移和误差，持续更新；误差大于阈值时在 UI 上提示。
- 文件数据源：默认按绝对时间对齐；也可以“起始对齐”或用户手动偏移（用于对比两次运行）。
- 取值策略：在时刻 t 取某 Topic 的值时，按 Panel 配置取“之前最近”或“最近邻”，并带容差；超出容差的值标记为过旧。
- 偏移与误差作为数据源状态显示，并写入 Studio 端录制的元数据。

### 8.6 Recorder

| 位置 | 内容 | 完整性 |
| --- | --- | --- |
| Agent 端（§6.6） | 机器人本地直接写 MCAP，Studio 控制开始/停止、列出与下载 | 完整，不受网络影响 |
| Studio 端 | 把收到的消息（含多个数据源、指标）写成 MCAP | 可能不完整：受限速、丢弃、转换影响 |

- Studio 端录制把限速参数、两端丢弃计数、已应用的转换、时钟偏移和缺口区间写入 MCAP 元数据；打开这类文件时明确提示“所见数据录制，可能不完整”。
- 录制按钮让用户选择录制位置；连接支持时默认 Agent 端。
- 文件分段、磁盘配额、写入失败时安全关闭（保证已写部分可读）。

### 8.7 Query Engine

```rust
pub struct Query {
    pub sources: Vec<SourceId>,
    pub topics: Vec<TopicPattern>,
    pub range: TimeRange,               // 统一时间轴
    pub filter: Option<Expr>,           // 字段条件，如 status.level >= 2
    pub fields: Vec<FieldPath>,         // 投影
    pub aggregate: Option<Aggregate>,   // 分桶 min/max/mean/count/last
    pub limit: Option<usize>,
}
```

- 执行对象：内存缓存与文件索引（MCAP chunk 索引、按时间定位）；缓存不覆盖的实时历史不可查。
- 表达式语言小而固定（比较、逻辑、字段路径、数组下标、常量），在 `domain` 中解析和求值；V1 不提供 SQL。
- 使用者：Plot 的历史与下采样、Table、跳转后的状态恢复、Monitor 规则、插件、CLI `query` 命令。
- 查询在文件线程池执行，返回流式结果；有 `op_id`、可取消、有结果条数与内存上限。

### 8.8 背压与内存

- 每个订阅有界队列，满时 DropOldest；丢弃数分 Agent 端与 Studio 端统计。
- 订阅请求的 `max_rate_hz` 由绑定的 Panel 与 Monitor 需求计算；多个消费者共用一个订阅。
- 全局内存预算：缓存、帧注册表、查询结果、插件内存合计不超过配置上限，超出时按优先级收缩缓存窗口并提示。

## 9. Monitor

Monitor 回答“机器人系统是否健康、异常在哪里”：它从 Data Engine、GraphService、TransformService 和 Agent 指标中采集信号，按规则计算健康状态并产生告警。不假设所有指标都是 ROS Topic。

### 9.1 监控项

| 监控项 | 信号来源 | 判定示例 |
| --- | --- | --- |
| ROS 2 Diagnostics | `/diagnostics`（`diagnostic_msgs/DiagnosticArray`）经 Data Engine | 级别 WARN/ERROR/STALE；按硬件 ID 聚合 |
| Node Health | GraphService | Node 意外消失（未经用户操作）、同名冲突 |
| 系统资源 | Agent `WatchMetrics` | CPU、内存、磁盘、温度超阈值 |
| 网络 | Agent 指标 + 连接统计 | 接口吞吐、Studio↔Agent 往返时间、重连次数 |
| Topic 发布频率 | Agent Topic 统计（不转发内容）或已订阅数据 | 低于期望频率、抖动过大 |
| 消息延迟 | 消息的 header 时间与接收时间（同一时钟域内比较） | 延迟超阈值 |
| QoS 兼容性 | GraphService 中的发布者/订阅者 QoS | Reliability、Durability 不匹配导致无法通信 |
| 数据中断 | Topic 统计 / 订阅数据 | 超过 N 倍期望周期未收到 |
| TF 异常 | TransformService | 时间戳过旧或倒退、树断开、同一 child 多个 parent |
| 错误事件 | `/rosout` ERROR/FATAL、Agent 事件、Broker 事件 | 聚合为事件时间线 |
| 进程级资源 | Agent（§6.7） | MAY |

### 9.2 规则与健康模型

- 规则 = 信号 + 条件 + 持续时间 + 级别，例如“`/scan` 频率 < 8 Hz 持续 3 秒 → WARN”。条件用 Query Engine 的表达式语言（§8.7），在 `domain` 中求值。
- 内置规则覆盖 §9.1 各项；用户可在工作区中添加、修改、禁用规则；插件可提供诊断规则（§12）。
- 健康状态分层聚合：Topic / Node / 硬件 → 机器人 → 工作区；级别 OK / WARN / ERROR / STALE / UNKNOWN。
- 告警：触发、持续、恢复三态，带去抖；经 Broker 发出 `monitor.alert_raised` / `monitor.alert_cleared`；可确认与静音。
- 告警与当时的时间轴位置关联：点击告警可跳到该时刻（实时模式下在缓存窗口内）。
- 回放文件时同样运行规则，用于事后定位问题。

### 9.3 展示

- Diagnostics Panel（§11.6）展示 Diagnostics、健康树、告警列表与事件时间线。
- 状态栏显示每个连接的机器人总体健康。
- 指标序列是普通数据源，可用 Plot 展示、可被录制。

### 9.4 开销控制

- 监控大量 Topic 的频率与中断时，优先用 Agent 的 Topic 统计，不订阅内容。
- 需要消息内容的规则（Diagnostics、TF、延迟）只订阅相关 Topic，且与 Panel 共用订阅。
- 规则求值在后台执行，结果经 `Poster` 回到 MonitorService。

## 10. Graph、参数与编辑

Graph 是 Agent 观察到的快照加增量，不承诺瞬时一致；每个编辑操作都是带 `op_id`、超时和明确结果的请求，失败不自动重试。

### 10.1 GraphService

- 连接进入 `Syncing` 时取快照和 cursor，再从 cursor 订阅增量，两者之间无缝隙；收到 `RESYNC_REQUIRED` 重取快照。
- Node 用完整名称标识，Topic 用名称 + 类型；同名 Node 标记冲突，不合并。
- 多机器人时每个连接各自一个 Graph，实体前加 `robot_id` 区分。
- 提供 Node ↔ Topic / Service / Action 关联，供 Graph 视图、列表和 Monitor 的 QoS 兼容性检查使用。

### 10.2 编辑操作

| 操作 | Core 做什么 | 结果 |
| --- | --- | --- |
| 读参数 | 拉取值与描述符 | 参数列表 |
| 写参数 | 按描述符校验类型与范围；记录旧值 | 逐个参数的成功与原因 |
| 发布消息 | 按类型树校验并编码 CDR；单次或定频 | 已发送 / 失败 |
| 调用 Service | 编码请求、解码响应 | 响应 / 超时 / 失败 |
| Lifecycle（MAY） | 仅对提供 Lifecycle Service 的 Node 开放 | 新状态 / 失败 |

### 10.3 编辑规则

- 每个操作有 `op_id`、`deadline` 和取消；结果以事件返回。
- 写操作不自动重试；断线时未完成的操作标为“结果未知”，提示重新读取。
- 只读参数、无写权限、Agent 不支持、Broker 能力不足的操作在 UI 上直接禁用并说明原因。
- 修改参数与发布消息前显示差异；敏感目标二次确认。
- 本地操作历史（时间、目标、旧值、新值、结果）；参数可恢复旧值，可导出/导入 ROS 2 参数 YAML。

## 11. 可视化：Component 与 Panel

Panel 是可视化的基本单元，由可复用的 Component 组合而成；Panel 的状态与数据绑定在 Core，绘制在桌面端。Panel 不连接 DDS、不读文件、不自己管理时间——这些都来自 Data Engine 和 Timeline。

### 11.1 分层

| 层 | 位置 | 内容 | 可以访问 |
| --- | --- | --- | --- |
| Panel Renderer | `apps/desktop-qt/qml/panels/` | 用 Component 拼出 Panel 界面；只绑定 Panel 的 QObject 状态 | 该 Panel 的适配层对象 |
| Panel 逻辑 | `application`（PanelService + 各 Panel 服务） | 配置、绑定、数据整形（如下采样、树构建） | 经 Broker 取得的服务 |
| Component | `apps/desktop-qt/qml/components/`、`cpp/` | 无业务语义的可复用控件 | 只有自身属性；大数据经不透明 ID 取数 |

**Component 目录**（V1）：Tree、DataTable、Chart（折线/散点）、ImageView、SceneView（3D）、MapView（2D 栅格）、TopicSelector、FieldPathPicker、TimeSlider、ValueForm（类型树表单）、StatusBadge、EventTimeline。声明式插件 Panel 只能使用这个目录中公开的 Component（§12.5）。

### 11.2 Panel 模型

```rust
pub struct PanelDefinition {
    pub type_id: String,
    pub version: String,
    pub provider: Provider,                  // Builtin | Plugin
    pub config_schema: serde_json::Value,
    pub data_ports: Vec<PanelDataPort>,      // 接受的类型与所需速率
    pub requires: Vec<Capability>,
}

pub struct PanelInstance {
    pub id: PanelInstanceId,
    pub type_id: String,
    pub config: serde_json::Value,
    pub bindings: Vec<PanelBinding>,         // 端口 → 数据源 + Topic + 字段路径
    pub state: PanelState,                   // Created / Active / Suspended / Error / Disposed
}
```

- `Active` 时按绑定申请订阅；`Suspended`（不可见）或 `Disposed` 时释放。绑定失败只影响该 Panel。
- 未知 `type_id` 显示占位 Panel，不影响其他 Panel。

### 11.3 内置 Panel（全部 MUST）

| Panel | 功能 | 主要 Component |
| --- | --- | --- |
| Topic（Raw Messages） | 消息结构与原始消息浏览，按帧刷新 | Tree、DataTable |
| Log | `/rosout`，按级别/节点/关键字过滤 | DataTable |
| Table | 任意 Topic 的字段列视图 | DataTable |
| Plot | 任意数值字段随时间曲线、多曲线对比、跨数据源对比 | Chart |
| Image | `Image`、`CompressedImage` | ImageView |
| 3D | 基础三维场景（§11.4） | SceneView |
| Map | `OccupancyGrid` 地图与机器人位姿 | MapView |
| TF | TF 树与坐标关系（§11.5） | Tree、DataTable |
| Diagnostics | 诊断、健康树、告警、事件时间线（§11.6） | Tree、StatusBadge、EventTimeline |
| Graph | Node / Topic / Service 关系视图 | Tree（V1 列表形式，图形化 SHOULD） |
| Parameters / Publish / Service Call | 编辑操作（§10） | ValueForm |

### 11.4 3D Panel（基础版）

- 场景内容：网格与坐标轴、TF 坐标系、`PointCloud2`（按强度/RGB/高度着色）、`Marker` / `MarkerArray`（基本几何、线条、文字）、URDF 机器人模型（来自 `/robot_description`）、`Pose` / `PoseArray` / `Path`。
- 固定坐标系可选；所有内容经 TransformService 变换到固定坐标系，变换缺失时该项不显示并给出原因。
- URDF 网格文件（`package://` 等）经 Agent 的 `FetchAsset` 获取并缓存；支持 STL、DAE、OBJ 中经 §16.1 确认的格式。
- 渲染技术：Qt Quick 3D 或手写场景图渲染，由 §16.1 选型；点云缓冲直接上传 GPU，不经 QML 对象。
- 不在 V1：交互式 Marker、深度图点云化、多视口。

### 11.5 TF 与 TransformService

- TransformService 在 Core 内维护每个数据源的 TF 缓冲（`/tf`、`/tf_static`），提供按时间查询两坐标系间变换的接口（含插值）；数学部分在 `domain`。
- TF Panel：坐标系树、每个变换的发布者、频率、最近时间戳与延迟、静态/动态区分；任选两个坐标系查看实时变换。
- TF 异常（过旧、倒退、树断开、多父节点）由 Monitor 规则判定并在 TF Panel 中高亮。

### 11.6 Map 与 Diagnostics Panel

- Map：`OccupancyGrid` 作为纹理显示；叠加机器人位姿（经 TF）、`Path`、激光点（MAY）；支持增量更新（`map_updates`）。
- Diagnostics：按硬件/组件的诊断树、键值详情、健康聚合（§9.2）、告警列表与确认、事件时间线（点击跳转时间轴）。

### 11.7 大数据路径

- 图像、点云、地图的大数组以 `Arc` 登记到桌面端帧注册表，得到 `frameId`；Component 经 cxx 导出的函数取得切片视图（指针 + 长度 + 引用句柄），直接上传纹理或顶点缓冲。
- 压缩图像在解码线程解压；大型数据不复制为 QML JS 对象。
- 每个 Panel 声明帧率预算；不可见的 Panel 暂停渲染与订阅。

## 12. 插件平台：Wasmtime + WIT

插件是可安装的扩展包，在 Wasmtime 沙箱中运行，只通过 WIT 定义的接口与宿主交互，只拥有显式授予的能力。V1 支持后台插件和声明式 Panel；插件不能嵌入任意 QML 或原生代码。

### 12.1 插件类型

| 类型 | 输入 | 输出 | 例子 |
| --- | --- | --- | --- |
| Message Processor | 订阅的消息批次 | 派生 Topic（回到 Data Engine） | 坐标变换后的速度、自定义协议解析 |
| Diagnostics Rule | 指标与消息 | 健康状态与告警 | 电池老化判定、特定传感器异常 |
| Data Source | 文件（经授权路径）或生成 | 消息流与类型定义 | 私有日志格式、仿真数据 |
| Panel（声明式） | 绑定的 Topic 或插件输出 | Panel 描述与视图数据 | 特定设备的仪表盘 |

一个插件包可以同时提供多种（如 Diagnostics 插件 = 规则 + Panel）；并非所有插件都有 UI。

### 12.2 运行时

- Wasmtime + Component Model，插件编译为 `wasm32-wasip2` 组件；每个插件独立的 Store。
- CPU 限制用 epoch 中断（每次调用有时间预算），内存限制用 Store 限额；超限或 trap 时该插件进入 `Failed`，按退避自动重启，连续失败后停用并提示。
- 插件在插件线程池上执行，结果经 `Poster` 回到 PluginHost；消息按批次送入，减少跨边界调用。
- 默认不提供文件系统、网络、环境变量、时钟以外的 WASI 能力。

### 12.3 WIT 接口

接口定义在 `contracts/wit/`，包名 `ros2studio:plugin@1.0.0`。WIT 不暴露 Rust 类型、指针、Qt 类型或 ROS 客户端类型。

```wit
package ros2studio:plugin@1.0.0;

interface types {
  variant value { null, boolean(bool), int(s64), uint(u64), float(f64), text(string),
                  bytes(list<u8>), %list(list<value>), %record(list<tuple<string, value>>) }
  record message { topic: string, type-name: string, time-ns: s64, value: value }
}

interface host {          // 宿主提供，经 Service Broker 做能力检查
  use types.{message, value};
  subscribe: func(topic: string, max-rate-hz: f32) -> result<u64, string>;
  query: func(spec: string) -> result<list<message>, string>;
  emit-event: func(name: string, payload: value);
  log: func(level: u8, text: string);
}

world processor {
  import host;
  export on-batch: func(batch: list<types.message>) -> list<types.message>;
}

world diagnostics-rule {
  import host;
  export evaluate: func(batch: list<types.message>) -> list<tuple<string, u8, string>>; // 对象, 级别, 说明
}
```

以上为接口形状示意，最终定义（含 data-source 与 panel world、大数组的传递方式）在 §16.1 的技术验证后冻结。大数组默认不进入插件，如需要须在清单中声明并受大小上限约束。

### 12.4 清单、权限与安装

- 清单（版本化 JSON Schema）：`id`、`version`、支持的 Studio 插件 API 版本范围、实现的 world、申请的能力（§5.4）、声明的 Panel、配置 Schema、依赖。
- 安装包：单个文件（wasm + 清单 + 资源）；安装时展示申请的能力并由用户确认；可随时禁用、卸载、撤销能力。
- 注册时校验 ID、版本、依赖与接口版本；不兼容的插件拒绝加载并说明原因。
- 签名校验 MAY；V1 只支持本地安装，插件市场为 P2。

### 12.5 声明式 Panel

- 插件导出 Panel 描述：由 §11.1 Component 目录中公开的组件组成的布局树，每个组件的数据绑定到 Topic 字段或插件输出，交互（按钮、选择）触发插件命令。
- 桌面端用一个通用 Renderer 渲染声明式 Panel；插件不能提供 QML、JS 或 C++。
- 声明式 Panel 与内置 Panel 一样进入 PanelService、可保存到工作区。

### 12.6 版本与内置扩展

- WIT 包按语义化版本管理；宿主同时支持当前与上一个次版本，破坏性变更升主版本。
- 内置功能仍用 Rust trait 在构建期注册，与插件注册到同一组 Broker 接口；不加载任意 `.so` / `.dll`。
- `plugins/examples/` 提供四种类型各一个示例插件，并在 CI 中构建与测试。

## 13. Workspace 与 Qt 桌面端

Workspace 保存用户的工作环境，不承担代码工程管理；桌面端沿用模板工程的结构：QML → cxx-qt 适配层（只转发）→ Core 服务。

### 13.1 Workspace

| 保存内容 | 说明 |
| --- | --- |
| Panel 类型与实例 | 含插件 Panel 的 `type_id` 与版本 |
| 布局 | Dock、标签页、尺寸、顺序；Dashboard |
| Panel 配置与绑定 | 数据源、Topic、字段路径 |
| 数据源配置 | Agent 地址、TLS 设置、文件路径、时钟偏移 |
| 时间轴状态 | 按需：时间轴选择、回放位置与倍速 |
| Monitor 规则 | 用户添加或修改的规则、静音状态 |
| 插件启用状态 | 工作区级启用的插件与配置 |

- JSON 格式，带 `schema_version` 与迁移；临时文件 + 原子替换写入。
- 令牌存入系统密钥链，工作区只存引用。
- 打开工作区时缺少的插件或不可达的数据源不阻止加载，相关 Panel 显示占位或错误。

### 13.2 桌面壳

- 导航区：连接与数据源、Graph、可视化工作区、Monitor、录制与文件、插件、设置。
- 底部时间轴控件（TimeSlider）与 Player 控制；状态栏显示每个连接的状态与机器人健康。
- Dock 布局：标签页、分栏、拖动停靠；布局与 WorkspaceService 同步。

### 13.3 适配层与列表

- 每个服务或 Panel 一个薄 QObject：QML 调用 → 服务方法，事件 → 信号，状态 → `qproperty`；控制器三段式 `with_service` / `handle` / `apply` 照抄模板。
- 列表一律用 `ListOps` / `list::run`，高频列表按帧合并：每次 `tick()` 最多一次提交（尾部 insert + 头部 remove），变化过大时回退 Reset。
- cxx-qt 0.10：可安全调用的 `#[inherit]` 方法与继承信号放在 `unsafe extern "RustQt"` 块；`begin*` 时 Qt 可能同步回调，调用原语时不持有服务借用；头文件列在 `cpp_files` 才跑 moc。

### 13.4 连接状态机

每个 Agent 连接独立维护状态：`Disconnected → Connecting → Syncing → Live`；失败或断流进入 `Reconnecting`（指数退避，到期后连接代号 +1 重试）；`RESYNC_REQUIRED` 回到 `Syncing`；版本不符或令牌无效进入 `Incompatible` / `Unauthorized`，不自动重试。`Syncing` 阶段取 Graph 快照、恢复 Panel 与 Monitor 的订阅、重新估计时钟偏移；断线期间保留最后数据并标记“已断开”，写操作禁用。

### 13.5 CLI

CLI 用同一套 Core 服务，提供 `connect`、`graph`、`echo`、`param`、`pub`、`call`、`record`（两端）、`query`、`monitor`（输出告警）、`plugin`（安装与列出）；它是 Core 不依赖 Qt 的证明，也用于自动化测试。

## 14. 安全、可观测性、构建与 CI

对机器人的写操作由 Agent 做最终权限判定；Studio 内的能力检查由 Service Broker 做，主要约束插件。

### 14.1 Agent 安全基线

1. 默认只监听回环；非回环地址必须启用 TLS 与令牌，未配置时拒绝启动。
2. 令牌分 `read`、`read_write`，另有独立的 `record` 权限；写操作白名单为空时禁止所有写操作。
3. 写操作与录制操作写入审计日志（时间、`client_id`、操作、目标、结果、`correlation_id`），不记录令牌。
4. `FetchAsset` 与 `FetchRecording` 只能访问 ROS 包目录和配置的录制目录，禁止路径穿越。
5. 限制每个客户端的订阅数、消息大小、发布速率、发送队列、录制磁盘配额。

### 14.2 Studio 与插件安全

1. 令牌存入系统密钥链；不写入工作区、日志、诊断包或录制文件。
2. 校验 TLS 证书；自签名证书需用户信任并固定指纹。
3. 对 Agent、文件、插件输入做边界检查；解码失败只影响该条消息。
4. 插件默认无文件、网络、写操作能力；能力经用户确认后授予，由 Broker 逐次检查；CPU 与内存有上限。
5. 文件写入采用临时文件 + 原子替换。

### 14.3 可观测性（Studio 自身）

- `tracing` 结构化日志；`correlation_id` 从 UI 带到 Agent。
- 指标：连接与重连、时钟偏移误差、每个订阅的速率/队列/两端丢弃/解码延迟、查询耗时、录制状态、Broker 服务状态与调用统计、插件资源与失败次数、每帧合并行数。
- 诊断导出包可在分享前由用户检查和脱敏。

### 14.4 构建

| 部分 | 选择 |
| --- | --- |
| Rust | 1.95+（MSRV），edition 2021；`rust-toolchain.toml`；提交 `Cargo.lock`；插件示例需 `wasm32-wasip2` target |
| Qt | 6.12 LTS（`QMAKE`）；3D 若选 Qt Quick 3D 需对应模块 |
| 桥接 | cxx-qt 0.10、cxx 1.0 |
| 插件 | Wasmtime（版本锁定）、`wit-bindgen` |
| Agent | C++17、rclcpp、ament\_cmake、gRPC C++；colcon 构建 |

**xtask**：`doctor`、`check`（fmt + clippy + 依赖方向）、`test`、`proto`、`wit`（生成并检查 WIT 版本兼容）、`plugins`（构建示例插件）、`run`、`dist`、`agent`。

### 14.5 CI

| 任务 | 平台 | 环境 | 内容 |
| --- | --- | --- | --- |
| `logic` | Linux / Windows / macOS | 无 Qt、无 ROS | `check`、`test`、示例插件构建与加载测试、CLI + Fake Agent 集成测试、CDR 对照测试 |
| `agent` | Linux，每个目标 Distribution | ROS 官方容器 | Agent 构建与测试、Agent + CLI 端到端（含录制、指标、资源获取）、foxglove\_bridge 兼容测试 |
| `app` | Linux / Windows / macOS | Qt 6.12 | 桌面端编译、`dist` |
| 夜间 | Linux | ROS + Qt | 压测、长跑、弱网模拟 |

## 15. 测试与验收

绝大部分逻辑在无 Qt、无 ROS 的 `logic` 任务中测试；真实 ROS 只在 `agent` 任务中出现，Qt 只在 `app` 任务和少量 E2E 中出现。

### 15.1 测试层次

| 层次 | 内容 | CI |
| --- | --- | --- |
| Unit | CDR 编解码、msg 解析、时间同步算法、TF 数学、查询表达式、监控规则、各服务状态机与列表计划、Broker 注册/生命周期/权限/事件不重入 | `logic` |
| Compatibility | CDR 与真实 ROS 录制样本对照；MCAP 与 rosbag2 文件读写对照官方工具 | `logic` |
| Contract | Agent 协议、WIT 接口版本兼容 | `logic` + `agent` |
| Plugin | 四类示例插件加载与运行；超时、超内存、trap、未授权调用 | `logic` |
| Integration | Core + Fake Agent；可注入断流、`RESYNC_REQUIRED`、时钟漂移、权限拒绝、乱序、错误 CDR | `logic` |
| Agent E2E | 真实 Agent + ROS 节点 + CLI：Graph、订阅、编辑、录制与下载、指标、资源获取 | `agent` |
| Foxglove 兼容 | apt 版 foxglove\_bridge + CLI | `agent` |
| Desktop E2E | 桌面端 + Fake Agent：每个内置 Panel 至少一个绘制与绑定用例 | `app` |
| Stress | 高频 Topic、大点云、多机器人、慢网络、长时间运行 | 夜间 |

### 15.2 V1 验收清单

**架构**

- [ ] Rust workspace 在无 ROS 的三平台 CI 上编译和测试通过。
- [ ] 服务之间只经 Service Broker 协作（依赖检查 + 代码评审）。
- [ ] Component 不访问服务；Panel 不自行订阅或管理时间。
- [ ] CLI 独立完成连接、Graph、订阅、编辑、录制、查询。

**数据**

- [ ] 订阅并解码自定义消息类型，Studio 侧无需编译该类型。
- [ ] 两台机器人同时连接，在同一时间轴上对比；时钟偏移与误差可见。
- [ ] MCAP 与 rosbag2（MCAP 存储）回放：播放、暂停、倍速、跳转后所有 Panel 一致。
- [ ] Agent 端录制完整（与发布端计数一致），可下载或远程打开；Studio 端录制带缺口与丢弃元数据。
- [ ] Query Engine 在缓存和文件上按时间、Topic、字段条件返回正确结果，可取消。
- [ ] 慢网络或慢消费者下内存有界。

**Monitor**

- [ ] §9.1 的每一类异常都有可复现的测试场景并触发正确告警。
- [ ] 告警可跳转到对应时刻；回放文件时规则同样生效。

**可视化**

- [ ] Topic、Log、Table、Plot、Image、3D、Map、TF、Diagnostics、Graph、编辑类 Panel 端到端工作。
- [ ] 3D Panel 显示 TF、点云、Marker、URDF（网格经 Agent 获取），并达到 §16.1 确定的帧率目标。
- [ ] 未知 Panel 类型、缺失插件不影响工作区加载。

**编辑与安全**

- [ ] 参数读写、发布、Service 调用闭环；无权限或白名单外的操作被 Agent 拒绝并审计。
- [ ] 断线时未完成的写操作标为“结果未知”。

**插件**

- [ ] 四类示例插件可安装、运行、禁用、卸载；声明式 Panel 可保存到工作区。
- [ ] 未授权的插件调用被拒绝；插件死循环或耗尽内存不影响 Studio。

**连接与稳定性**

- [ ] Agent 重启、网络中断后自动恢复，不显示旧连接数据。
- [ ] 长时间运行无无界内存增长。

## 16. 技术验证、实施顺序与完成定义

先建立统一数据模型和 Service Broker，再打通“连接 → 发现 → 订阅 → 展示 → 录制 → 回放 → 保存工作区”这条主流程，最后扩展 Monitor、3D 和插件；不让复杂 3D 阻塞数据链路。

### 16.1 必须完成的技术验证

| 验证 | 内容 | 交付 |
| --- | --- | --- |
| Agent 可行性 | rclcpp 通用订阅/发布/Service 客户端、参数客户端、Graph 事件在目标 Distribution 上的可用性；类型定义与资源文件的获取方式 | 能力矩阵、目标 Distribution |
| Agent 端录制 | 复用 rosbag2 录制（库或子进程）的可行性、资源占用、与转发互不影响 | 实现方式 |
| Rust CDR 编解码 | 正确性与性能；优先评估现有 crate | 选型、对照样本集 |
| MCAP / rosbag2 | Rust MCAP 库的读写、索引与范围读取；rosbag2 元数据与 sqlite3 存储的读取可行性 | 选型、支持范围 |
| 传输与带宽 | gRPC 在有线与 Wi-Fi 下的吞吐、延迟、多路流控；点云与图像原样转发与降采样对比；QUIC 是否必要 | 默认限速、是否实现 §6.5、是否引入 QUIC |
| 时钟同步 | 基于心跳的偏移估计在局域网和 Wi-Fi 下的误差 | 误差数据、告警阈值 |
| 3D 渲染 | Qt Quick 3D 与手写场景图：100 万点点云、URDF 模型、大量 Marker 下的帧率；网格格式支持 | 选型、帧率目标 |
| 插件运行时 | Wasmtime Component Model + wit-bindgen：动态值传递开销、批处理吞吐、epoch 中断与内存限制、三平台可用性 | WIT 定稿、性能数据 |
| Query Engine | 在 1 GB 级 MCAP 上按时间与字段条件查询的耗时与内存 | 性能数据 |
| foxglove\_bridge | 与 Studio 需求的差距；Rust 客户端实现方式 | 差距清单 |
| 桌面端三平台 | Qt 6.12 下完整编译 cxx-qt、C++ Component、QML 并打包 | 编译记录 |

### 16.2 实施顺序

| 阶段 | 任务 | 里程碑 |
| --- | --- | --- |
| P0 | 仓库、xtask、CI、协议与 WIT 草案 | 空骨架三平台通过 |
| P1 | 领域模型（Data Source、Message、Schema、Timeline、Panel、Workspace）、CDR 编解码、Service Broker、应用设施、Fake Agent、CLI | CLI 连 Fake Agent 打印解码消息 |
| P2 | Agent MVP（Graph、订阅、类型定义）、`agent-client` | CLI 连真实 Agent |
| P3 | Data Engine 实时链路、桌面壳、Graph 与 Topic Panel | 第一条端到端：连接 → 发现 → 订阅 → 查看 |
| P4 | File Source（MCAP、rosbag2）、Player、Timeline 回放、多源同步、Query Engine、两端 Recorder | 录制 → 回放闭环 |
| P5 | Plot、Image、Log、Table Panel；Workspace 与布局 | 保存工作区与布局 |
| P6 | Monitor（指标、Topic 统计、规则、告警）、TransformService、TF 与 Diagnostics Panel | 异常可发现、可定位 |
| P7 | 编辑（参数、发布、Service）与 Agent 安全 | 写操作闭环 |
| P8 | 3D（基础版）、Map、`FetchAsset` | 可视化齐全 |
| P9 | 插件平台：Wasmtime + WIT、声明式 Panel、示例插件 | 四类插件可用 |
| P10 | foxglove 兼容、稳定性、性能、安全复核、发布 | V1 RC |

### 16.3 冻结项

Studio 不链接 ROS；Agent 只做 ROS I/O 与机器人端采集、不解码；五条边界（§2.2）；服务只经 Service Broker 协作；Component / Panel / Service / Plugin / Workspace 分层；状态只在 UI 线程修改；写操作权限在 Agent；插件只经 WIT 与 Broker；gRPC 为基线传输；V1 不启停进程。

### 16.4 V1 完成定义

1. 桌面端在 Linux 发布，Windows/macOS 可用或已记录限制；任何平台不需安装 ROS。
2. Agent 在目标 Distribution 上发布；本机与远程都经 Agent 接入，支持多机器人同时连接。
3. 主流程闭环：连接 → 发现 → 订阅 → 可视化 → 录制（两端）→ 回放 → 保存工作区。
4. Data Engine 提供统一时间轴、多源同步、Query Engine，并施加两端背压。
5. §11.3 全部内置 Panel 端到端工作。
6. Monitor 对 §9.1 各类异常产生正确告警，并可定位到时间轴。
7. 参数、发布、Service 写操作闭环，受 Agent 认证、权限、白名单与审计保护。
8. Service Broker 管理全部内置服务与插件服务；四类插件可用且受沙箱与能力约束。
9. CLI 独立完成关键操作；Core 逻辑在无 Qt、无 ROS 的 CI 中测试通过。
10. §16.1 各项验证有记录，已知限制进入发布说明。

## 附录 A：架构决策记录

| 编号 | 决策 | V1.3 结论 | 相对 V1.2 |
| --- | --- | --- | --- |
| ADR-001 | ROS 接入 | Studio 不链接 ROS；本机与远程都经 rclcpp Agent | 本机也走 Agent（明确化） |
| ADR-002 | Core 部署 | Rust 库，嵌入桌面端与 CLI | 不变 |
| ADR-003 | 首发 UI | Qt 6.12 / QML，按模板工程分层 | 不变 |
| ADR-004 | 解码位置 | Agent 转发 CDR + 类型定义，Core 解码；实时与文件共用 | 不变 |
| ADR-005 | 传输 | gRPC 基线（冻结）；QUIC 预留；WebSocket 备选 | 新增 QUIC 预留 |
| ADR-006 | 产品范围 | 数据可视化与运行监控平台；V1 不做 Launch / Process | 扩大 |
| ADR-007 | Service Broker | P0 核心治理层：注册、生命周期、事件、权限、插件桥接；不搬运高频数据；事件不重入 | 由扩展点目录升级 |
| ADR-008 | Data Engine | 多数据源 + Timeline + 多源同步 + Player + Recorder + Query Engine | 扩大 |
| ADR-009 | 录制 | Agent 端完整录制为默认；Studio 端录制所见数据并标注缺口 | 新 |
| ADR-010 | Monitor | 独立模块；Agent 采集系统指标与 Topic 统计，Core 计算健康与告警 | 新 |
| ADR-011 | 可视化分层 | Component / Panel / Service / Plugin / Workspace 五类对象；Panel 只经服务取数 | 新 |
| ADR-012 | Panel 范围 | Image、基础 3D、Map、TF、Diagnostics 均为 MUST | 扩大 |
| ADR-013 | 插件 | Wasmtime + WIT；后台插件 + 声明式 Panel；不嵌入任意代码 | 由静态 Rust trait 改为 WASM |
| ADR-014 | 写操作安全 | 权限在 Agent；Broker 能力检查约束插件 | 增加 Broker 层 |
| ADR-015 | Foxglove 兼容 | 兼容连接 SHOULD，能力以 bridge 声明为准 | 不变 |

## 附录 B：与《架构方案（移除代码编辑器方向）》的对照

| 该方案的内容 | V1.3 的处理 |
| --- | --- |
| 产品定位：Runtime Management & Data Visualization Platform | 采用数据可视化与运行监控部分；运行时管理（Launch / Process）不在 V1 |
| Runtime Manager（Node、Launch、Process） | Node 发现与参数、Lifecycle 保留；Launch / Process 由 Agent Runtime Adapter 预留 |
| Data Engine（含 Query、Timeline、Recorder、Player、同步、Remote Source） | 全部采用（§8） |
| Visualization（3D、Plot、Image、Map、TF、Diagnostics 等） | 全部采用并定为 MUST（3D 为基础版） |
| Monitor | 采用（§9），系统指标由 Agent 采集 |
| Component / Panel / Service / Plugin / Workspace | 采用（§3.3、§11） |
| Service Broker 作为服务治理层 | 采用（§5），并规定不搬运高频数据、事件不重入 |
| Wasmtime + WIT | 采用（§12），UI 扩展限于声明式 Panel |
| ROS2 Adapter（rclcpp / DDS）位于 Core 的 Adapter 层 | 改为位于 Agent；Studio 不链接 ROS，保持三平台无需 ROS |
| Live Source 直连本机 DDS | 改为经本机 Agent（回环） |
| Remote Agent 内的 Message Decoder | 不采用；解码在 Core，Agent 仅有可选转换 |
| 传输 gRPC / QUIC | gRPC 基线，QUIC 预留 |
| Remote Robot Management（P2） | 远程连接在 V1 即为默认方式；远程进程管理仍在后续 |
| Plugin Marketplace（P2） | 保持 P2 |

## 附录 C：版本演进

| 版本 | 日期 | 要点 |
| --- | --- | --- |
| V1.3 | 2026-11-26 | 数据可视化与运行监控平台；Service Broker、完整 Data Engine、Monitor、五个新 Panel、WASM 插件 |
| V1.2 | 2026-11-23 | Studio 不链接 ROS；客户端 ⇄ Agent；监听、展示、编辑 |
| V1.1 | 2026-11-23 | UI ⇄ Core Host（独立进程 MUST） |
| V1.0 | 2026-11-18 | 基线 |
