//! Transport measurement (task P2-04, spec §16.1 "传输与带宽"): subscribes to one topic of an
//! Agent for a while and reports message rate, throughput and latency; optionally measures
//! `GetGraph` round trips meanwhile (several streams on one HTTP/2 connection).
//!
//! ```text
//! cargo run --release -p ros2studio_agent_client --example link_bench -- \
//!     http://127.0.0.1:50151 /bench [--seconds 10] [--graph] [--type pkg/msg/Type]
//! ```
//!
//! Latency is the client's wall clock at arrival minus the publisher's source timestamp
//! (`publish_time_ns`) and minus the Agent's receive time; meaningful when both run on one
//! host (one clock), as in `agent/tools/bench.sh`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ros2studio_agent_client::AgentLink;
use ros2studio_application::clock::{Clock, SystemClock};
use ros2studio_application::port::{Hello, RosLink, SubscribeRequest, SubscriptionEvent, PROTOCOL_VERSION};

struct Args {
    address: String,
    topic: String,
    seconds: u64,
    graph: bool,
    /// Subscribing with the type works before the Agent has discovered the topic.
    type_name: Option<String>,
}

fn args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let address = it.next().ok_or("usage: link_bench <address> <topic> [--seconds N] [--graph] [--type T]")?;
    let topic = it.next().ok_or("missing topic")?;
    let mut a = Args { address, topic, seconds: 10, graph: false, type_name: None };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--seconds" => a.seconds = it.next().and_then(|s| s.parse().ok()).ok_or("--seconds needs a number")?,
            "--graph" => a.graph = true,
            "--type" => a.type_name = Some(it.next().ok_or("--type needs a type")?),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(a)
}

/// p50 / p99 / max of `values` in milliseconds.
fn summary(values: &mut [i64]) -> String {
    if values.is_empty() {
        return "-".into();
    }
    values.sort_unstable();
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize] as f64 / 1e6;
    format!("p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms", at(0.5), at(0.99), at(1.0))
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = args()?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let link = Arc::new(AgentLink::new(&args.address, Arc::clone(&clock))?);
    let hello = Hello { protocol_version: PROTOCOL_VERSION, client_id: "link_bench".into(), token: None, previous_session: None };
    let welcome = link.hello(hello).await?;

    // The session ends without heartbeats.
    let beat = Arc::clone(&link);
    let interval = welcome.heartbeat_interval;
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            if beat.heartbeat().await.is_err() {
                return;
            }
        }
    });

    let graph_times = Arc::new(std::sync::Mutex::new(Vec::new()));
    let graph_task = args.graph.then(|| {
        let (link, times) = (Arc::clone(&link), Arc::clone(&graph_times));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let start = Instant::now();
                if link.get_graph().await.is_err() {
                    return;
                }
                times.lock().unwrap().push(start.elapsed().as_nanos() as i64);
            }
        })
    });

    let request = SubscribeRequest { topic: args.topic.clone(), type_name: args.type_name.clone(), ..SubscribeRequest::default() };
    let mut stream = link.subscribe(request).await?;
    let (mut count, mut bytes, mut dropped, mut batches) = (0u64, 0u64, 0u64, 0u64);
    let (mut from_publisher, mut from_agent) = (Vec::new(), Vec::new());
    let mut started: Option<Instant> = None;
    let deadline = Instant::now() + Duration::from_secs(args.seconds + 30);
    while Instant::now() < deadline {
        let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(5), stream.next()).await else { break };
        match event? {
            SubscriptionEvent::Subscribed { type_name, qos, .. } => eprintln!("subscribed: {type_name}, {qos:?}"),
            SubscriptionEvent::Batch(batch) => {
                let now = clock.wall_ns();
                // Measured from the first batch on, so discovery does not count.
                let start = *started.get_or_insert_with(Instant::now);
                batches += 1;
                dropped += batch.dropped_since_last;
                for m in &batch.messages {
                    count += 1;
                    bytes += m.size;
                    from_agent.push(now - m.receive_time_ns);
                    if let Some(p) = m.publish_time_ns {
                        from_publisher.push(now - p);
                    }
                }
                if start.elapsed() >= Duration::from_secs(args.seconds) {
                    break;
                }
            }
        }
    }
    let elapsed = started.map_or(0.0, |s| s.elapsed().as_secs_f64());
    drop(stream);
    println!("topic {} for {elapsed:.1} s", args.topic);
    println!(
        "  {count} messages in {batches} batches ({:.1} msg/batch), {:.1} msg/s, {:.2} MB/s, {dropped} dropped by the Agent",
        count as f64 / batches.max(1) as f64,
        count as f64 / elapsed.max(1e-9),
        bytes as f64 / elapsed.max(1e-9) / 1e6
    );
    println!("  latency publisher -> client: {}", summary(&mut from_publisher));
    println!("  latency Agent -> client:     {}", summary(&mut from_agent));
    if let Some(task) = graph_task {
        task.abort();
        let mut times = std::mem::take(&mut *graph_times.lock().unwrap());
        println!("  GetGraph during the stream ({} calls): {}", times.len(), summary(&mut times));
    }
    Ok(())
}
