# Component（§3.3、§11.1）

可复用、无业务语义的 QML 控件（手写 C++ Component 在 `../../cpp/`）。

- 只依赖自身属性，不访问任何服务或适配层对象；大数据经不透明 ID（如 `frameId`）取数。
- V1 目录：Tree、DataTable、Chart、ImageView、SceneView、MapView、TopicSelector、FieldPathPicker、TimeSlider、ValueForm、StatusBadge、EventTimeline。
- 已有（P3-03 起）：
  - `Tree`（P3-04 改为扁平树）：模型是树的可见行列表，每行有 `depth`、`expandable`、`expanded` 角色；展开或折叠时发出 `toggled(row)`，由模型插入或删除下面的行；叶子行双击或回车发出 `activated(row)`，单击发出 `picked(row)`。`columns` 与 DataTable 相同，第一列按深度缩进并带展开箭头；键盘右键展开、左键折叠。
  - `DataTable`：任意列表模型，`columns` 指定角色、标题、宽度和能否排序，可带 `format: v => 文本`；点表头发出 `sortRequested`，由使用方排序；`dimRole` 为假的行淡显；单击发出 `picked(row)`；`followTail` 为真且停在末尾时，新行自动滚入视野；`rowData(row)` 取可见行的角色。
  - `TopicSelector`：从带 `name`、`typeName`、`sourceId` 角色的模型里选 Topic；输入时发出 `filterEdited`，由使用方过滤；`typeName` 限定类型。
  - `StatusBadge`：按 `status` 着色的圆点加文字。
- 测试：`tests/qml/tst_components.qml` 只用普通 `ListModel` 实例化各 Component，运行 `qmltestrunner -input apps/desktop-qt/tests/qml`（需要 Qt 6.12，库路径指向它）。
- 新 QML 文件要加到 `build.rs` 的 `qml_files`；`qml/` 子目录里的文件要 `import Ros2Studio` 才能用到模块里其他目录的类型。
