# Rust + Qt 模板工程：设计与分层

2026-11-23

## 概述

这是一个 Rust + Qt Quick 桌面应用模板，把业务逻辑放在与 UI 无关的纯 Rust 层，Qt 只做一层薄适配，以后换 UI 只需重写适配层和界面。模板从 JsonView v3.4（1GB JSON 查看器）的分层架构提炼而来，去掉了 JSON 专用逻辑，换成一个小示例领域。

| 项目 | 选择 |
| --- | --- |
| 语言 | Rust（主导）+ QML（界面）+ 少量手写 C++（自定义绘制组件） |
| 构建 | cargo workspace + `xtask`（不用 CMake） |
| Qt | 6.12 LTS（xtask 中 `MIN_QT = (6, 12)`） |
| 桥接 | cxx-qt 0.10（Rust QObject）、cxx 1.0（Rust ⇄ 手写 C++） |
| Rust | 1.95+，edition 2021 |
| 平台 | Windows / macOS / Linux，CI 三平台构建和打包 |

**示例领域**：打开一个文本文件（后台加载，带进度和取消），按关键字过滤行（查询变长时增量删除，列表保持滚动位置），用手写 C++ 组件画出行长度分布图。它刚好覆盖了真实项目最常见的几类需求：后台任务、可变列表、跨组件共享数据、自定义绘制。

**新项目第一步**：`cargo xtask rename <名字> [--id 反向域名]`，把占位名 `myapp` / `MyApp` / `dev.myapp.app` 一次改成新项目名。

## 分层总览

工程分四层，依赖只能向下：QML → Qt 适配层 → service → core。core 和 service 是纯 Rust，不依赖任何 UI 框架，所有业务逻辑都能在没有 Qt 的环境里测试。

```text
QML 界面（Main / FilterBar / ItemList / StatusFooter）
   │                          │ 属性绑定 docId
   ▼                          ▼
Qt 适配层（cxx-qt）        手写 C++ 组件（HistogramView）
AppController / ItemModel     │ 只经 cxx 普通函数取数
   │                          │
   │        终端适配层（examples/term_adapter.rs）
   │            │
   ▼            ▼
service（应用逻辑：状态机、后台任务、列表变化计划）
   │
   ▼
core（领域逻辑：Dataset、Registry）  ◄── native.rs 直接查注册表
```

Qt 适配层和终端适配层依赖同一个 service；手写 C++ 组件不直接依赖任何 Rust 对象，只通过 docId 和 cxx 函数取数。

**三条规则**

1. 下层不知道上层：core 不依赖 service，service 不依赖 Qt 或 cxx-qt。
2. 同层组件不互相持有指针：共享数据走注册表，只传编号 `docId`；组件之间的连接只写在 `Main.qml` 里。
3. 适配层只转发，不写业务逻辑。

**判断代码放哪一层**：换一个 UI 框架后还需要它，就放进 service 或 core；其中和“时间”有关的（状态、后台任务、顺序）归 service，纯计算归 core。

| 目录 | 层 | 主要内容 | 依赖 |
| --- | --- | --- | --- |
| `core/` | 领域逻辑 | `dataset.rs`（示例领域）、`registry.rs`（注册表） | 无 |
| `service/` | 应用逻辑 | `task.rs`、`list.rs`、`document.rs`、`items.rs`、`testing.rs`、`examples/term_adapter.rs` | core |
| `app/src/` | Qt 适配层 | `app_controller.rs`、`item_model.rs`、`native.rs`、`main.rs` | service、core、cxx-qt |
| `app/cpp/` | 手写 C++ | `histogramview.*`、`native.*` | Qt Quick、cxx 生成的头文件 |
| `app/qml/` | 界面 | `Main`、`FilterBar`、`ItemList`、`StatusFooter` | 适配层导出的 QML 类型 |
| `xtask/` | 工具 | doctor / test / check / run / dist / rename | 仅标准库 |

## core 层：领域逻辑

core 回答“怎么算”：数据结构和算法，零依赖，不知道 UI、线程调度和程序状态的存在。

**示例：`Dataset`**（`core/src/dataset.rs`）

| 接口 | 作用 |
| --- | --- |
| `Dataset::load(path, &AtomicU64, &AtomicBool)` | 耗时构建：边读边更新已读字节数，定期检查取消标志 |
| `filter(query, opts) -> Vec<u32>` | 全量过滤，返回匹配的行号 |
| `filter_within(candidates, query, opts)` | 在已有结果中继续过滤（增量缩小） |
| `length_histogram(buckets) -> Histogram` | 行长度分布，给 C++ 组件画图 |
| `line(i)`、`len()`、`summary()` | 只读查询 |

**通用部件：`Registry<T>`**（`core/src/registry.rs`）。按编号共享只读数据：`insert(Arc<T>) -> u64`、`get(id) -> Option<Arc<T>>`、`remove(id)`，编号 0 表示“没有”。示例中的全局实例是 `DATASETS`。

**接口形状约定**

- 耗时函数是同步的普通函数，接受 `&AtomicU64`（进度）和 `&AtomicBool`（取消），由 service 放到后台线程调用；core 自己不开线程、不发消息。
- 构建完成后数据只读，用 `Arc` 共享，查询不加锁。
- 错误用 `Result<_, String>` 返回给用户看的文字；不 panic。
- 零依赖是模板默认，不是硬性要求：需要时可以加第三方 crate，但不能加任何 UI 相关的依赖。

换成自己的项目时，把 `dataset.rs` 换成自己的领域模型，保留“后台构建 + 进度/取消 + 只读查询”的形状；`registry.rs` 一般原样保留。

## service 层：应用逻辑

service 回答“什么时候算、算完怎么办、界面该看到什么”：状态机、后台任务调度、列表变化的计划与顺序。它不知道自己被 Qt 还是终端调用，用普通的 `cargo test` 就能测到竞态和协议。

**每个服务都是单线程对象**，住在 UI 线程上，对外只有三种接口：

| 接口 | 方向 | 例子 |
| --- | --- | --- |
| 方法 | 界面 → 服务 | `open(path)`、`close()`、`reload()`、`items::set_filter(...)` |
| 事件（返回值 `Vec<Event>`） | 服务 → 界面，一次性通知 | `DocEvent::DocIdChanged(id)` |
| 状态（`state()`） | 服务 → 界面，随时可读 | `DocState { status, progress, error, file_name, summary, doc_id }` |

后台线程的结果经 `Poster` 投递回 UI 线程，由 `handle(msg)` 处理，它同样返回事件。

**模块**

| 文件 | 类型 | 内容 |
| --- | --- | --- |
| `task.rs` | 通用设施 | `Poster<M>`、`Progress`（进度 / 取消）、`Generation`（代号）、`spawn`（后台任务 + 定时进度） |
| `list.rs` | 通用设施 | `ListChange`、`ListOps` trait、`run`（begin → 修改 → end） |
| `document.rs` | 示例服务 | `DocumentService`：打开 / 关闭 / 重新加载，成功后登记到 `DATASETS`，Drop 时移除 |
| `items.rs` | 示例服务 | `ItemListService`：绑定文档的过滤列表；`plan_filter` 算出删除区间或重置 |
| `testing.rs` | 测试工具（公开） | `channel` / `pump`（模拟消息循环）、`StrictList`（严格检查列表协议）、`temp_file` |
| `examples/term_adapter.rs` | 第二个适配层 | 用终端驱动同一套服务，证明服务不依赖 Qt |

**示例状态机**（`DocumentService`）：`Empty → Loading → Ready / Error`；加载中再次 `open` 或 `close` 会取消旧任务、推进代号，旧结果晚到时被丢弃。

**不放在 service 的东西**：算法实现（→ core）、`QString` / `beginInsertRows` / `qt_thread` 等 UI 类型和调用（→ 适配层）、布局和样式（→ QML）。

## Qt 适配层与手写 C++

适配层每个服务对应一个薄 QObject（cxx-qt 0.10），只做三件事：QML 调用 → 服务方法；服务事件 → Qt 信号；服务状态 → `qproperty`。

| 文件 | Qt 类型 | 对应服务 | 要点 |
| --- | --- | --- | --- |
| `app_controller.rs` | `AppController`（QObject） | `DocumentService` | 控制器样板：`with_service` / `handle` / `apply` 三段 |
| `item_model.rs` | `ItemModel`（继承 `QAbstractListModel`） | `ItemListService` | 列表模型样板：`QtOps` 实现 `ListOps` |
| `native.rs` | cxx 桥接（命名空间 `myapp`） | 直接查注册表 | 导出 `lineHistogram(docId, buckets)`；调用 C++ 的 `registerNativeTypes()` |
| `cpp/histogramview.*` | `HistogramView`（`QQuickItem`） | 无（只认 `docId`） | 场景图绘制：`updatePaintNode` + `QSGRectangleNode` |

**控制器的三段式**（新增服务时照抄）

- `with_service(f)`：第一次使用时创建服务，`Poster` = `qt_thread().queue(|obj| obj.handle(msg))`，对象销毁后投递失败就直接丢弃。
- `handle(msg)`：在 Qt 线程上处理后台消息，再 `apply`。
- `apply(events)`：先处理事件（`set_doc_id` 触发 `docIdChanged`），再同步全部状态，`status` 最后变。

**列表模型**：`QtOps` 把 `ListOps` 的原语翻译成 `beginInsertRows` / `endRemoveRows` / `beginResetModel` / `dataChanged`；`rowCount`、`data`、`roleNames` 用 `#[cxx_override]` 重写。换一个服务时只改服务类型和角色表。

**手写 C++ 组件的约束**

- 只通过 `docId` 属性绑定数据，经 cxx 导出的普通函数向 Rust 取数据（`rust::Vec` 跨语言），不知道任何 Rust QObject。
- 在 `cpp/native.cpp` 里用 `qmlRegisterType` 注册到 `MyApp.Native`，由 `main.rs` 在加载 QML 前调用。
- 生成的头文件路径约定：`<crate 名>/src/<文件名>.cxxqt.h`，如 `myapp_app/src/native.cxxqt.h`。
- 什么时候写 C++：需要直接控制绘制或输入，而 QML 现成控件做不到或太慢时；其它情况用 QML + Rust 模型。

**cxx-qt 0.10 注意事项**

- 可安全调用的 `#[inherit]` 方法（如 `index`）和继承的信号必须放在 `unsafe extern "RustQt"` 块里；`begin*` / `end*` 声明为 `unsafe fn`，可以留在普通块。
- Qt 在 `begin*` 时可能同步回调 `rowCount()` / `data()`，所以调用原语时不能持有对服务的可变借用——这由 `list::run` 的结构保证。
- 0.8 起 `qobject_header` 改名为 `cpp_file(s)`；头文件列在 `cpp_files` 里才会跑 moc。

## QML 界面层

QML 只做展示和组装：后端对象在 `Main.qml` 里创建一次，子组件通过 `required property` 拿到它需要的对象，组件之间的连接全部写在 `Main.qml`。

| 文件 | 职责 | 接收的对象 |
| --- | --- | --- |
| `Main.qml` | 窗口、工具栏、快捷键、文件对话框、拖放打开、命令行参数；按状态切换空 / 加载中 / 出错 / 列表；跟随系统深浅色的配色 | 创建 `AppController`、`ItemModel` |
| `FilterBar.qml` | 过滤输入（停顿 120ms 后调用 `setFilter`）、区分大小写 | `model`、`theme` |
| `ItemList.qml` | `ListView` 显示行号和文本，高亮匹配；模型重置后回到顶部 | `model`、`query`、`theme` |
| `StatusFooter.qml` | 文件名、摘要、“匹配 / 总行数” | `app`、`model`、`theme` |

**docId 的连接方式**

- Rust 对象：`Connections { target: appCtl; function onDocIdChanged() { itemModel.attach(appCtl.docId) } }`。
- 手写 C++ 组件：属性绑定 `HistogramView { docId: appCtl.docId }`，组件在 `setDocId` 里自己重新取数据。

**约定**：状态码与 `service::Status` 一致（0 空、1 加载中、2 就绪、3 出错）；新 QML 文件要加到 `build.rs` 的 `qml_files`，资源路径为 `qrc:/qt/qml/MyApp/qml/…`。

## 关键机制

四个机制把最容易出错的事情集中到 service 和 core 里写一次：后台任务的竞态、列表变化的顺序、跨组件共享数据、界面更新的先后。

### 1. 后台任务与代号（`task.rs`）

- `Poster<M> = Arc<dyn Fn(M) + Send + Sync>`：后台线程把消息投递回服务所在线程。Qt 里是 `qt_thread().queue(...)`，测试里是 `mpsc` 通道。
- `task::spawn(post, every, work, on_progress, on_done)`：在后台运行 `work`，每隔 `every` 投递一次进度，结束后投递一次完成消息；完成消息一定在最后一条进度之后。
- `Progress`：`done` / `total` / `cancel` 三个原子量，直接传给 core 的耗时函数。
- `Generation`：每次发起任务 `bump()`，消息带着发起时的代号，`handle` 时 `is_current` 不成立就丢弃。不需要加锁，也不需要 join 旧线程。

```text
UI 线程                                      后台线程
──────────────────────────────────────       ─────────────────────────────
open(A)：gen.bump() → 代号 1；spawn ───────► 加载 A（core::Dataset::load）
open(B)：取消旧任务；gen.bump() → 代号 2 ──► 加载 B
                                              A 晚到：post(Done{gen:1})
handle(Done{gen:1})：is_current(1)? 否 → 丢弃  ◄──┘
                                              B 完成：post(Done{gen:2})
handle(Done{gen:2})：is_current(2)? 是 → 更新状态，返回事件 ◄──┘
```

所有状态只在 UI 线程上修改；后台线程只投递带代号的消息，打开 A 后立刻打开 B 时，A 的迟到结果走“否”分支。

### 2. 列表变化协议（`list.rs`）

Qt 的模型要求：**开始通知（区间按修改前计算）→ 修改数据 → 结束通知**，而且开始通知时视图可能同步回读数据。

```rust
pub trait ListOps<S> {
    fn service(&self) -> &S;                         // 只读
    fn mutate(&mut self, f: &mut dyn FnMut(&mut S)); // 唯一的修改入口
    fn begin_insert(&mut self, first: u64, last: u64); fn end_insert(&mut self);
    fn begin_remove(&mut self, first: u64, last: u64); fn end_remove(&mut self);
    fn begin_reset(&mut self); fn end_reset(&mut self);
    fn changed(&mut self, first: u64, last: u64);
}
pub fn run<S>(ops: &mut impl ListOps<S>, change: ListChange, apply: impl FnMut(&mut S));
```

服务先“计划”（只读，如 `plan_filter` 算出要删除的区间），再把修改动作作为闭包交给 `run`。调用原语时没有任何对服务的借用，重入安全。过滤示例的规则：查询变长且选项不变 → 从后往前删除若干段；删除段超过 `MAX_REMOVE_RUNS = 64` 或其它情况 → Reset。

### 3. 注册表与 docId（`registry.rs`）

加载完成的数据登记进 `DATASETS`，得到编号；其它组件只拿编号，自己取 `Arc<Dataset>`。文档关闭时先移除登记；仍在使用的组件持有自己的 `Arc`，不会悬空。所以 C++ 组件不需要知道任何 Rust QObject，跨语言接口只有普通函数。

### 4. 先事件，后状态

适配层每次调用服务后，先处理返回的事件（`docIdChanged` → 各组件同步 attach 新文档），最后才把 `status` 设为就绪。这样视图切换到列表时，模型已经有数据，不会先闪一下空列表。

## 构建与工具

只用 cargo：`app/build.rs` 通过 cxx-qt-build 0.10 处理 Qt 部分，`xtask` 用标准库实现开发和打包命令，用哪个 Qt 由环境变量 `QMAKE` 决定。

**`app/build.rs` 做的事**

1. 通过 `qmake` 找到 Qt。
2. 处理桥接文件：`.files(["src/app_controller.rs", "src/item_model.rs", "src/native.rs"])`。
3. `cpp_files`：头文件交给 moc，`.cpp` 直接编译。
4. 把 QML 打包成模块 `MyApp`（`QmlModule::new("MyApp").qml_files([...])`）。

**xtask 命令**

| 命令 | 作用 | 需要 Qt |
| --- | --- | --- |
| `cargo xtask doctor` | 检查 Rust、Qt 版本（≥ 6.12）、C++ 编译器、打包工具 | 否 |
| `cargo xtask test` | core + service + xtask 测试（release） | 否 |
| `cargo xtask check` | `rustfmt --check` + `clippy -D warnings`（不含 app） | 否 |
| `cargo xtask run [文件]` | 构建 release 并运行，自动设置 Qt 库路径 | 是 |
| `cargo xtask dist [--dmg]` | 部署 Qt 运行库并打包：Windows zip（windeployqt）、macOS zip / dmg（macdeployqt + 签名）、Linux AppImage（linuxdeploy）或 tar.gz | 是 |
| `cargo xtask rename <名字> [--id] [--dry-run]` | 把占位名改成新项目名 | 否 |

**rename 的规则**

- 替换顺序先长后短：`dev.myapp.app` → bundle id，`MyApp` → 大驼峰（QML 模块名、显示名），`myapp` → 小写下划线（crate 前缀、可执行文件名、C++ 命名空间）；文件名里的 `myapp` 也会改。
- 跳过 `target`、`dist`、`.git`；Markdown 里 `<!-- rename:skip -->` 与 `<!-- /rename:skip -->` 之间的内容不改。
- 只能执行一次：占位名在 xtask 里用 `concat!` 拼接，改名后再执行会因为找不到占位名而拒绝。
- 名字校验：小写字母开头，只含小写字母、数字和单个下划线，不能是 Rust / C++ 关键字或 `core`、`std`。

**CI**（`.github/workflows/ci.yml`）：`logic` 任务在三个平台跑 `check`、`test` 和终端适配层，不装 Qt；`app` 任务用 install-qt-action 安装 Qt 6.12，执行 `doctor` 和 `dist`，上传安装包。

## 扩展指南

新功能从下往上加：先写 core 和 service 并测试通过，最后才接 Qt。

| 要加的东西 | 步骤 |
| --- | --- |
| 领域逻辑 | `core/` 新模块 + 单元测试；耗时函数接受 `&AtomicU64` / `&AtomicBool` |
| 服务 | `service/src/xxx.rs`：方法 / 事件 / 状态；后台任务用 `task::spawn` + `Generation`；测试用 `testing::{channel, pump}` |
| 列表 | 服务里写 `plan_*`（只读），用 `list::run` 执行；测试用 `testing::StrictList` |
| QObject | `app/src/xxx.rs`（照抄 `app_controller.rs` 或 `item_model.rs`）+ `build.rs` 的 `.files([...])` + `main.rs` 的 `mod xxx;` |
| QML 文件 | `app/qml/Xxx.qml` + `build.rs` 的 `.qml_files([...])`；在 `Main.qml` 里组装 |
| 手写 C++ 组件 | `cpp/xxx.h/.cpp`（属性里有 `docId`）→ `native.rs` 声明 `extern "Rust"` 取数函数 → `cpp/native.cpp` 注册 → `build.rs` 的 `cpp_files` 和 rerun 列表 |

**从示例到自己的项目**

1. `cargo xtask rename <名字>`，然后 `cargo xtask test`。
2. 用自己的领域模型替换 `core/src/dataset.rs`。
3. 改写或新增 service 里的服务，先写测试。
4. 为每个服务写一个薄 QObject。
5. 改 QML；删掉 README 里标记为 rename:skip 的模板说明。

## 换 UI 与集成其它语言

换 UI 时 core 和 service 原样保留，只为每个服务重写适配层，再重写界面；`service/examples/term_adapter.rs` 就是第二个适配层的实例。

| 需要的东西 | Qt（本工程） | Slint | GPUI | 终端（examples） |
| --- | --- | --- | --- | --- |
| `Poster` | `qt_thread().queue` | `slint::invoke_from_event_loop` | `cx.spawn` + channel | `mpsc::Sender` |
| `ListOps` | `QAbstractListModel` begin/end | 自定义 `Model` + `ModelNotify` | `uniform_list` 重新渲染 | 打印 |
| 状态 → 界面 | `qproperty` setter | 全局属性 `set_xxx` | `cx.notify()` | 打印 |

手写 C++ 组件是 Qt 专属的，换 UI 时用新框架的自定义绘制重写；它们取数用的 `native.rs` 里的 Rust 函数可以保留。

**集成 Zig 等其它语言**：只放在 core 内部，编译成静态库，经 C 接口调用，对外仍是安全的 Rust API。

| 位置 | 可行性 | 原因 |
| --- | --- | --- |
| core 内部热点算法 | 可行 | Zig `export fn` 对 Rust `extern "C"`，切片拆成指针 + 长度 |
| service | 没必要 | 状态机和协议靠 Rust 类型系统与测试，换语言没有收益 |
| Qt 适配层 / C++ 组件 | 做不到 | Zig 不能直接调用 C++，Qt 没有 C 接口 |
| `zig cc` 作为交叉编译器 | 有限 | 适合纯 Rust / C；`zig c++` 的 libc++ 与 Qt 二进制的 C++ ABI 不兼容 |

成本：Zig 尚未 1.0，版本间有破坏性改动，需要锁定版本；core 不再零依赖，建议放在 `zig` feature 后面，默认用 Rust 实现，并写 Rust / Zig 结果一致的对照测试。只在有现成 Zig 代码、团队更熟 Zig 或 `comptime` 明显简化实现时才值得。

## 验证状态与已知问题

core、service、xtask 已完整验证；Qt 部分在没有 Qt 的环境中生成，第一次真实编译已发现并修复一处 cxx-qt 声明错误。

| 部分 | 验证方式 | 结果 |
| --- | --- | --- |
| core / service / xtask | 单元测试 + `clippy -D warnings` + rustfmt | 19 个测试通过 |
| service 跨 UI | 终端适配层在 20 万行文件上端到端运行 | 通过 |
| `cargo xtask rename` | 在副本上改名后重新编译、测试 | 通过；再次执行被拒绝 |
| Qt 适配层 Rust 代码 | 用模拟的 cxx-qt 生成接口做类型检查和运行测试 | 通过；确认 begin 时回读到的是修改前行数 |
| cxx-qt 宏、C++、QML | 用户环境首次编译 | 发现 `index` 未放在 `unsafe extern "RustQt"` 块，已修复（同时修复 JsonView v3–v3.4）；其它部分待继续编译确认 |

**已知事项**

- 未附带 `Cargo.lock`：第一次构建生成，应用项目应提交它。
- 要求 Rust 1.95+（项目 MSRV；`is_multiple_of` 本身需要 1.87+）。
- 迁移到 edition 2024 时，`main.rs` 里的 `std::env::set_var` 需要包一层 `unsafe`。
- 改名后显示名称默认是大驼峰形式；需要空格或中文名时，改 xtask 的 `APP_NAME`、`.desktop` 文件和 `Main.qml` 的 `title`。
