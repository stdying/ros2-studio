#include "ros2studio_agent/send_queue.hpp"

#include <algorithm>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <utility>

namespace ros2studio_agent
{

std::size_t IncomingMessage::size() const
{
  return cdr ? cdr->get_rcl_serialized_message().buffer_length : 0;
}

SendQueue::SendQueue(std::size_t max_messages, uint64_t max_bytes)
: max_messages_(max_messages), max_bytes_(max_bytes)
{
}

uint64_t SendQueue::open(const ChannelLimits & limits)
{
  std::lock_guard<std::mutex> lock(mutex_);
  const uint64_t id = next_channel_++;
  channels_[id].limits = limits;
  return id;
}

void SendQueue::close(uint64_t channel)
{
  std::lock_guard<std::mutex> lock(mutex_);
  const auto it = channels_.find(channel);
  if (it == channels_.end()) {
    return;
  }
  for (const auto & entry : it->second.queue) {
    --messages_;
    bytes_ -= charge(entry.message);
  }
  channels_.erase(it);
}

uint64_t SendQueue::charge(const QueuedMessage & message)
{
  return kOverheadBytes + (message.omitted ? 0 : message.size);
}

bool SendQueue::admit(Channel & channel, std::chrono::steady_clock::time_point arrival)
{
  const double rate = channel.limits.max_rate_hz;
  if (rate <= 0.0) {
    return true;
  }
  // Rates below kMinRateHz are refused before they get here; the interval stays far from
  // overflowing the clock's representation.

  // Generic cell rate algorithm with a tolerance of one interval: a source at the limit
  // passes despite jitter of up to half an interval either way; a faster one is thinned to
  // the limit after a burst of two.
  const auto interval = std::chrono::duration_cast<std::chrono::steady_clock::duration>(
    std::chrono::duration<double>(1.0 / rate));
  if (channel.next_arrival && arrival < *channel.next_arrival - interval) {
    return false;
  }
  channel.next_arrival =
    std::max(channel.next_arrival.value_or(arrival), arrival) + interval;
  return true;
}

bool SendQueue::offer(uint64_t channel_id, const IncomingMessage & message)
{
  std::lock_guard<std::mutex> lock(mutex_);
  const auto it = channels_.find(channel_id);
  if (it == channels_.end()) {
    return false;
  }
  auto & channel = it->second;
  if (!admit(channel, message.arrival)) {
    ++channel.rate_limited;
    return false;
  }
  const bool was_empty = channel.queue.empty();
  QueuedMessage queued;
  queued.size = message.size();
  // A message the whole budget cannot hold goes as metadata only, instead of evicting
  // everything the session has queued and then itself.
  const uint64_t limit = channel.limits.max_message_bytes;
  const uint64_t room = max_bytes_ > kOverheadBytes ? max_bytes_ - kOverheadBytes : 0;
  queued.omitted = (limit > 0 && queued.size > limit) || queued.size > room;
  if (!queued.omitted) {
    queued.cdr = message.cdr;
  }
  queued.receive_time_ns = message.receive_time_ns;
  queued.publish_time_ns = message.publish_time_ns;
  queued.sequence = message.sequence;
  ++messages_;
  bytes_ += charge(queued);
  channel.queue.push_back(Entry{std::move(queued), next_order_++});
  while (messages_ > max_messages_ || bytes_ > max_bytes_) {
    drop_oldest_locked();
  }
  return was_empty && !channel.queue.empty();
}

void SendQueue::drop_oldest_locked()
{
  Channel * oldest = nullptr;
  uint64_t order = std::numeric_limits<uint64_t>::max();
  for (auto & [id, channel] : channels_) {
    if (!channel.queue.empty() && channel.queue.front().order < order) {
      order = channel.queue.front().order;
      oldest = &channel;
    }
  }
  if (oldest == nullptr) {
    return;
  }
  --messages_;
  bytes_ -= charge(oldest->queue.front().message);
  oldest->queue.pop_front();
  ++oldest->dropped;
}

bool SendQueue::take(
  uint64_t channel_id, std::size_t max_messages, uint64_t max_bytes, Batch & batch)
{
  std::lock_guard<std::mutex> lock(mutex_);
  const auto it = channels_.find(channel_id);
  // A channel whose messages were all dropped still reports that: its stream takes again
  // after the write under way, since it had messages queued when they were dropped.
  if (it == channels_.end() || (it->second.queue.empty() && it->second.dropped == 0)) {
    return false;
  }
  auto & channel = it->second;
  batch.messages.clear();
  uint64_t batch_bytes = 0;
  while (!channel.queue.empty() && batch.messages.size() < max_messages) {
    auto & message = channel.queue.front().message;
    const uint64_t cost = charge(message);
    if (!batch.messages.empty() && batch_bytes + cost > max_bytes) {
      break;
    }
    batch_bytes += cost;
    --messages_;
    bytes_ -= cost;
    batch.messages.push_back(std::move(message));
    channel.queue.pop_front();
  }
  batch.dropped = std::exchange(channel.dropped, 0);
  batch.rate_limited = std::exchange(channel.rate_limited, 0);
  return true;
}

std::size_t SendQueue::queued_messages() const
{
  std::lock_guard<std::mutex> lock(mutex_);
  return messages_;
}

uint64_t SendQueue::queued_bytes() const
{
  std::lock_guard<std::mutex> lock(mutex_);
  return bytes_;
}

}  // namespace ros2studio_agent
