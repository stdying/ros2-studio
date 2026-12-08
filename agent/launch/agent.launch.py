"""Start ros2studio_agent with a parameter file (default: config/agent.yaml)."""

import os

from ament_index_python.packages import get_package_share_directory
from launch import LaunchDescription
from launch.actions import DeclareLaunchArgument
from launch.substitutions import LaunchConfiguration
from launch_ros.actions import Node


def generate_launch_description():
    default_params = os.path.join(
        get_package_share_directory('ros2studio_agent'), 'config', 'agent.yaml')
    params = LaunchConfiguration('params_file')
    return LaunchDescription([
        DeclareLaunchArgument(
            'params_file', default_value=default_params,
            description='Agent parameter file'),
        Node(
            package='ros2studio_agent',
            executable='agent',
            name='ros2studio_agent',
            parameters=[params],
            output='screen',
        ),
    ])
