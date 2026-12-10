#!/usr/bin/env python3
"""Load publisher for transport measurements (task P2-04, agent/tools/bench.sh).

    load_pub.py <topic> <rate_hz> <payload_bytes>

Publishes std_msgs/msg/UInt8MultiArray with `payload_bytes` of data at `rate_hz`, reusing one
message, so the publisher's own cost stays small.
"""

import sys

import rclpy
from rclpy.executors import ExternalShutdownException
from rclpy.node import Node
from std_msgs.msg import UInt8MultiArray


def main():
    topic, rate, size = sys.argv[1], float(sys.argv[2]), int(sys.argv[3])
    rclpy.init()
    node = Node('load_pub')
    publisher = node.create_publisher(UInt8MultiArray, topic, 10)
    message = UInt8MultiArray()
    message.data = bytes(size)
    node.create_timer(1.0 / rate, lambda: publisher.publish(message))
    try:
        rclpy.spin(node)
    except (KeyboardInterrupt, ExternalShutdownException):
        pass


if __name__ == '__main__':
    main()
