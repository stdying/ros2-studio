//! CDR decoding benchmark: `cargo bench -p ros2studio_domain --bench decode`.
//!
//! A plain timing loop (no benchmark framework dependency): each case runs for about one
//! second after a warm-up and prints the mean time per message and the throughput.

#[path = "../tests/support/mod.rs"]
mod support;

use std::hint::black_box;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ros2studio_domain::cdr::decode;
use support::{message_type, Writer};

fn point_cloud(points: usize) -> Bytes {
    let mut w = Writer::new();
    w.header(1, 2, "lidar").u32(1).u32(points as u32);
    w.u32(4);
    for (i, name) in ["x", "y", "z", "intensity"].iter().enumerate() {
        w.string(name).u32(4 * i as u32).u8(7).u32(1);
    }
    let data: Vec<u8> = (0..points * 32).map(|i| i as u8).collect();
    w.u8(0).u32(32).u32(points as u32 * 32).bytes(&data).u8(1);
    w.finish()
}

fn laser_scan(beams: usize) -> Bytes {
    let mut w = Writer::new();
    w.header(1, 2, "laser").f32(-std::f32::consts::PI).f32(std::f32::consts::PI).f32(0.0058).f32(0.0).f32(0.1).f32(0.1).f32(30.0);
    w.u32(beams as u32);
    for i in 0..beams {
        w.f32(i as f32 * 0.01);
    }
    w.u32(beams as u32);
    for _ in 0..beams {
        w.f32(100.0);
    }
    w.finish()
}

fn tf_message(transforms: usize) -> Bytes {
    let mut w = Writer::new();
    w.u32(transforms as u32);
    for i in 0..transforms {
        w.header(1, 2, "base_link").string(&format!("link_{i}"));
        w.f64(0.1).f64(0.2).f64(0.3).f64(0.0).f64(0.0).f64(0.0).f64(1.0);
    }
    w.finish()
}

fn image(width: u32, height: u32) -> Bytes {
    let mut w = Writer::new();
    w.header(1, 2, "camera").u32(height).u32(width).string("rgb8").u8(0).u32(width * 3);
    let data = vec![128u8; (width * height * 3) as usize];
    w.bytes(&data);
    w.finish()
}

fn run(name: &str, type_name: &str, payload: &Bytes) {
    let ty = message_type(type_name);
    decode(&ty, payload).expect("benchmark payload decodes");
    let warm_up = Instant::now();
    while warm_up.elapsed() < Duration::from_millis(200) {
        black_box(decode(&ty, black_box(payload)).ok());
    }
    let mut iterations = 0u64;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        black_box(decode(&ty, black_box(payload)).ok());
        iterations += 1;
    }
    let per = start.elapsed().as_secs_f64() / iterations as f64;
    let mb_per_s = payload.len() as f64 / per / 1e6;
    println!("{name:<34} {:>9} B {:>10.2} µs/msg {:>12.0} msg/s {:>10.0} MB/s", payload.len(), per * 1e6, 1.0 / per, mb_per_s);
}

fn main() {
    // `cargo bench` passes `--bench`; `cargo test --benches` does not and only smoke-runs.
    if !std::env::args().any(|a| a == "--bench") {
        return;
    }
    run("PointCloud2 32768 pts (1 MiB)", "sensor_msgs/PointCloud2", &point_cloud(32_768));
    run("LaserScan 1080 beams", "sensor_msgs/LaserScan", &laser_scan(1080));
    run("TFMessage 1 transform", "tf2_msgs/TFMessage", &tf_message(1));
    run("TFMessage 50 transforms", "tf2_msgs/TFMessage", &tf_message(50));
    run("Image 640x480 rgb8", "sensor_msgs/Image", &image(640, 480));
    run("Image 1920x1080 rgb8", "sensor_msgs/Image", &image(1920, 1080));
}
