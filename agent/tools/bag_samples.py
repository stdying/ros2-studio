#!/usr/bin/env python3
"""Recording samples: rosbag2 bags (MCAP and sqlite3 storage) written by a ROS 2 Distribution.

Writes one bag per case to ``<out>/<case>/`` with the official writer
(``rosbag2_py.SequentialWriter``, what ``ros2 bag record`` uses), and next to it
``<out>/<case>.json``: what the official tools read back from it, i.e. the bag's
information (``rosbag2_py.Info``, what ``ros2 bag info`` prints) and every message
(``rosbag2_py.SequentialReader``, in the order it yields them, deserialized with rclpy).
``<out>/info.json`` records the Distribution. The Rust tests (``tests/compatibility``)
open every bag and compare.

Run in a sourced ROS 2 environment; ``bag_samples.sh`` does that in the official
container:

    python3 agent/tools/bag_samples.py generate tests/fixtures/bags/jazzy
    python3 agent/tools/bag_samples.py check tests/fixtures/bags/jazzy

``check`` verifies that the official reader still reads the committed bags as recorded
in the ``.json`` files (bags are not rewritten: the writer stamps file names and
library versions into them).
"""

import argparse
import datetime
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

from rclpy.serialization import deserialize_message, serialize_message
import rosbag2_py
from rosidl_runtime_py.utilities import get_message

sys.dont_write_bytecode = True  # agent/tools/__pycache__ is not to change
sys.path.insert(0, str(Path(__file__).parent))
from cdr_samples import header, new, to_json  # noqa: E402

# 2023-11-14T22:13:20Z: a fixed start, so that the bags are the same on every run.
START_NS = 1_700_000_000_000_000_000
MS = 1_000_000

TOPICS = [
    ('/chatter', 'std_msgs/msg/String'),
    ('/image', 'sensor_msgs/msg/Image'),
    ('/tf', 'tf2_msgs/msg/TFMessage'),
    # Declared, never written: a topic without messages.
    ('/silent', 'std_msgs/msg/Empty'),
]


def image(i):
    width, height = 16, 8
    data = bytes((x * 7 + i * 13) % 256 for x in range(width * height * 3))
    return new('sensor_msgs/msg/Image', header=header(1_700_000_000 + i, 5, 'camera'),
               height=height, width=width, encoding='rgb8', is_bigendian=0, step=width * 3,
               data=data)


def tf(i):
    def transform(child, x):
        t = new('geometry_msgs/msg/TransformStamped', header=header(1_700_000_000, i * 100, 'map'),
                child_frame_id=child)
        t.transform.translation.x = x
        t.transform.rotation.w = 1.0
        return t
    return new('tf2_msgs/msg/TFMessage',
               transforms=[transform('odom', 0.5 * i), transform('base_link', -1.25)])


def messages():
    """(topic, log time, message) in the order they are written. One /chatter message
    is written late (after later messages), so readers must sort by log time."""
    out = []
    for i in range(25):
        t = START_NS + i * 100 * MS
        out.append(('/chatter', t, new('std_msgs/msg/String', data=f'hello {i} ✓')))
        if i % 5 == 0:
            out.append(('/image', t + 10 * MS, image(i)))
        if i % 2 == 0:
            out.append(('/tf', t + 20 * MS, tf(i)))
    out.append(('/chatter', START_NS + 1250 * MS, new('std_msgs/msg/String', data='late')))
    return out



# case -> (storage id, writer options, MCAP storage options or None, compression or None)
CASES = {
    # rosbag2's default MCAP writer settings, split by duration into several files.
    'mcap': ('mcap', {'max_bagfile_duration': 1}, None, None),
    'mcap_lz4': ('mcap', {}, dict(compression='Lz4', chunkSize=4096), None),
    'mcap_uncompressed': ('mcap', {}, dict(compression='None', chunkSize=4096), None),
    # Messages outside chunks: the summary has no chunk index.
    'mcap_unchunked': ('mcap', {}, dict(noChunking=True), None),
    # No summary at all: what a recording that did not finish leaves (readers must scan).
    'mcap_no_summary': ('mcap', {}, dict(noSummary=True, compression='Zstd', chunkSize=4096), None),
    'sqlite3': ('sqlite3', {}, None, None),
    'sqlite3_zstd_message': ('sqlite3', {}, None, ('zstd', rosbag2_py.CompressionMode.MESSAGE)),
    'mcap_zstd_message': ('mcap', {}, dict(compression='None'), ('zstd', rosbag2_py.CompressionMode.MESSAGE)),
    # Whole files compressed: not supported by the Studio (opening reports it).
    'mcap_zstd_file': ('mcap', {}, None, ('zstd', rosbag2_py.CompressionMode.FILE)),
}


def write_bag(path, storage_id, options, mcap_options, compression, scratch):
    config_uri = ''
    if mcap_options:
        config = Path(scratch) / f'{path.name}.yaml'
        config.write_text(''.join(f'{k}: {json.dumps(v)}\n' for k, v in mcap_options.items()))
        config_uri = str(config)
    storage = rosbag2_py.StorageOptions(uri=str(path), storage_id=storage_id,
                                        storage_config_uri=config_uri, **options)
    converter = rosbag2_py.ConverterOptions('cdr', 'cdr')
    if compression:
        writer = rosbag2_py.SequentialCompressionWriter(
            rosbag2_py.CompressionOptions(compression_format=compression[0],
                                          compression_mode=compression[1]))
    else:
        writer = rosbag2_py.SequentialWriter()
    writer.open(storage, converter)
    for i, (name, type_name) in enumerate(TOPICS):
        writer.create_topic(rosbag2_py.TopicMetadata(i, name, type_name, 'cdr'))
    for topic, t, message in messages():
        writer.write(topic, serialize_message(message), t)
    del writer  # closes the bag and writes metadata.yaml


def ns(value):
    """Nanoseconds of a rosbag2_py time or duration. File entries come as datetime /
    timedelta, which hold microseconds only."""
    if hasattr(value, 'nanoseconds'):
        return value.nanoseconds
    if isinstance(value, datetime.datetime):
        # pybind11 gives naive local times.
        epoch = datetime.datetime.fromtimestamp(0, value.tzinfo)
        value = value - epoch
    return ((value.days * 86400 + value.seconds) * 1_000_000 + value.microseconds) * 1000


def read_bag(path, storage_id, compressed):
    """What the official tools see in the bag."""
    # Reading a bag of compressed files decompresses them next to it: read a copy.
    with tempfile.TemporaryDirectory() as scratch:
        copy = Path(scratch) / path.name
        shutil.copytree(path, copy)
        return read_copy(copy, storage_id, compressed)


def read_copy(path, storage_id, compressed):
    meta = rosbag2_py.Info().read_metadata(str(path), storage_id)
    info = {
        'storage_identifier': meta.storage_identifier,
        'compression_format': meta.compression_format,
        'compression_mode': meta.compression_mode,
        'message_count': meta.message_count,
        'starting_time_ns': ns(meta.starting_time),
        'duration_ns': ns(meta.duration),
        'topics': sorted(({'name': t.topic_metadata.name, 'type': t.topic_metadata.type,
                           'serialization_format': t.topic_metadata.serialization_format,
                           'message_count': t.message_count}
                          for t in meta.topics_with_message_count), key=lambda t: t['name']),
        'files': [{'path': f.path, 'message_count': f.message_count,
                   'starting_time_us': ns(f.starting_time) // 1000,
                   'duration_us': ns(f.duration) // 1000} for f in meta.files],
    }
    reader = rosbag2_py.SequentialCompressionReader() if compressed else rosbag2_py.SequentialReader()
    reader.open(rosbag2_py.StorageOptions(uri=str(path), storage_id=storage_id),
                rosbag2_py.ConverterOptions('cdr', 'cdr'))
    types = {t.name: t.type for t in reader.get_all_topics_and_types()}
    out = []
    while reader.has_next():
        topic, data, t = reader.read_next()
        value = deserialize_message(data, get_message(types[topic]))
        out.append({'topic': topic, 'log_time_ns': t, 'value': to_json(value)})
    return {'info': info, 'messages': out}


def expected_of(case):
    storage_id, _, _, compression = CASES[case]
    return storage_id, compression is not None


def generate(out):
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as scratch:
        for case, (storage_id, options, mcap_options, compression) in CASES.items():
            path = out / case
            shutil.rmtree(path, ignore_errors=True)
            write_bag(path, storage_id, options, mcap_options, compression, scratch)
            text = json.dumps(read_bag(path, *expected_of(case)), indent=1, ensure_ascii=False)
            (out / f'{case}.json').write_text(text + '\n')
    info = {'distro': os.environ.get('ROS_DISTRO'), 'cases': len(CASES),
            'messages_per_bag': len(messages())}
    (out / 'info.json').write_text(json.dumps(info, indent=1) + '\n')
    print(f'{len(CASES)} bags written to {out}')


def check(out):
    errors = []
    for case in CASES:
        path = Path(out) / case
        expected = json.loads((Path(out) / f'{case}.json').read_text())
        if read_bag(path, *expected_of(case)) != expected:
            errors.append(f'{path}: the official reader reads something else')
    for error in errors:
        print(error, file=sys.stderr)
    print(f'{len(CASES)} bags, {len(errors)} problems')
    return not errors


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('mode', choices=['generate', 'check'])
    parser.add_argument('out', help='tests/fixtures/bags/<distro>')
    args = parser.parse_args()
    if args.mode == 'generate':
        generate(args.out)
    elif not check(args.out):
        sys.exit(1)


if __name__ == '__main__':
    main()
