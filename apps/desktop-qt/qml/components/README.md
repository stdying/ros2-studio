# Component（§3.3、§11.1）

可复用、无业务语义的 QML 控件（手写 C++ Component 在 `../../cpp/`）。

- 只依赖自身属性，不访问任何服务或适配层对象；大数据经不透明 ID（如 `frameId`）取数。
- V1 目录：Tree、DataTable、Chart、ImageView、SceneView、MapView、TopicSelector、FieldPathPicker、TimeSlider、ValueForm、StatusBadge、EventTimeline。
- 新 QML 文件要加到 `build.rs` 的 `qml_files`。
