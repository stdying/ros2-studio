# Panel Renderer（§11.1）

用 Component 拼出 Panel 界面；只绑定该 Panel 的适配层 QObject 状态，不自行订阅、缓存或管理时间（逻辑在 `application`）。

- 新 QML 文件要加到 `build.rs` 的 `qml_files`。
- 已有（P3-04）：
  - `TopicPanel`：绑定 `TopicPanelModel`（消息行）、`ValueTreeModel`（值树，`panel` 设为前者的 `handle`）和一个 `TopicListModel`（选 Topic）。`show(sourceId, topic)` 供其他视图（Graph）打开 Topic。
  - `GraphPanel`：绑定 `GraphPanelModel`；Topic 行激活时发出 `topicActivated(sourceId, topic)`，由窗口接到 Topic Panel。
- P3 只有简单的单 Panel 布局（`shell/DockArea.qml`：每个 Panel 一个标签页）；Panel 系统与布局保存在 P5。
