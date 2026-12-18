# bags

录制样本（§15.1 Compatibility，P4-01）：ROS 2 官方 rosbag2 写出的 bag，供 `tests/compatibility`（`source-rosbag2` + `source-mcap`）与 `crates/source-rosbag2` 的测试使用。

## 目录

```
<distro>/info.json         生成环境：Distribution、用例数、每个 bag 的消息数
<distro>/<用例>/            rosbag2 写出的 bag 目录（metadata.yaml + 存储文件），原样提交
<distro>/<用例>.json        官方工具读到的内容：info（`ros2 bag info` 的字段）与 messages（每条消息）
```

- `info`：`rosbag2_py.Info().read_metadata`（即 `ros2 bag info`）给出的存储、压缩、消息总数、起始时间、时长、各 Topic 的类型与条数、文件列表。文件条目里的时间只有微秒精度（pybind 转成 datetime），Jazzy 写的每文件消息数是实际的两倍（rosbag2 的问题），测试不用这两项。
- `messages`：`rosbag2_py.SequentialReader` 依次读出的消息（`topic`、`log_time_ns`、`value`），`value` 用 rclpy 反序列化后转成 JSON，格式与 `../cdr` 相同。
- 消息内容固定（起始时间 2023-11-14T22:13:20Z），每个 bag 44 条：`/chatter`（`std_msgs/String`，含非 ASCII 字符）、`/image`（`sensor_msgs/Image`）、`/tf`（`tf2_msgs/TFMessage`），以及一个没有消息、记录器也找不到定义的 `/silent`（`std_msgs/Empty`）。有一条 `/chatter` 消息晚写入（时间早于它之前写入的消息），用来检验按 log 时间排序。

| 用例 | 存储 | 说明 |
| --- | --- | --- |
| `mcap` | MCAP | rosbag2 默认设置（不压缩的 chunk），按 1 s 分割成 3 个文件；晚写入的消息在第 3 个文件里，时间落在第 2 个文件的范围内 |
| `mcap_lz4` | MCAP | chunk 用 lz4 压缩，chunk 4 KiB |
| `mcap_uncompressed` | MCAP | chunk 不压缩，4 KiB |
| `mcap_unchunked` | MCAP | 不分 chunk：消息在顶层，summary 没有 chunk 索引 |
| `mcap_no_summary` | MCAP | 没有 summary（相当于没写完的录制），chunk 用 zstd |
| `mcap_zstd_message` | MCAP | rosbag2 逐条消息压缩（zstd，MESSAGE 模式） |
| `mcap_zstd_file` | MCAP | 整个文件压缩（FILE 模式）：Studio 不支持，打开时报 `UNIMPLEMENTED` |
| `sqlite3` | sqlite3 | 默认设置（Jazzy 的库里有 `message_definitions` 表） |
| `sqlite3_zstd_message` | sqlite3 | 逐条消息压缩（zstd） |

## 生成与核对

用例定义在 `agent/tools/bag_samples.py`。在仓库根目录运行（需要 docker 或 `DOCKER=podman`；`ros:<distro>-ros-base` 镜像自带 MCAP 存储与 zstd 压缩插件）：

```bash
agent/tools/bag_samples.sh generate          # 重写 tests/fixtures/bags/jazzy/
agent/tools/bag_samples.sh check             # 官方读取器读这些 bag 是否仍与 .json 一致
```

`check` 不重写 bag（写入器会把库版本写进文件），只核对官方读取器的结果。agent CI 运行它。

| 生成日期 | Distribution | rosbag2 | 用例数 |
| --- | --- | --- | --- |
| 2026-12-18 | jazzy（容器 `ros:jazzy-ros-base`） | 0.26.11 | 9 |
