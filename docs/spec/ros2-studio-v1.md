# ROS2 Studio 可视化系统架构设计（V1）

**文档版本：** V1.0\
**文档状态：** 架构方案 / 供技术评审\
**技术基线：** Qt 6 + QML + C++ + Rust + ROS 2\
**设计参考：** Foxglove 的 Panel、Layout、时间轴和多数据源理念

------------------------------------------------------------------------

## 1. 文档目标

本文档将 ROS2 Studio 的可视化方向整理为可实施的 V1
架构方案，明确产品定位、功能范围、模块边界、数据模型、核心 API、UI
组织方式、技术选型、性能要求和迭代路线。

本文不是对 Foxglove 的简单复刻。目标是构建一个面向 ROS 2
开发、调试、运行监控和数据分析的桌面工作台，并为后续插件生态和远程协作预留扩展能力。

## 2. 产品定位与设计原则

### 2.1 产品定位

ROS2 Studio 定位为：

> IDE Shell + ROS 2 Specialized Editors + Runtime Tools + Visualization
> Workspace + Plugin Platform

它既不是单纯的代码编辑器，也不是单一的 RViz 替代品，而是围绕 ROS 2
项目开发与运行生命周期组织工具。

核心能力包括：

-   Workspace / Project 管理
-   Node、Topic、Service、Action 管理
-   Launch 文件编辑与运行
-   ROS 2 参数配置
-   实时数据可视化
-   ROS Bag / MCAP 数据分析与回放
-   设备和远程机器人连接
-   插件扩展

### 2.2 架构原则

1.  **QML 优先：** 主工作区、Dock、Panel、工具栏和交互界面以 QML 实现。
2.  **Rust Core：**
    负责业务编排、数据管线、缓存、时间同步、项目服务和跨平台抽象。
3.  **C++/Qt Native：** 负责 Qt 扩展、ROS 2
    原生集成、高性能渲染桥接，以及必要的 QWidget 兼容层。
4.  **数据源统一：** ROS 2 Live、MCAP、ROS
    Bag、远程数据源对上层暴露统一接口。
5.  **Panel 插件化：**
    面板由注册表管理，具备独立生命周期、配置和数据绑定。
6.  **数据与 UI 解耦：** Panel 不直接创建 ROS 2
    Subscriber，不自行维护重复的数据缓存。
7.  **时间统一：** Plot、Image、3D、Raw Message 等面板由全局 Time
    Controller 协调。
8.  **大数据零拷贝优先：** PointCloud2、Image 等数据避免逐条转换为 QML
    JavaScript 对象。

## 3. 总体架构

``` text
+--------------------------------------------------------------+
|                         ROS2 Studio                           |
|                                                              |
|  +-------------------------- QML UI -----------------------+ |
|  | Application Shell | Workspace | Panel Layout | Editors  | |
|  | Topic Browser     | Toolbars  | Inspector    | Console   | |
|  +-----------------------------+----------------------------+ |
|                                |                              |
|  +----------------------- Visualization Framework --------+ |
|  | Panel Manager | Panel Registry | Layout Manager         | |
|  | Topic Binding | Panel Settings | Time Controller        | |
|  +-----------------------------+----------------------------+ |
|                                |                              |
|  +-------------------------- Data Pipeline ----------------+ |
|  | DataSource | Message Bus | Decoder | Schema Registry     | |
|  | Cache      | Time Sync   | Converter | Query/Filter       | |
|  +-----------------------------+----------------------------+ |
|                                |                              |
|  +---------------------- Runtime / Core -------------------+ |
|  | Project | Process | Node Graph | Launch | Device         | |
|  | Service Broker | Plugin Host | Remote Connection         | |
|  +-----------------------------+----------------------------+ |
|                                |                              |
|  +--------------------------- Adapters --------------------+ |
|  | ROS 2 Live | MCAP | rosbag2 | Remote Agent | File Source  | |
|  +----------------------------------------------------------+ |
+--------------------------------------------------------------+
```

### 3.1 技术职责

  ----------------------------------------------------------------------------------------------
  层                      主要技术                主要职责
  ----------------------- ----------------------- ----------------------------------------------
  UI Shell                QML / Qt Quick          主窗口、布局、交互、主题、Dock/Panel

  Native UI               C++ / Qt                高性能控件、Qt 扩展、必要的原生视图

  Core                    Rust                    业务服务、数据管线、缓存、时间同步、插件编排

  ROS Adapter             C++ 或 Rust             ROS 2 Graph、Topic、Service、Action、QoS

  Data Adapter            Rust/C++                MCAP、rosbag2、远程数据接入

  Renderer                Qt Quick / Qt Graphs /  图像、曲线、表格、图形和 3D 渲染
                          Qt Quick 3D             
  ----------------------------------------------------------------------------------------------

### 3.2 QML、C++、Rust 边界

-   QML 不直接承担 ROS 2 通信和大数据解析。
-   Rust Core 不直接操作 QML Item 或 Qt GUI 对象。
-   C++ 作为 Qt/Rust
    之间的边界层，负责对象注册、信号槽、共享内存/缓冲区桥接。
-   数据所有权必须明确，避免 Rust 与 C++
    对同一可变文档或消息缓冲区形成双重所有权。
-   高频数据不通过大量细粒度 QML
    属性更新传递；采用批量通知、共享缓冲区或 GPU Buffer。

## 4. Visualization Workspace 产品设计

### 4.1 工作区布局

推荐采用三栏加底部工具区：

``` text
+------------------+------------------------------------------+
| DATA             | Visualization Workspace                 |
|  Topics          | +--------------------+-----------------+ |
|  Services        | | 3D Scene           | Image           | |
|  Actions         | +--------------------+-----------------+ |
|                  | | Plot               | Raw Messages    | |
| PANELS           | +--------------------+-----------------+ |
|  3D              |                                          |
|  Plot            |                                          |
|  Image           |                                          |
|  Table           |                                          |
+------------------+------------------------------------------+
| Logs | Diagnostics | Node Status | Terminal | Time Control |
+--------------------------------------------------------------+
```

### 4.2 交互能力

V1 应支持：

-   从 Topic Browser 拖拽 Topic 到 Panel。
-   一个 Topic 同时绑定多个 Panel。
-   Panel 新建、关闭、移动、分割、合并、最大化和恢复。
-   Panel 配置独立保存。
-   Workspace Layout 保存、加载、复制和重置。
-   Live、MCAP、ROS Bag 数据源切换。
-   全局时间轴、暂停、单步、跳转和播放速率控制。
-   从 3D 对象或曲线数据跳转到 Raw Message。
-   Topic、时间范围和消息类型过滤。

### 4.3 Panel 与 Dock 的关系

Panel 是可视化工作区内的功能单元，不应与传统固定 Dock 一一绑定。

建议： - 左侧 Topic Browser、Panel Library 作为固定工具区域。 -
中央区域由 Panel Layout Manager 管理。 - 底部
Logs、Diagnostics、Terminal 可作为工具区。 - Panel 的布局状态与 Panel
自身配置分开存储。

## 5. Panel 系统设计

### 5.1 Panel 的定义

每个 Panel 至少包含：

-   唯一类型 ID
-   显示名称和图标
-   版本号
-   生命周期
-   配置 Schema
-   数据订阅声明
-   UI 入口
-   能力声明（是否支持 Live、Playback、时间同步等）

Panel 不直接创建 ROS 2 Subscriber，而是通过 Topic Binding / Data Query
服务消费统一消息流。

### 5.2 Panel 生命周期

``` text
Registered
   |
   v
Created
   |
   v
Configured
   |
   v
Attached to Layout
   |
   v
Active <----> Suspended
   |
   v
Detached
   |
   v
Disposed
```

-   `Created`：实例创建。
-   `Configured`：加载配置。
-   `Attached`：进入布局并获得数据绑定。
-   `Active`：可见并处理数据。
-   `Suspended`：不可见或被暂停，可降低刷新频率。
-   `Detached`：从布局移除，释放临时资源。
-   `Disposed`：销毁实例。

### 5.3 Panel Registry

注册表负责：

-   Panel 类型注册和发现。
-   检查 ID 冲突和 API 版本兼容性。
-   提供 Panel 元数据。
-   创建 Panel 实例。
-   管理内置 Panel 和第三方 Panel。

### 5.4 Panel API 草案

``` rust
pub trait PanelPlugin {
    fn descriptor(&self) -> PanelDescriptor;

    fn create_instance(
        &self,
        context: PanelContext
    ) -> Result<PanelInstance, PanelError>;
}

pub struct PanelDescriptor {
    pub type_id: String,
    pub display_name: String,
    pub version: String,
    pub config_schema: Schema,
    pub capabilities: PanelCapabilities,
}

pub struct PanelCapabilities {
    pub supports_live: bool,
    pub supports_playback: bool,
    pub supports_time_sync: bool,
    pub supports_multiple_topics: bool,
}
```

实际 V1 可以先采用进程内内置 Panel Registry；第三方动态插件 ABI/WASM
沙箱不应成为 V1 的阻塞项。

## 6. Panel 功能规划

### 6.1 V1 核心 Panel

  ------------------------------------------------------------------------------------------------------
  Panel                                       优先级 功能
  --------------------- ---------------------------- ---------------------------------------------------
  3D Scene                                        P0 TF、Robot
                                                     Model、PointCloud2、LaserScan、Path、Pose、Marker

  Image / Camera                                  P0 Image、CompressedImage、视频流显示

  Plot                                            P0 数值曲线、多字段、时间轴同步

  Raw Messages                                    P0 消息树、字段查看、复制和过滤

  Table                                           P0 多 Topic 字段表格、数值和状态列

  Log / Console                                   P0 ROS 日志、级别过滤、关键字搜索

  TF Tree                                         P0 坐标树、父子关系、频率和异常检查

  ROS Graph                                       P0 Node、Topic、Publisher、Subscriber 拓扑
  ------------------------------------------------------------------------------------------------------

### 6.2 V2 扩展 Panel

  ---------------------------------------------------------------------------------------------------
  Panel                                       优先级 功能
  --------------------- ---------------------------- ------------------------------------------------
  State Transitions                               P1 Bool、枚举、离散状态变化时间线

  Diagnostics                                     P1 DiagnosticArray 状态汇总和详情

  Map                                             P1 OccupancyGrid、地图叠加

  Gauge / Indicator                               P1 数值仪表、状态指示

  Navigation Debugger                             P1 Nav2
                                                     Costmap、Path、Goal、Pose、Footprint、Recovery

  QoS Analyzer                                    P1 QoS 参数、Endpoint 和兼容性分析
  ---------------------------------------------------------------------------------------------------

### 6.3 V3 扩展方向

-   多机器人数据对比。
-   自定义 Panel 插件市场。
-   3D 传感器融合。
-   AI 辅助日志和异常分析。
-   数据转换、导出和自动化分析。
-   团队共享 Layout 和远程协作。

## 7. 数据管线设计

### 7.1 统一数据流

``` text
ROS 2 Live ----+
MCAP ----------+--> DataSource --> Decoder --> Message Bus
rosbag2 -------+                              |
Remote Agent --+                              v
                                         Cache / Time Sync
                                                |
                                                v
                                      Topic Binding / Query
                                                |
                                                v
                                          Panel Manager
                                                |
                                                v
                                             Panels
```

### 7.2 DataSource 抽象

``` rust
pub trait DataSource {
    fn id(&self) -> DataSourceId;
    fn capabilities(&self) -> DataSourceCapabilities;
    async fn open(&mut self, config: DataSourceConfig)
        -> Result<(), DataSourceError>;
    async fn close(&mut self) -> Result<(), DataSourceError>;
    async fn topics(&self) -> Result<Vec<TopicDescriptor>, DataSourceError>;
    async fn subscribe(&mut self, request: SubscribeRequest)
        -> Result<SubscriptionId, DataSourceError>;
    async fn unsubscribe(&mut self, id: SubscriptionId)
        -> Result<(), DataSourceError>;
}
```

统一接口的意义： - Panel 不关心数据来自 ROS 2 Live 还是 MCAP。 - 同一套
Panel 可以用于实时调试和离线分析。 - 未来可以加入远程
Agent、网络流和自定义文件格式。

### 7.3 MessageEnvelope

``` rust
pub struct MessageEnvelope {
    pub source_id: DataSourceId,
    pub topic: String,
    pub message_type: String,
    pub schema_id: Option<String>,

    // 数据源记录时间
    pub log_time_ns: u64,

    // 发布端时间（如果数据源可提供）
    pub publish_time_ns: Option<u64>,

    // ROS Header 时间与 Frame 信息
    pub header_stamp_ns: Option<i64>,
    pub frame_id: Option<String>,

    // 接收时间
    pub receive_time_ns: Option<u64>,

    // 编码后的消息负载
    pub payload: SharedBuffer,
}
```

**时间字段必须严格区分：**

  字段                含义
  ------------------- -----------------------
  `log_time_ns`       数据源记录或日志时间
  `publish_time_ns`   发布端时间（可选）
  `header_stamp_ns`   ROS Header 中的时间戳
  `receive_time_ns`   本机接收时间

不能把这些时间字段统一命名为 timestamp，否则回放、TF
匹配和跨设备同步会出现歧义。

### 7.4 Message Bus

Message Bus 提供：

-   Topic 级订阅分发。
-   消息类型和 Schema 查询。
-   过滤条件。
-   背压与丢弃策略。
-   批量消息推送。
-   订阅生命周期管理。

建议采用共享订阅：多个 Panel 订阅同一 Topic
时，底层尽量复用一次数据接收和解码结果，而不是每个 Panel 单独创建 ROS 2
Subscriber。

### 7.5 Decoder 与 Schema Registry

职责： - 根据 ROS 2 类型名和 Schema 解码消息。 -
支持标准消息与自定义消息。 - 缓存类型元信息和字段访问路径。 -
提供字段路径查询，例如 `pose.position.x`。 - 为 Raw、Plot、Table 等
Panel 提供统一字段访问能力。

自定义消息类型的发现和加载要考虑 ROS 2
工作空间环境、接口包路径、类型支持库和版本兼容性。

### 7.6 Cache Manager

缓存策略按数据类型区分：

-   高频数值：环形缓冲区。
-   Image：有限帧缓存，优先保留关键时间点。
-   PointCloud2：按容量和时间窗口限制缓存。
-   Raw Message：按字节数和消息数量双重限制。
-   Playback：支持按时间索引查询。

缓存必须有全局内存预算，避免单个 Panel 无限占用内存。

## 8. 全局时间控制器

### 8.1 目标

Time Controller 为所有支持时间同步的 Panel 提供统一时间基准，使用户在
Plot 上选中某一时刻时，Image、3D、Raw Message 等面板可以同步定位。

### 8.2 核心能力

-   当前时间与时间范围。
-   Live / Playback 模式。
-   播放、暂停、单步。
-   播放速率。
-   时间跳转。
-   时间范围选择。
-   多数据源时间映射。
-   时间同步事件广播。

### 8.3 API 草案

``` rust
pub struct TimeState {
    pub mode: TimeMode,
    pub current_time_ns: i64,
    pub start_time_ns: Option<i64>,
    pub end_time_ns: Option<i64>,
    pub playback_rate: f64,
    pub paused: bool,
}

pub enum TimeMode {
    Live,
    Playback,
    Paused,
}

pub trait TimeController {
    fn state(&self) -> TimeState;
    fn seek(&mut self, time_ns: i64);
    fn set_playback_rate(&mut self, rate: f64);
    fn play(&mut self);
    fn pause(&mut self);
    fn step(&mut self, direction: StepDirection);
}
```

注意：Live 模式的墙钟时间、ROS 时间、仿真时间和 Bag
时间不一定相同，需要定义明确的 Clock Domain 和映射策略。

## 9. Layout 与 Panel 配置

### 9.1 分离存储

建议将以下内容分开：

1.  Workspace Layout：面板位置、分割比例、活动面板。
2.  Panel Instance Config：单个面板的 Topic、字段、显示选项。
3.  Workspace Data Source Config：数据源连接信息。
4.  User Preferences：主题、默认刷新率等个人偏好。

### 9.2 Layout JSON 示例

``` json
{
  "version": 1,
  "layout_id": "robot-debug",
  "name": "Robot Debug",
  "root": {
    "type": "split",
    "direction": "horizontal",
    "children": [
      {
        "type": "panel",
        "instance_id": "scene-1",
        "panel_type": "ros2studio.3d-scene"
      },
      {
        "type": "split",
        "direction": "vertical",
        "children": [
          {
            "type": "panel",
            "instance_id": "plot-1",
            "panel_type": "ros2studio.plot"
          },
          {
            "type": "panel",
            "instance_id": "image-1",
            "panel_type": "ros2studio.image"
          }
        ]
      }
    ]
  }
}
```

Panel 配置单独保存，例如：

``` json
{
  "instance_id": "plot-1",
  "panel_type": "ros2studio.plot",
  "config_version": 1,
  "config": {
    "series": [
      {
        "topic": "/odom",
        "field": "twist.twist.linear.x",
        "label": "Linear Velocity"
      }
    ],
    "time_window_seconds": 30
  }
}
```

必须处理未知 Panel
类型、配置版本迁移、缺失数据源和损坏布局。加载失败时应尽可能恢复其他可用面板。

## 10. Qt 6 技术选型

### 10.1 3D Visualization

候选方案： - V1 优先复用 RViz2 的成熟能力或评估可嵌入方案。 - 自研时评估
Qt Quick 3D，但要充分验证
PointCloud2、TF、URDF、OccupancyGrid、LaserScan 等复杂场景。 - 避免 V1
从零实现完整机器人 3D 渲染体系。

关键难点： - TF 时间历史和坐标变换。 - PointCloud2 大规模点数据。 - URDF
/ Mesh 资源加载。 - 多种 Marker 和地图叠加。 - GPU Buffer
更新和渲染性能。

### 10.2 Image / Camera

-   QML Image 用于普通静态图像。
-   视频和高频图像应使用专门渲染路径。
-   解码放在后台线程。
-   CompressedImage、H.264/H.265 等按编码类型选择解码器。
-   尽量避免每帧进行多次 CPU 拷贝。

### 10.3 Plot

-   可评估 Qt Graphs。
-   自行实现 ROS 字段解析、环形缓存、抽样、时间同步和配置。
-   高频消息不应逐条触发 QML 更新。
-   后台聚合后按固定刷新周期批量提交，目标刷新率可配置为 30--60 FPS。
-   采用像素宽度相关的降采样，避免绘制远超屏幕像素数量的数据点。

### 10.4 Raw Messages / Table

-   QML TreeView 展示消息层级。
-   QML TableView 展示字段列和多 Topic 数据。
-   大消息采用按需展开和延迟解析。
-   字段路径查询由 Decoder 提供，不在 QML 中重复实现。

### 10.5 TF Tree / ROS Graph

-   TF Tree：QML TreeView 或专用图形组件。
-   ROS Graph：可先采用 QML Canvas/自定义
    QQuickItem；节点数量较大时需要增量布局和视口裁剪。
-   Graph 数据来自 ROS 2 Graph Adapter，不由 UI 扫描系统状态。

### 10.6 QWidget 与 QML 的边界

建议主 UI 使用 QML。不要把 QWidget 当作普通 QML Item 使用，也不要在 V1
大规模混合两套窗口体系。

如果必须集成 QWidget： - 优先作为独立原生窗口或经过验证的 Native View
Host。 - 处理焦点、键盘、DPI、层级、尺寸、生命周期和平台差异。 -
先做独立原型验证，不将复杂 QWidget 嵌入能力作为 V1 的基础假设。

## 11. ROS 2 Adapter

ROS 2 Adapter 应对上层屏蔽 RMW 和 ROS 2 运行环境差异，提供：

-   ROS 2 Domain / Discovery 状态。
-   Node、Topic、Service、Action 枚举。
-   Publisher / Subscriber Endpoint 信息。
-   QoS 配置与兼容性检查。
-   Topic 订阅和消息接收。
-   参数读取、设置和事件。
-   日志接收。
-   Launch / Process 状态桥接。

建议将 ROS 2 Adapter 与核心数据模型解耦。具体采用 rclcpp、rclrs 或独立
Agent，应根据 ROS 2
发行版支持、依赖稳定性和部署方式评估，不宜在未验证前假设纯 Rust
方案覆盖全部能力。

## 12. 性能与可靠性要求

### 12.1 性能原则

-   高频消息批量交付 UI。
-   解码、压缩解码、文件读取和索引建立均在后台执行。
-   共享数据缓冲区，减少跨语言和跨线程复制。
-   大数据按需解析、按需渲染。
-   Panel 不可见时降低刷新频率或暂停非必要计算。
-   采用背压策略，避免 UI 卡顿导致内存无限增长。

### 12.2 必须监控的指标

-   每个 Topic 消息频率。
-   接收、解码、分发和渲染耗时。
-   缓存内存占用。
-   消息丢弃数量。
-   UI 帧率。
-   数据源延迟。
-   Panel 单独 CPU/GPU 开销。

### 12.3 故障隔离

-   单个 Panel 崩溃不应导致整个工作区退出。
-   数据源断开时 Panel 显示明确状态，并允许重连。
-   解码失败应记录错误，不应阻塞消息总线。
-   Layout 加载遇到未知 Panel 时保留占位信息，避免整个布局丢失。

## 13. V1 实施范围与里程碑

### Phase 0：技术验证

-   Qt 6 QML 与 Rust/C++ 桥接。
-   ROS 2 Topic 订阅与统一消息结构。
-   一个 Plot Panel 原型。
-   一个 Image Panel 原型。
-   一个 3D 方案验证。
-   Layout 分割和保存原型。

### Phase 1：框架骨架

-   QML Workspace Shell。
-   Panel Registry / Panel Manager。
-   Layout Manager。
-   DataSource API。
-   MessageEnvelope / Message Bus。
-   Time Controller 基础接口。
-   ROS 2 Live Adapter。

### Phase 2：V1 面板交付

-   Raw Messages。
-   Table。
-   Plot。
-   Image / Camera。
-   Log / Console。
-   TF Tree。
-   ROS Graph。
-   3D Scene（优先集成成熟实现）。

### Phase 3：离线数据与稳定性

-   MCAP DataSource。
-   rosbag2 DataSource。
-   时间轴回放。
-   缓存和背压。
-   性能监控。
-   Layout 恢复和配置迁移。

### V1 验收标准

1.  至少支持 ROS 2 Live 和一种离线数据源。
2.  同一 Topic 可被多个 Panel 复用。
3.  Layout 可保存、关闭应用后重新加载。
4.  Plot、Image、Raw Message 可围绕统一时间定位。
5.  大消息不会因逐条 QML 更新造成明显卡顿。
6.  数据源断开、消息解码失败和 Panel 错误均有可见反馈。
7.  核心面板不依赖彼此的私有数据副本。

## 14. 风险与待验证事项

  ------------------------------------------------------------------------------------
  风险                    影响                    建议
  ----------------------- ----------------------- ------------------------------------
  RViz2 与 QML 集成复杂   3D 面板进度             尽早做原型，验证渲染窗口与生命周期

  ROS 2 自定义消息解码    Raw/Plot/Table 能力     先确定 Schema 和类型支持策略

  Rust/C++ 数据桥接       性能与稳定性            明确 Buffer 所有权和线程模型

  多时钟域                回放和 TF 对齐          引入 Clock Domain 与时间映射

  高频数据                UI 卡顿、内存增长       批处理、背压、环形缓存和降采样

  QWidget/QML 混合        焦点和窗口层级问题      QML 优先，少量原生视图独立验证

  插件 ABI 稳定性         后续兼容性              V1 先稳定内部 API，外部 ABI 后置
  ------------------------------------------------------------------------------------

## 15. 最终架构决策建议

V1 建议确定以下决策：

1.  **UI：** QML 作为主界面，C++ 提供 Qt 扩展，Rust 不直接操作 UI。
2.  **可视化：** Panel 化，统一由 Panel Manager 管理生命周期和配置。
3.  **数据：** ROS 2 Live、MCAP、rosbag2 统一抽象为 DataSource。
4.  **消息：** 使用统一
    MessageEnvelope，明确区分日志时间、发布时间、Header 时间和接收时间。
5.  **订阅：** 共享订阅和统一 Message Bus，Panel 不直接创建底层
    Subscriber。
6.  **时间：** 全局 Time Controller 作为跨 Panel 同步的唯一入口。
7.  **布局：** Layout 与 Panel Config 分离，使用带版本号的 JSON。
8.  **3D：** V1 优先复用成熟方案，不从零实现完整 RViz 能力。
9.  **插件：** V1 先做内置插件注册机制，外部动态插件和沙箱放到后续版本。
10. **性能：**
    高频数据批处理、共享缓冲区、后台解码、缓存预算和背压必须从第一版纳入设计。

------------------------------------------------------------------------

## 附录 A：建议的代码目录

``` text
ros2-studio/
├── apps/
│   └── desktop/
│       ├── qml/
│       └── cpp/
├── crates/
│   ├── app-core/
│   ├── project-service/
│   ├── service-broker/
│   ├── visualization-core/
│   ├── panel-api/
│   ├── data-source-api/
│   ├── message-bus/
│   ├── message-decoder/
│   ├── schema-registry/
│   ├── cache-manager/
│   ├── time-controller/
│   ├── mcap-adapter/
│   └── remote-protocol/
├── ros2/
│   ├── ros2-adapter/
│   └── ros2-native-bridge/
├── panels/
│   ├── panel-3d/
│   ├── panel-image/
│   ├── panel-plot/
│   ├── panel-raw/
│   ├── panel-table/
│   ├── panel-log/
│   ├── panel-tf-tree/
│   └── panel-ros-graph/
├── resources/
│   ├── icons/
│   ├── themes/
│   └── layouts/
└── docs/
```

## 附录 B：参考产品与技术

-   Foxglove：Panel、Layout、3D、Image、Plot、Diagnostics、State
    Transitions 等交互与产品设计参考。
-   RViz2：ROS 2 机器人 3D 可视化能力参考。
-   PlotJuggler：时序数据分析与曲线交互参考。
-   MCAP：高效记录和回放机器人数据的文件格式。
-   Qt 6：QML、Qt Quick、Qt Graphs、Qt Quick 3D 等 UI 和渲染技术。
-   ROS 2：Topic、Service、Action、QoS、TF、消息类型和 rosbag2 生态。

以上产品是设计参考，不代表 ROS2 Studio
必须依赖其全部实现或采用相同内部架构。
