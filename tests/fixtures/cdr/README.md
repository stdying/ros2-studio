# cdr

CDR 对照样本（§15.1 Compatibility）：真实 ROS 2 序列化出的消息，供 `crates/domain` 的编解码测试使用（P1-03，`crates/domain/src/cdr/samples.rs`；P1-02 的解码与健壮性测试 `crates/domain/tests/cdr.rs` 也用它们）。

## 目录

```
<distro>/info.json                      生成环境：Distribution、RMW、样本数
<distro>/<包>/<类型>/<用例>.cdr          rclpy.serialization.serialize_message 的输出
<distro>/<包>/<类型>/<用例>.json         把 .cdr 用 rclpy 反序列化后的消息（字段按定义顺序）
```

- JSON：消息为对象，数组为列表，`byte` 为整数，`NaN` / `Infinity` / `-Infinity` 写成字符串。
- 用例名 `default` 表示无参构造的消息，测试同时用它核对 `DecodedMessage::default_of`。
- 类型定义取自 `../msgdefs/<distro>/`，样本用到的类型必须在那里。

## 生成与核对

用例定义在 `agent/tools/cdr_samples.py`。在仓库根目录运行（需要 docker 或 `DOCKER=podman`，以及 apt 的网络）：

```bash
agent/tools/cdr_samples.sh generate          # 重写 tests/fixtures/cdr/jazzy/
agent/tools/cdr_samples.sh check             # 核对仓库样本与该 Distribution 的输出是否一致
agent/tools/cdr_samples.sh generate humble   # 新增 Distribution（还要补 ../msgdefs/humble/）
```

`check` 比较用例集合、字节长度和反序列化后的消息，不比较填充字节（见下）。P2-04 的 agent CI 会定期运行它。

## 样本的两个特点

rmw_fastrtps_cpp 的序列化有两处不确定的字节，测试会跳过：

1. **对齐填充不清零**：填充字节是内存残留。测试用两种填充值各编码一次，找出填充位置，其余字节逐字节比较。
2. **尾部多余字节**：`serialize_message` 返回的长度是 Fast DDS 的预估大小（定长类型向上取整到 4 字节，含字符串的类型可能多出几十字节），超出实际写入部分的字节是未初始化内存。网络上传输的是实际长度。测试只比较编码长度以内的字节。

| 生成日期 | Distribution | RMW | 用例数 |
| --- | --- | --- | --- |
| 2026-12-03 | jazzy（容器 `ros:jazzy-ros-base`，test_msgs 2.0.4） | rmw_fastrtps_cpp | 37 |
