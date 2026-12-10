// The bounded send queue of one client session (spec §6.4, §8.8): every Subscribe stream of
// the session is a channel with its own rate and size limits; together they share one budget
// of messages and bytes, and when it is exhausted the oldest message of the session is
// dropped (DropOldest), whichever channel it belongs to.

#ifndef ROS2STUDIO_AGENT__SEND_QUEUE_HPP_
#define ROS2STUDIO_AGENT__SEND_QUEUE_HPP_

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <vector>

#include "rclcpp/serialized_message.hpp"

namespace ros2studio_agent
{

/// A message as received from ROS, shared by every client that subscribed to it.
struct IncomingMessage
{
  std::shared_ptr<const rclcpp::SerializedMessage> cdr;
  /// Agent system time when the message arrived.
  int64_t receive_time_ns{0};
  std::optional<int64_t> publish_time_ns;
  std::optional<uint64_t> sequence;
  /// Arrival on the monotonic clock, for rate limiting.
  std::chrono::steady_clock::time_point arrival;

  std::size_t size() const;
};

/// A message waiting to be sent; `cdr` is null when it is omitted (too large).
struct QueuedMessage
{
  std::shared_ptr<const rclcpp::SerializedMessage> cdr;
  int64_t receive_time_ns{0};
  std::optional<int64_t> publish_time_ns;
  std::optional<uint64_t> sequence;
  uint64_t size{0};
  bool omitted{false};
};

/// Smallest rate limit other than 0 (one message in about 17 minutes): smaller ones would
/// overflow the arithmetic on steady_clock time points.
constexpr double kMinRateHz = 0.001;

struct ChannelLimits
{
  /// 0: not limited; otherwise at least kMinRateHz.
  double max_rate_hz{0.0};
  /// Larger messages are queued as metadata only; 0: not limited.
  uint64_t max_message_bytes{0};
};

/// Thread-safe.
class SendQueue
{
public:
  /// Budget charged per queued message besides its CDR bytes (the metadata).
  static constexpr uint64_t kOverheadBytes = 64;

  SendQueue(std::size_t max_messages, uint64_t max_bytes);

  uint64_t open(const ChannelLimits & limits);
  /// Discards the channel and its messages; later offers to it are ignored.
  void close(uint64_t channel);

  /// Applies the channel's rate and size limits, queues the message and drops the oldest
  /// messages of the session while the budget is exceeded. A message larger than the whole
  /// budget is queued as metadata only. True when the channel had nothing queued before,
  /// i.e. its stream must be woken.
  bool offer(uint64_t channel, const IncomingMessage & message);

  struct Batch
  {
    std::vector<QueuedMessage> messages;
    /// Dropped (DropOldest) and skipped by the rate limit since the previous batch.
    uint64_t dropped{0};
    uint64_t rate_limited{0};
  };
  /// Takes the channel's oldest messages: at least one, then more while the batch stays
  /// within `max_messages` and `max_bytes`. Without messages but with drops to report, a
  /// batch of counters only. False (and `batch` untouched) when there is neither.
  bool take(uint64_t channel, std::size_t max_messages, uint64_t max_bytes, Batch & batch);

  std::size_t queued_messages() const;
  uint64_t queued_bytes() const;

private:
  struct Entry
  {
    QueuedMessage message;
    /// Session-wide arrival order, to find the oldest message across channels.
    uint64_t order;
  };
  struct Channel
  {
    ChannelLimits limits;
    std::deque<Entry> queue;
    uint64_t dropped{0};
    uint64_t rate_limited{0};
    /// Rate limit (GCRA): theoretical arrival time of the next message.
    std::optional<std::chrono::steady_clock::time_point> next_arrival;
  };

  static uint64_t charge(const QueuedMessage & message);
  bool admit(Channel & channel, std::chrono::steady_clock::time_point arrival);
  /// Drops the oldest message of the session; caller holds mutex_.
  void drop_oldest_locked();

  const std::size_t max_messages_;
  const uint64_t max_bytes_;
  mutable std::mutex mutex_;
  std::map<uint64_t, Channel> channels_;
  uint64_t next_channel_{1};
  uint64_t next_order_{0};
  std::size_t messages_{0};
  uint64_t bytes_{0};
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__SEND_QUEUE_HPP_
