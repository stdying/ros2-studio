# contracts

Rust workspace 与 `agent/` 之间唯一共享的内容（§4）。

| 目录 | 内容 | 代码生成 | 兼容性检查 |
| --- | --- | --- | --- |
| `proto/ros2studio/agent/v1/` | Agent 协议 `ros2studio.agent.v1`（Protobuf，§6）；`service Agent` 在 `agent.proto` | Rust：`crates/agent-client/build.rs`（tonic，只生成客户端；protoc 来自 `protoc-bin-vendored`）；C++：`agent/CMakeLists.txt`（子模块 `third_party/grpc` 构建出的 protoc + `grpc_cpp_plugin`） | `cargo xtask proto` |
| `proto/ros2studio/agent/runtime/v1/` | 预留的 `ros2studio.agent.runtime.v1`（§6.8），V1 为空 | — | 同上 |
| `wit/` | 插件接口 `ros2studio:plugin@1.0.0`（WIT，§12.3）：`types`、`host` 接口与 `processor`、`diagnostics-rule`、`data-source`、`panel` 四个 world；草案，P9-01 定稿 | `crates/plugin-host`（Wasmtime `bindgen!`） | `cargo xtask wit` |
| `proto/baseline/`、`wit/baseline/` | 上一个发布版本的副本，兼容性检查的对照 | — | — |

- 改协议或接口后运行 `cargo xtask proto` / `cargo xtask wit`（CI 的 `logic` 也会运行）：相对 baseline 的破坏性变更会失败，新增字段、rpc、函数、类型不受限制。
- 删除字段时用 `reserved` 保留它的编号；破坏性变更只能放进新的主版本（`ros2studio.agent.v2`、`ros2studio:plugin@2.0.0`）。
- 发布后（或开始新的主版本时）用 `cargo xtask proto --update-baseline` / `cargo xtask wit --update-baseline` 更新 baseline。
