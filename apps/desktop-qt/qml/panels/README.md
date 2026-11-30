# Panel Renderer（§11.1）

用 Component 拼出 Panel 界面；只绑定该 Panel 的适配层 QObject 状态，不自行订阅、缓存或管理时间（逻辑在 `application`）。

- 新 QML 文件要加到 `build.rs` 的 `qml_files`。
