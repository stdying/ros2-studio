# ROS2 Studio 架构方案（移除代码编辑器方向）

**产品定位：ROS2 Runtime Management & Data Visualization Platform**

## 1. 产品定位调整

移除 VS Code 式代码编辑器后，ROS2 Studio 不再定位为 ROS2 IDE，而是面向机器人开发者的桌面工具平台，重点覆盖：

- ROS2 运行时管理
- 实时数据可视化
- 数据录制与回放
- 运行状态监控
- 故障诊断
- 可扩展的组件与插件生态

核心目标是帮助开发者观察、管理、分析和诊断机器人运行过程，而不是承担通用代码编辑工作。

## 2. 产品功能模块

建议划分为六个核心模块。

| 模块 | 核心职责 | 优先级 |
|---|---|---|
| Runtime Manager | Node、Launch、Process 管理 | P0 |
| Data Engine | Topic 数据、消息缓存、MCAP、Player | P0 |
| Visualization | 3D、Plot、Image、Map 等可视化 | P0 |
| Monitor | Log、Diagnostics、系统资源和健康状态 | P0 |
| Component System | UI 组件、Panel 管理、布局 | P0 |
| Plugin Platform | WASM 插件、WIT 接口、插件分发 | P1 |

### 2.1 Runtime Manager

负责 ROS2 运行时发现、管理和控制。

主要能力：

- Node Discovery：发现 ROS2 节点
- Node Lifecycle：管理 Lifecycle Node 状态
- Launch Manager：启动、停止和管理 Launch
- Process Manager：管理操作系统进程
- Topic Discovery：发现 Topic 和类型
- Service Discovery：发现 ROS2 Service
- Parameter Manager：读取和设置参数
- ROS2 Graph：展示节点、Topic、Service 之间的关系
- System Resource Monitor：监控 CPU、内存和进程资源

建议内部拆分：

```text
Runtime Manager
├── Node Manager
├── Launch Manager
├── Process Manager
├── Graph Introspection
├── Topic / Service Discovery
└── Parameter Manager
```

注意：ROS2 Node 生命周期管理与操作系统 Process 管理不是同一个概念。普通 ROS2 Node 不一定实现 Lifecycle 接口；一个进程也可能承载多个 Node。因此两者应分别建模。

### 2.2 Data Engine

Data Engine 是平台的数据基础设施，负责统一管理实时数据和离线数据。

```text
Data Engine
├── Data Source Manager
│   ├── ROS2 Live Source
│   ├── MCAP Source
│   ├── ROS Bag Source
│   └── Remote Source
├── Message Pipeline
├── Schema Registry
├── Message Cache
├── Timeline
├── Player
├── Recorder
└── Query Engine
```

核心职责：

- 统一管理多个数据源
- 订阅和分发 Topic 消息
- 管理消息 Schema
- 提供消息缓存和查询
- 管理消息时间戳与时间轴
- 支持实时录制
- 支持离线播放、暂停、倍速和跳转
- 支持数据过滤和转换
- 支持多 Topic、多数据源时间同步

实时数据和离线数据可以共享统一的消息访问接口，但底层实现应允许不同优化策略：实时数据强调低延迟和流式处理，离线数据强调高吞吐、索引查询和随机访问。

### 2.3 Visualization

采用 Panel 作为可视化功能的基本单元。Panel 不直接连接 DDS，也不负责读取 MCAP，而是通过 Data Engine 获取数据。

建议首批 Panel：

| Panel | 功能 |
|---|---|
| 3D Panel | URDF、TF、PointCloud、Marker |
| Image Panel | Image、CompressedImage |
| Plot Panel | 数值曲线和多曲线对比 |
| Topic Panel | 消息结构和原始消息浏览 |
| Log Panel | ROS 日志查看 |
| Map Panel | OccupancyGrid 地图显示 |
| TF Panel | TF Tree 和坐标关系 |
| Diagnostics Panel | 设备和系统诊断 |

优先做好 Plot、Image 和基础 3D。3D 渲染涉及坐标系、材质、点云、资源加载和性能优化，建议先做可用的基础能力，再逐步扩展。

### 2.4 Monitor

Monitor 是区别于单纯数据可视化工具的重要能力。它关注机器人系统是否健康、异常发生在哪里，以及异常是否可以被定位。

建议监控项：

- ROS2 Diagnostics
- Node Health
- CPU / Memory
- Network
- Topic Publish Frequency
- Message Latency
- QoS 状态和兼容性
- Topic 数据中断
- Node 意外退出
- TF 时间戳异常
- Error Events

Monitor 可以订阅 Data Engine 的消息，也可以通过 System Adapter 获取操作系统级指标。不要将所有监控指标都假设为 ROS Topic。

### 2.5 Component System 与 Panel System

需要明确区分以下概念：

| 对象 | 职责 | 示例 |
|---|---|---|
| Component | 可复用 UI 基础组件 | Button、Tree、Chart |
| Panel | 面向用户的业务可视化单元 | Plot、3D、Image |
| Service | 后台业务能力 | Player、Topic、Recorder |
| Plugin | 可安装的扩展包 | 自定义 Panel、数据处理器 |
| Workspace | 用户保存的工作环境 | 多 Panel 布局和配置 |

关系示意：

```text
Visualization Plugin
├── Plot Panel
│   ├── Chart Component
│   └── Topic Selector
├── 3D Panel
│   ├── Scene Component
│   └── Camera Controller
└── Image Panel
    ├── Image Viewer
    └── Annotation Component
```

设计原则：

1. Panel 负责业务呈现和交互。
2. Component 负责 UI 复用。
3. Service 提供稳定的后台能力。
4. Plugin 是能力的分发和扩展单元。
5. 并非所有 Plugin 都需要 UI。

例如，Message Processor 可以是纯后台插件；Diagnostics Plugin 可以同时包含后台分析逻辑和展示 Panel。

## 3. 整体技术架构

推荐采用 Qt6/QML + Rust Core 的分层架构。

```text
                    Qt6 / QML Desktop Shell
                              |
              +---------------+----------------+
              |                                |
        Runtime UI                       Visualization UI
              |                                |
        Monitor UI                          Panel Manager
              |                                |
              +---------------+----------------+
                              |
                    Component System
                              |
                         Rust Core
                              |
                       Service Broker
                              |
       +----------------------+----------------------+
       |             |              |                |
 Runtime Manager  Data Engine  Plugin Runtime  Workspace Service
       |             |              |                |
       |        +----+-----+        |          Layout / Config
       |        |          |        |
       |     Live Source  MCAP    Wasmtime
       |        |          |
       +--------+----------+
                |
          Adapter Layer
       +--------+----------+----------------+
       |                   |                |
   ROS2 Adapter       MCAP Engine      System Adapter
   rclcpp / DDS       Reader/Writer     Process/Network
       |                   |                |
    ROS2 / DDS          MCAP Files       Operating System
```

这是逻辑模块图。实际部署时，可以根据隔离性、稳定性和性能需求，将 ROS2 Adapter、插件运行时或数据处理服务放到独立进程。

### 3.1 Qt6 / QML

负责：

- 桌面窗口和导航
- Dock 和 Panel 布局
- Dashboard
- Runtime 管理界面
- 可视化界面
- Monitor 界面
- 设置和工作区管理

QML 不应直接连接 DDS，也不应由每个 Panel 自己实现 ROS2 订阅。

### 3.2 Rust Core

负责：

- 核心业务逻辑
- 服务生命周期
- 数据源管理
- 消息缓存和分发
- 时间轴与回放
- 插件运行时管理
- 配置和工作区管理
- Service Broker

### 3.3 ROS2 Adapter

负责与 ROS2 生态交互：

- DDS / RMW 接入
- Node、Topic、Service 发现
- Topic 订阅和发布
- Service 调用
- Parameter 操作
- ROS2 Graph 信息
- QoS 信息

ROS2 Adapter 与 Data Engine 应解耦。Adapter 负责 ROS2 语义和传输接入，Data Engine 负责跨数据源的数据统一管理。

### 3.4 MCAP Engine

负责：

- MCAP Reader / Writer
- Channel 和 Schema 读取
- Chunk 与索引访问
- 高效顺序读取
- 时间范围查询
- 录制和回放支持

建议优先使用成熟的 MCAP 开源实现，而不是自行设计私有日志格式。

### 3.5 Plugin Runtime

建议采用 Wasmtime + WIT：

- WASM 插件隔离执行
- 通过 WIT 定义稳定接口
- 为插件授予最小必要权限
- 限制文件、网络和系统资源访问
- 支持插件版本和依赖管理
- UI 插件通过受控接口与 Qt/QML Component System 集成

## 4. 核心模块边界

### 4.1 Runtime Manager 与 Data Engine

两者必须保持独立：

| 对比项 | Runtime Manager | Data Engine |
|---|---|---|
| 管理对象 | Node、Process、Launch | Message、Topic Stream、Data Source |
| 关注点 | 运行状态和控制 | 数据传输、存储和时间 |
| 输入 | ROS2 Graph、OS Process | Live、MCAP、Remote |
| 输出 | 启停控制、运行状态 | 消息流、查询、回放 |
| 典型功能 | 启动节点、查看进程 | 订阅、录制、播放 |

两者通过 Service Broker 协作，但不应相互持有内部实现依赖。

### 4.2 Service Broker

Service Broker 是 Rust Core 的服务治理层，负责：

- 服务注册与发现
- 服务生命周期
- 服务间调用
- 权限和能力控制
- 事件订阅与发布
- 插件与宿主之间的接口桥接

建议避免让所有模块通过一个巨大、无边界的全局 API 互相调用。应按领域定义接口，并明确同步调用、异步事件和流式数据的区别。

## 5. V1 产品范围

V1 应先完成一条端到端工作流，而不是追求面板数量。

```text
连接 ROS2
   |
发现 Node / Topic / Service
   |
启动和管理 Launch
   |
订阅 Topic 并查看消息
   |
通过 Plot / Image 展示数据
   |
录制为 MCAP
   |
打开 MCAP 并回放
   |
保存 Workspace 和 Panel 布局
```

### 5.1 V1 优先级

| 功能 | 优先级 | 说明 |
|---|---|---|
| ROS2 Adapter | P0 | ROS2 接入基础 |
| Service Broker | P0 | 核心服务治理 |
| Runtime Manager | P0 | Node、Launch、Process |
| Data Engine | P0 | 统一数据访问 |
| Topic Inspector | P0 | 消息检查 |
| Log Monitor | P0 | 日志查看 |
| Plot Panel | P0 | 数值可视化 |
| Image Panel | P0 | 图像可视化 |
| MCAP Reader / Writer | P0 | 录制与离线数据 |
| Workspace / Layout | P0 | 工作区保存 |
| 基础 3D Panel | P1 | 分阶段实现 |
| WASM Plugin Runtime | P1 | 插件扩展基础 |
| Plugin Marketplace | P2 | 插件分发 |
| Remote Robot Management | P2 | 远程管理 |

建议将 MCAP Reader / Writer 放在 V1，3D Panel 先实现基础版。不要让复杂 3D 渲染阻塞数据链路和产品主流程。

## 6. 关键技术决策

### 决策一：Qt6/QML 负责 UI，Rust 负责业务核心

- QML 负责展示、交互和布局。
- Rust 负责业务状态、数据服务和模块编排。
- ROS2 Adapter 负责 ROS2 接入。
- Panel 通过稳定 API 访问 Data Engine。

### 决策二：Data Engine 独立于 Runtime Manager

运行管理和数据管理有不同的生命周期、性能特征和故障边界。拆分后更容易支持离线 MCAP、远程数据源和多机器人数据。

### 决策三：Panel 是插件的重要扩展对象，但插件不等于 Panel

插件可以提供 Panel、Data Source、Message Processor、Diagnostics Rule 或其他后台能力。

### 决策四：先建立统一数据模型，再扩展可视化

不要让 Plot、Image、3D 各自实现 Topic 订阅、缓存和时间管理。统一数据模型和消息访问接口能显著降低后续维护成本。

### 决策五：工作区保存布局和数据源配置，不承担代码工程管理

Workspace 主要保存：

- Panel 类型和实例
- Panel 布局、尺寸和顺序
- Panel 配置
- 数据源配置
- Topic 选择
- 时间轴和播放状态（按需）
- 用户 Dashboard

## 7. 与 Foxglove 的关系

建议借鉴 Foxglove 的数据与可视化架构，但不必复制其全部产品形态。

| 领域 | Foxglove 借鉴点 | ROS2 Studio 的扩展方向 |
|---|---|---|
| Data Source | Live、Local、Cloud 抽象 | 多机器人和自定义数据源 |
| Data Engine | 消息访问与时间轴 | 统一缓存、查询和诊断 |
| MCAP | 开放记录格式 | 录制、比较、分析 |
| Panel | 独立可视化面板 | Qt/QML Panel 与插件结合 |
| Layout | 多面板工作区 | 可保存 Dashboard |
| Bridge | ROS2 与桌面端隔离 | ROS2 Adapter + Service Broker |
| Extension | 自定义 Panel 和数据处理 | WASM + WIT 插件体系 |
| Monitoring | 数据观察 | 更完整的运行健康诊断 |

差异化方向应放在 Runtime Manager、Monitor、系统级诊断、多机器人管理和可控插件平台上。

## 8. 推荐实施顺序

1. 确定核心领域模型：Data Source、Message、Schema、Timeline、Panel、Workspace。
2. 定义 Service Broker 的服务注册、调用、事件和权限接口。
3. 实现 ROS2 Adapter 和 Topic Inspector。
4. 实现 Data Engine 的 Live Source、消息缓存和分发。
5. 实现 MCAP Reader / Writer 和离线 Player。
6. 实现 Plot、Image、Log Panel。
7. 实现 Runtime Manager 和 Monitor 的完整闭环。
8. 实现 Workspace / Layout 保存恢复。
9. 引入基础 3D Panel。
10. 引入 WASM Plugin Runtime 和插件分发机制。

## 9. 最终产品定义

**ROS2 Studio — ROS2 Runtime Management & Data Visualization Platform**

面向机器人开发者的 ROS2 运行时管理、实时数据可视化、录制回放、监控诊断和插件扩展平台。

核心技术栈：

- Qt6 / QML：桌面 UI
- Rust：核心业务与服务治理
- Service Broker：模块间服务与事件通信
- ROS2 Adapter：ROS2 / DDS 接入
- Data Engine：统一数据管理
- MCAP：数据记录与回放
- Component / Panel System：可组合 UI 与可视化
- Wasmtime / WIT：插件运行时与接口标准

**核心架构原则：Runtime 管运行，Data Engine 管数据，Panel 管展示，Plugin 管扩展，Workspace 管组合。**

这五个边界构成 ROS2 Studio 的主要架构基础。
