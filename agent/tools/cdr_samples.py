#!/usr/bin/env python3
"""CDR compatibility samples: messages as a ROS 2 Distribution serializes them.

Writes ``<out>/<package>/<Type>/<case>.cdr`` (the serialized message, as
``rclpy.serialization.serialize_message`` returns it) and ``<case>.json`` (the message
read back from those bytes), plus ``<out>/info.json`` (Distribution and RMW). The Rust
tests (``crates/domain/src/cdr/samples.rs``) decode every ``.cdr``, compare it with its
``.json`` and encode it back.

Run in a sourced ROS 2 environment with ``test_msgs`` installed; ``cdr_samples.sh`` does
that in the official container:

    python3 agent/tools/cdr_samples.py generate tests/fixtures/cdr/jazzy
    python3 agent/tools/cdr_samples.py check tests/fixtures/cdr/jazzy

``check`` verifies that the committed samples are still what this Distribution produces:
the same set of cases, the same lengths, and the same message when deserialized (padding
bytes are not compared: rmw_fastrtps_cpp leaves them uninitialized).
"""

import argparse
import array
import json
import math
import os
from pathlib import Path
import sys

from rclpy.serialization import deserialize_message, serialize_message
from rclpy.utilities import get_rmw_implementation_identifier
from rosidl_runtime_py.utilities import get_message

CASES = []


def case(type_name, name='default'):
    """Register a function building the message of a case."""
    def register(build):
        CASES.append((type_name, name, build))
        return build
    return register


def new(type_name, **fields):
    message = get_message(type_name)()
    for key, value in fields.items():
        setattr(message, key, value)
    return message


def header(sec, nanosec, frame_id):
    stamp = new('builtin_interfaces/msg/Time', sec=sec, nanosec=nanosec)
    return new('std_msgs/msg/Header', stamp=stamp, frame_id=frame_id)


# --- Common messages (the cases of the P1-02 decoder tests). ---

case('std_msgs/msg/Empty')(lambda: new('std_msgs/msg/Empty'))
case('std_msgs/msg/String', 'hi')(lambda: new('std_msgs/msg/String', data='hi'))
case('std_msgs/msg/Char', '200')(lambda: new('std_msgs/msg/Char', data=200))
case('std_msgs/msg/Byte', '7')(lambda: new('std_msgs/msg/Byte', data=b'\x07'))
case('std_msgs/msg/Int8MultiArray', 'values')(
    lambda: new('std_msgs/msg/Int8MultiArray', data=[-1, 2, -128]))
case('std_msgs/msg/Int16MultiArray', 'values')(
    lambda: new('std_msgs/msg/Int16MultiArray', data=[-1, 2]))


@case('rcl_interfaces/msg/ParameterValue', 'all_types')
def _():
    return new('rcl_interfaces/msg/ParameterValue', type=9, bool_value=True, integer_value=-5,
               double_value=1.5, string_value='héllo',
               byte_array_value=[b'\x01', b'\x02', b'\x03'], bool_array_value=[True, False],
               integer_array_value=[1, -2], double_array_value=[0.5],
               string_array_value=['a', 'bc'])


@case('rcl_interfaces/msg/ParameterDescriptor', 'integer_range')
def _():
    integer_range = new('rcl_interfaces/msg/IntegerRange', from_value=1, to_value=10, step=1)
    return new('rcl_interfaces/msg/ParameterDescriptor', name='p', type=2, description='d',
               integer_range=[integer_range], read_only=True)


@case('sensor_msgs/msg/CameraInfo', 'plumb_bob')
def _():
    roi = new('sensor_msgs/msg/RegionOfInterest', x_offset=3, y_offset=4, height=5, width=6,
              do_rectify=True)
    return new('sensor_msgs/msg/CameraInfo', header=header(1, 2, 'cam'), height=480, width=640,
               distortion_model='plumb_bob', d=[0.1, 0.2, 0.3, 0.4, 0.5],
               k=[float(i) for i in range(9)], r=[1.0] * 9, p=[float(i) for i in range(12)],
               binning_x=1, binning_y=2, roi=roi)


@case('sensor_msgs/msg/LaserScan', '100_beams')
def _():
    return new('sensor_msgs/msg/LaserScan', header=header(1700000000, 123456789, 'laser'),
               angle_min=-1.5, angle_max=1.5, angle_increment=0.03, time_increment=0.0,
               scan_time=0.1, range_min=0.1, range_max=30.0,
               ranges=[i * 0.25 for i in range(100)], intensities=[1.0, 2.0, 3.0])


@case('sensor_msgs/msg/PointCloud2', 'xy')
def _():
    fields = [new('sensor_msgs/msg/PointField', name=name, offset=4 * i, datatype=7, count=1)
              for i, name in enumerate(['x', 'y'])]
    return new('sensor_msgs/msg/PointCloud2', header=header(5, 6, 'lidar'), height=1, width=2,
               fields=fields, is_bigendian=False, point_step=8, row_step=16,
               data=bytes(range(16)), is_dense=True)


@case('sensor_msgs/msg/Image', 'rgb8')
def _():
    return new('sensor_msgs/msg/Image', header=header(1, 2, 'camera'), height=6, width=8,
               encoding='rgb8', is_bigendian=0, step=24, data=bytes(range(144)))


@case('tf2_msgs/msg/TFMessage', 'two_transforms')
def _():
    def transform(sec, nanosec, parent, child, translation, rotation):
        value = new('geometry_msgs/msg/Transform',
                    translation=new('geometry_msgs/msg/Vector3', **translation),
                    rotation=new('geometry_msgs/msg/Quaternion', **rotation))
        return new('geometry_msgs/msg/TransformStamped', header=header(sec, nanosec, parent),
                   child_frame_id=child, transform=value)
    return new('tf2_msgs/msg/TFMessage', transforms=[
        transform(10, 20, 'map', 'odom', {'x': 1.0}, {}),
        transform(11, 21, 'odom', 'base_link', {'y': -2.5}, {'z': 0.5}),
    ])


case('geometry_msgs/msg/PoseWithCovariance', 'covariance')(
    lambda: new('geometry_msgs/msg/PoseWithCovariance',
                covariance=[float(i) for i in range(36)]))


@case('diagnostic_msgs/msg/DiagnosticArray', 'one_status')
def _():
    values = [new('diagnostic_msgs/msg/KeyValue', key='temp', value='90')]
    status = new('diagnostic_msgs/msg/DiagnosticStatus', level=b'\x02', name='motor',
                 message='hot', hardware_id='m1', values=values)
    return new('diagnostic_msgs/msg/DiagnosticArray', header=header(3, 4, ''), status=[status])


# --- test_msgs: every primitive, array kind, default and wstring. ---

for _name in ['Arrays', 'BasicTypes', 'BoundedPlainSequences', 'BoundedSequences', 'Builtins',
              'Constants', 'Defaults', 'Empty', 'MultiNested', 'Nested', 'Strings',
              'UnboundedSequences', 'WStrings']:
    case(f'test_msgs/msg/{_name}')(lambda _name=_name: new(f'test_msgs/msg/{_name}'))


@case('test_msgs/msg/BasicTypes', 'max')
def _():
    return new('test_msgs/msg/BasicTypes', bool_value=True, byte_value=b'\xff', char_value=255,
               float32_value=3.4028234663852886e38, float64_value=sys.float_info.max,
               int8_value=127, uint8_value=255, int16_value=32767, uint16_value=65535,
               int32_value=2**31 - 1, uint32_value=2**32 - 1, int64_value=2**63 - 1,
               uint64_value=2**64 - 1)


@case('test_msgs/msg/BasicTypes', 'min')
def _():
    return new('test_msgs/msg/BasicTypes', float32_value=-1.401298464324817e-45,
               float64_value=-5e-324, int8_value=-128, int16_value=-32768, int32_value=-2**31,
               int64_value=-2**63)


@case('test_msgs/msg/BasicTypes', 'special_floats')
def _():
    return new('test_msgs/msg/BasicTypes', float32_value=math.nan, float64_value=-math.inf)


@case('test_msgs/msg/Arrays', 'values')
def _():
    basic = [new('test_msgs/msg/BasicTypes', int8_value=i) for i in range(3)]
    return new('test_msgs/msg/Arrays', int16_values=[-1, 0, 1], string_values=['a', '', 'ü'],
               basic_types_values=basic, alignment_check=7)


@case('test_msgs/msg/UnboundedSequences', 'values')
def _():
    # 65 float32 values cross the decoder's slicing threshold.
    return new('test_msgs/msg/UnboundedSequences', bool_values=[True, False, True],
               byte_values=[b'\x01', b'\xfe'], char_values=[97], float32_values=[0.5] * 65,
               float64_values=[1.5, -2.25], int8_values=[-128, 127], uint16_values=[1, 2, 3],
               int64_values=[-1], uint64_values=[2**64 - 1], string_values=['x', 'yz'],
               basic_types_values=[new('test_msgs/msg/BasicTypes', int8_value=-1)],
               alignment_check=9)


@case('test_msgs/msg/BoundedSequences', 'values')
def _():
    return new('test_msgs/msg/BoundedSequences', bool_values=[True], int32_values=[1, 2, 3],
               string_values=['bounded'], alignment_check=3)


@case('test_msgs/msg/Strings', 'values')
def _():
    return new('test_msgs/msg/Strings', string_value='tab\t"quote" ü',
               bounded_string_value='x' * 22)


@case('test_msgs/msg/WStrings', 'unicode')
def _():
    return new('test_msgs/msg/WStrings', wstring_value='hé😀', array_of_wstrings=['a', '中', '😀'],
               bounded_sequence_of_wstrings=['x'], unbounded_sequence_of_wstrings=['', 'yz'])


@case('test_msgs/msg/Builtins', 'values')
def _():
    duration = new('builtin_interfaces/msg/Duration', sec=-1, nanosec=5)
    time = new('builtin_interfaces/msg/Time', sec=7, nanosec=999999999)
    return new('test_msgs/msg/Builtins', duration_value=duration, time_value=time)


# --- Output. ---

def to_json(value):
    """Convert a message to plain JSON: objects in field order, numbers, strings, lists."""
    if hasattr(value, 'get_fields_and_field_types'):
        return {name: to_json(getattr(value, name)) for name in value.get_fields_and_field_types()}
    if isinstance(value, bytes):  # `byte` (one byte) or `byte[]`
        return value[0] if len(value) == 1 else list(value)
    if isinstance(value, float):
        if math.isnan(value):
            return 'NaN'
        if math.isinf(value):
            return 'Infinity' if value > 0 else '-Infinity'
        return value
    if isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, array.array) or hasattr(value, 'tolist'):  # sequences, numpy arrays
        return [to_json(v) for v in value.tolist()]
    if isinstance(value, (list, tuple)):
        return [to_json(v) for v in value]
    raise TypeError(f'cannot convert {type(value)}')


def path_of(out, type_name, name):
    package, _, type_ = type_name.split('/')
    return Path(out) / package / type_ / name


def generate(out):
    for type_name, name, build in CASES:
        data = serialize_message(build())
        path = path_of(out, type_name, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.with_suffix('.cdr').write_bytes(data)
        read_back = deserialize_message(data, get_message(type_name))
        text = json.dumps(to_json(read_back), indent=1, ensure_ascii=False)
        path.with_suffix('.json').write_text(text + '\n')
    info = {'distro': os.environ.get('ROS_DISTRO'), 'rmw': get_rmw_implementation_identifier(),
            'cases': len(CASES)}
    (Path(out) / 'info.json').write_text(json.dumps(info, indent=1) + '\n')
    print(f'{len(CASES)} samples written to {out}')


def check(out):
    errors = []
    expected = set()
    for type_name, name, build in CASES:
        path = path_of(out, type_name, name).with_suffix('.cdr')
        expected.add(path)
        if not path.exists():
            errors.append(f'{path}: missing')
            continue
        committed = path.read_bytes()
        fresh = serialize_message(build())
        message_type = get_message(type_name)
        if len(committed) != len(fresh):
            errors.append(f'{path}: {len(committed)} bytes, this Distribution writes {len(fresh)}')
        elif (to_json(deserialize_message(committed, message_type))
              != to_json(deserialize_message(fresh, message_type))):
            errors.append(f'{path}: decodes to another message')
    for path in Path(out).glob('*/*/*.cdr'):
        if path not in expected:
            errors.append(f'{path}: no such case')
    for error in errors:
        print(error, file=sys.stderr)
    print(f'{len(CASES)} cases, {len(errors)} problems')
    return not errors


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    parser.add_argument('mode', choices=['generate', 'check'])
    parser.add_argument('out', help='tests/fixtures/cdr/<distro>')
    args = parser.parse_args()
    if args.mode == 'generate':
        generate(args.out)
    elif not check(args.out):
        sys.exit(1)


if __name__ == '__main__':
    main()
