# ROS2 Studio V1.3 任务清单

按 `docs/spec/ros2-studio-v1.3.md` §16.2 的 P0–P10 拆分，共 49 个任务。每个阶段一个文件（如 `P4.md` 中的 `P4-03`）。执行方式见仓库根目录 `CLAUDE.md`。

## 使用方式

给 Claude Code 的指令示例：

> 执行任务 P4-03。先读 CLAUDE.md、docs/tasks/P4.md 中的 P4-03 和它引用的规范章节，完成后按 CLAUDE.md 的流程更新本清单。

- 只有“依赖”全部为“完成”的任务才能开始；同一阶段内无相互依赖的任务可以并行。
- 带 🔬 的任务包含 §16.1 的技术验证，结论可能需要回头修改规范。
- 状态取值：未开始 / 进行中 / 完成 / 阻塞（写明原因）/ 不需要（写明理由）。

## 里程碑

| 里程碑 | 完成的任务 | 能演示什么 |
| --- | --- | --- |
| M1 第一条端到端 | P0–P3 | 桌面端连接 Agent → Graph 列表 → 订阅 Topic → Topic Panel 实时刷新 |
| M2 录制回放闭环 | + P4、P5 | 两端录制 → 打开 MCAP / rosbag2 回放 → Plot / Image 同步 → 保存工作区 |
| M3 可监控 | + P6 | 告警、Diagnostics、TF 异常可发现并跳到对应时刻 |
| M4 可编辑 | + P7 | 参数、发布、Service 写操作闭环，受 Agent 权限保护 |
| M5 可视化齐全 | + P8 | 3D、Map |
| M6 可扩展 | + P9 | 四类 WASM 插件 |
| M7 V1 RC | + P10 | 兼容连接、压测、安全复核、安装包 |

## 任务总表

| ID | 任务 | 依赖 | 状态 |
| --- | --- | --- | --- |
| P0-01 | 仓库骨架与 Cargo workspace | — | 完成 |
| P0-02 | xtask：doctor / check / test / proto / wit / plugins | P0-01 | 完成 |
| P0-03 | CI：logic / agent / app / 夜间 | P0-02 | 进行中（GitHub 上除 app-windows 外全部通过；Windows 已过 clippy，链接时 qdirect2d 与 qwindows 冲突已修改，待重跑） |
| P0-04 | Agent 协议 proto 与插件 WIT 草案 | P0-02 | 未开始 |
| P1-01 | domain：msg/srv 定义解析与类型树 | P0-01 | 未开始 |
| P1-02 | 🔬 domain：CDR 解码 | P1-01 | 未开始 |
| P1-03 | domain：CDR 编码与对照样本框架 | P1-02 | 未开始 |
| P1-04 | application 基础设施、领域模型与 Port trait | P0-01 | 未开始 |
| P1-05 | Service Broker | P1-04 | 未开始 |
| P1-06 | fake-agent、ConnectionService 与 CLI 骨架 | P1-02, P1-05 | 未开始 |
| P2-01 | 🔬 Agent 骨架：gRPC、握手、心跳、配置 | P0-04 | 未开始 |
| P2-02 | Agent：Graph 快照与增量 | P2-01 | 未开始 |
| P2-03 | Agent：订阅转发与类型定义 | P2-01 | 未开始 |
| P2-04 | 🔬 agent-client、CLI 端到端与 agent CI | P1-06, P2-02, P2-03 | 未开始 |
| P3-01 | Data Engine 实时链路 | P1-06 | 未开始 |
| P3-02 | GraphService 与列表服务（按帧合并） | P1-06 | 未开始 |
| P3-03 | 🔬 桌面壳、Component 库骨架与连接界面 | P3-02, P0-03 | 未开始 |
| P3-04 | Topic Panel 与 Graph Panel（M1） | P3-01, P3-03, P2-04 | 未开始 |
| P4-01 | 🔬 File Source：MCAP 与 rosbag2 | P3-01, P1-03 | 未开始 |
| P4-02 | Timeline 与 Player | P4-01 | 未开始 |
| P4-03 | 🔬 多数据源时间同步 | P4-02, P2-04 | 未开始 |
| P4-04 | 🔬 Query Engine | P4-01 | 未开始 |
| P4-05 | Studio 端 Recorder | P4-01 | 未开始 |
| P4-06 | 🔬 Agent 端录制与 Remote File Source | P4-01, P2-04 | 未开始 |
| P5-01 | PanelService 与 Component 目录 | P3-04 | 未开始 |
| P5-02 | WorkspaceService 与 Dock 布局 | P5-01 | 未开始 |
| P5-03 | 🔬 Plot、Log、Table Panel | P5-01, P4-04 | 未开始 |
| P5-04 | Image Panel 与帧注册表（M2） | P5-01, P4-02 | 未开始 |
| P6-01 | Agent 系统指标、Topic 统计与 Metrics Source | P2-04, P3-01 | 未开始 |
| P6-02 | MonitorService：规则、健康状态、告警 | P1-05, P4-04 | 未开始 |
| P6-03 | TransformService | P3-01, P4-02 | 未开始 |
| P6-04 | 监控项落地与异常场景 | P6-01, P6-02, P6-03 | 未开始 |
| P6-05 | TF Panel 与 Diagnostics Panel（M3） | P6-04, P5-01 | 未开始 |
| P7-01 | Agent：参数、发布、Service 调用 | P2-04 | 未开始 |
| P7-02 | Agent：TLS、令牌、白名单、审计、配额 | P7-01, P4-06 | 未开始 |
| P7-03 | EditService 与 CLI 编辑命令 | P1-03, P7-01 | 未开始 |
| P7-04 | 编辑类 Panel（M4） | P7-03, P5-01 | 未开始 |
| P8-01 | 🔬 3D 渲染选型与 SceneView Component | P5-01, P6-03 | 未开始 |
| P8-02 | 3D Panel 内容与 Agent FetchAsset | P8-01, P2-04 | 未开始 |
| P8-03 | Map Panel（M5） | P6-03, P5-01 | 未开始 |
| P9-01 | 🔬 Plugin Host：Wasmtime 与 WIT 定稿 | P1-05, P0-04 | 未开始 |
| P9-02 | 后台插件：处理器、诊断规则、数据源 | P9-01, P6-02, P4-01 | 未开始 |
| P9-03 | 声明式 Panel | P9-01, P5-01 | 未开始 |
| P9-04 | 插件安装、权限与示例插件（M6） | P9-02, P9-03 | 未开始 |
| P10-01 | 🔬 foxglove-client 兼容连接 | P7-03, P3-01 | 未开始 |
| P10-02 | 🔬 压测、稳定性与带宽实测 | P5-04, P6-04, P7-02 | 未开始 |
| P10-03 | Agent 按类型转换（视 P10-02 结论） | P10-02 | 未开始 |
| P10-04 | 可观测性、诊断包与安全复核 | P7-02, P9-04 | 未开始 |
| P10-05 | 打包与发布（M7） | 其余全部 | 未开始 |

## §16.1 技术验证在哪些任务里完成

| 技术验证 | 任务 |
| --- | --- |
| Agent 可行性 | P2-01、P2-03、P7-01 |
| Agent 端录制 | P4-06 |
| Rust CDR 编解码 | P1-02 |
| MCAP / rosbag2 | P4-01 |
| 传输与带宽（含 QUIC 是否必要） | P2-04、P10-02 |
| 时钟同步 | P4-03 |
| 3D 渲染 | P8-01 |
| 插件运行时 | P9-01 |
| Query Engine | P4-04 |
| foxglove_bridge | P10-01 |
| 桌面端三平台 | P3-03、P10-05 |
