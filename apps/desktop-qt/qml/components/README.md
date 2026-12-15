# Component（§3.3、§11.1）

可复用、无业务语义的 QML 控件（手写 C++ Component 在 `../../cpp/`）。

- 只依赖自身属性，不访问任何服务或适配层对象；大数据经不透明 ID（如 `frameId`）取数。
- V1 目录：Tree、DataTable、Chart、ImageView、SceneView、MapView、TopicSelector、FieldPathPicker、TimeSlider、ValueForm、StatusBadge、EventTimeline。
- 已有（P3-03）：
  - `Tree`：任意树模型，显示 `textRole`，`activated(index)`。
  - `DataTable`：任意列表模型，`columns` 指定角色、标题、宽度和能否排序；点表头发出 `sortRequested`，由使用方排序；`dimRole` 为假的行淡显。
  - `TopicSelector`：从带 `name`、`typeName`、`sourceId` 角色的模型里选 Topic；输入时发出 `filterEdited`，由使用方过滤；`typeName` 限定类型。
  - `StatusBadge`：按 `status` 着色的圆点加文字。
- 测试：`tests/qml/tst_components.qml` 只用普通 `ListModel` 实例化各 Component，运行 `qmltestrunner -input apps/desktop-qt/tests/qml`（需要 Qt 6.12，库路径指向它）。
- 新 QML 文件要加到 `build.rs` 的 `qml_files`；`qml/` 子目录里的文件要 `import Ros2Studio` 才能用到模块里其他目录的类型。
