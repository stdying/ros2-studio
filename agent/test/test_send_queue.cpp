// SendQueue: rate limit, size limit, DropOldest across a session's channels, batches.

#include <gtest/gtest.h>

#include <chrono>
#include <cstdint>
#include <cstring>
#include <memory>
#include <vector>

#include "ros2studio_agent/send_queue.hpp"

using ros2studio_agent::ChannelLimits;
using ros2studio_agent::IncomingMessage;
using ros2studio_agent::SendQueue;
using namespace std::chrono_literals;

namespace
{

const auto t0 = std::chrono::steady_clock::time_point{} + 1h;

/// A message of `size` CDR bytes; `sequence` tells messages apart.
IncomingMessage message(
  uint64_t sequence, std::size_t size = 100,
  std::chrono::nanoseconds at = 0ns)
{
  auto cdr = std::make_shared<rclcpp::SerializedMessage>(size);
  auto & raw = cdr->get_rcl_serialized_message();
  std::memset(raw.buffer, static_cast<int>(sequence & 0xff), size);
  raw.buffer_length = size;
  IncomingMessage m;
  m.cdr = cdr;
  m.receive_time_ns = 1000 + static_cast<int64_t>(sequence);
  m.publish_time_ns = 500;
  m.sequence = sequence;
  m.arrival = t0 + std::chrono::duration_cast<std::chrono::steady_clock::duration>(at);
  return m;
}

std::vector<uint64_t> sequences(const SendQueue::Batch & batch)
{
  std::vector<uint64_t> out;
  for (const auto & m : batch.messages) {
    out.push_back(*m.sequence);
  }
  return out;
}

constexpr uint64_t kCost = 100 + SendQueue::kOverheadBytes;

}  // namespace

TEST(SendQueue, KeepsMetadataAndSharesTheBytes)
{
  SendQueue queue(10, 1 << 20);
  const auto channel = queue.open({});
  const auto m = message(7);
  EXPECT_TRUE(queue.offer(channel, m));
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  ASSERT_EQ(batch.messages.size(), 1u);
  const auto & q = batch.messages[0];
  EXPECT_EQ(q.cdr, m.cdr);  // the same buffer, not a copy
  EXPECT_EQ(q.size, 100u);
  EXPECT_FALSE(q.omitted);
  EXPECT_EQ(q.receive_time_ns, 1007);
  EXPECT_EQ(q.publish_time_ns, 500);
  EXPECT_EQ(q.sequence, 7u);
  EXPECT_FALSE(queue.take(channel, 10, 1 << 20, batch));
}

TEST(SendQueue, WakesOnlyWhenTheChannelWasEmpty)
{
  SendQueue queue(10, 1 << 20);
  const auto channel = queue.open({});
  EXPECT_TRUE(queue.offer(channel, message(1)));
  EXPECT_FALSE(queue.offer(channel, message(2)));
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_TRUE(queue.offer(channel, message(3)));
}

TEST(SendQueue, LargerMessagesAreMetadataOnly)
{
  SendQueue queue(10, 1 << 20);
  ChannelLimits limits;
  limits.max_message_bytes = 100;
  const auto channel = queue.open(limits);
  queue.offer(channel, message(1, 100));
  queue.offer(channel, message(2, 101));
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  ASSERT_EQ(batch.messages.size(), 2u);
  EXPECT_FALSE(batch.messages[0].omitted);
  EXPECT_NE(batch.messages[0].cdr, nullptr);
  EXPECT_TRUE(batch.messages[1].omitted);
  EXPECT_EQ(batch.messages[1].cdr, nullptr);
  EXPECT_EQ(batch.messages[1].size, 101u);
  EXPECT_EQ(batch.messages[1].sequence, 2u);
}

TEST(SendQueue, DropsTheOldestWhenTheMessageBudgetIsExhausted)
{
  SendQueue queue(3, 1 << 20);
  const auto channel = queue.open({});
  for (uint64_t i = 1; i <= 5; ++i) {
    queue.offer(channel, message(i));
  }
  EXPECT_EQ(queue.queued_messages(), 3u);
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{3, 4, 5}));
  EXPECT_EQ(batch.dropped, 2u);
  // Reported once.
  queue.offer(channel, message(6));
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_EQ(batch.dropped, 0u);
}

TEST(SendQueue, DropsTheOldestWhenTheByteBudgetIsExhausted)
{
  SendQueue queue(100, 3 * kCost);
  const auto channel = queue.open({});
  for (uint64_t i = 1; i <= 4; ++i) {
    queue.offer(channel, message(i));
  }
  EXPECT_EQ(queue.queued_bytes(), 3 * kCost);
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{2, 3, 4}));
  EXPECT_EQ(batch.dropped, 1u);
  EXPECT_EQ(queue.queued_bytes(), 0u);
}

TEST(SendQueue, TheBudgetIsSharedAndTheOldestOfTheSessionGoes)
{
  SendQueue queue(3, 1 << 20);
  const auto a = queue.open({});
  const auto b = queue.open({});
  queue.offer(a, message(1));
  queue.offer(b, message(2));
  queue.offer(b, message(3));
  // A's message is the oldest of the session, even though B is the busy channel.
  EXPECT_FALSE(queue.offer(b, message(4)));
  // A has nothing left, but learns about the loss.
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(a, 10, 1 << 20, batch));
  EXPECT_TRUE(batch.messages.empty());
  EXPECT_EQ(batch.dropped, 1u);
  queue.offer(a, message(5));  // drops 2, the oldest now
  ASSERT_TRUE(queue.take(a, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{5}));
  EXPECT_EQ(batch.dropped, 0u);
  ASSERT_TRUE(queue.take(b, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{3, 4}));
  EXPECT_EQ(batch.dropped, 1u);
}

// One message the whole budget cannot hold does not evict what the session has queued.
TEST(SendQueue, AMessageLargerThanTheBudgetIsMetadataOnly)
{
  SendQueue queue(10, 3 * kCost);
  const auto other = queue.open({});
  const auto channel = queue.open({});
  queue.offer(other, message(1));
  queue.offer(channel, message(2));
  queue.offer(channel, message(3, 1000));
  EXPECT_EQ(queue.queued_messages(), 3u);
  EXPECT_EQ(queue.queued_bytes(), 2 * kCost + SendQueue::kOverheadBytes);
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(other, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{1}));
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{2, 3}));
  EXPECT_EQ(batch.dropped, 0u);
  EXPECT_FALSE(batch.messages[0].omitted);
  EXPECT_TRUE(batch.messages[1].omitted);
  EXPECT_EQ(batch.messages[1].cdr, nullptr);
  EXPECT_EQ(batch.messages[1].size, 1000u);
}

// A quiet channel whose only message was dropped still learns about it.
TEST(SendQueue, DropsAreReportedWhenNothingIsLeft)
{
  SendQueue queue(2, 1 << 20);
  const auto quiet = queue.open({});
  const auto busy = queue.open({});
  EXPECT_TRUE(queue.offer(quiet, message(1)));
  queue.offer(busy, message(2));
  queue.offer(busy, message(3));
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(quiet, 10, 1 << 20, batch));
  EXPECT_TRUE(batch.messages.empty());
  EXPECT_EQ(batch.dropped, 1u);
  EXPECT_FALSE(queue.take(quiet, 10, 1 << 20, batch));
}

TEST(SendQueue, BatchesAreBoundedButHoldAtLeastOneMessage)
{
  SendQueue queue(100, 1 << 30);
  const auto channel = queue.open({});
  for (uint64_t i = 1; i <= 5; ++i) {
    queue.offer(channel, message(i, 400));
  }
  queue.offer(channel, message(6, 5000));
  SendQueue::Batch batch;
  const uint64_t cost = 400 + SendQueue::kOverheadBytes;
  ASSERT_TRUE(queue.take(channel, 10, 2 * cost, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{1, 2}));
  ASSERT_TRUE(queue.take(channel, 2, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{3, 4}));
  ASSERT_TRUE(queue.take(channel, 10, 2 * cost, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{5}));
  ASSERT_TRUE(queue.take(channel, 10, 2 * cost, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{6}));
}

TEST(SendQueue, RateLimitThinsAFasterSourceToTheLimit)
{
  SendQueue queue(1000, 1 << 30);
  ChannelLimits limits;
  limits.max_rate_hz = 10.0;
  const auto channel = queue.open(limits);
  // 100 Hz for 2 s.
  for (uint64_t i = 0; i < 200; ++i) {
    queue.offer(channel, message(i, 10, i * 10ms));
  }
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(channel, 1000, 1 << 30, batch));
  // 10 Hz over 2 s, plus one message of the initial burst.
  EXPECT_GE(batch.messages.size(), 20u);
  EXPECT_LE(batch.messages.size(), 21u);
  EXPECT_EQ(batch.messages.size() + batch.rate_limited, 200u);
  EXPECT_EQ(batch.dropped, 0u);
  // After the burst (0, 10 ms, 100 ms), one message per interval.
  for (std::size_t i = 3; i < batch.messages.size(); ++i) {
    EXPECT_EQ(*batch.messages[i].sequence - *batch.messages[i - 1].sequence, 10u);
  }
}

TEST(SendQueue, RateLimitPassesASourceAtTheLimitDespiteJitter)
{
  SendQueue queue(1000, 1 << 30);
  ChannelLimits limits;
  limits.max_rate_hz = 10.0;
  const auto channel = queue.open(limits);
  // 10 Hz with up to 30 ms of jitter either way (also a late message followed by an early one).
  const std::chrono::milliseconds jitter[] = {0ms, 30ms, -30ms, 20ms, -10ms};
  for (uint64_t i = 0; i < 50; ++i) {
    queue.offer(channel, message(i, 10, i * 100ms + jitter[i % 5] + 30ms));
  }
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(channel, 1000, 1 << 30, batch));
  EXPECT_EQ(batch.messages.size(), 50u);
  EXPECT_EQ(batch.rate_limited, 0u);
}

TEST(SendQueue, RateLimitedMessagesAreCountedWithTheNextBatch)
{
  SendQueue queue(1000, 1 << 30);
  ChannelLimits limits;
  limits.max_rate_hz = 1.0;
  const auto channel = queue.open(limits);
  SendQueue::Batch batch;
  // A burst of two passes.
  EXPECT_TRUE(queue.offer(channel, message(1, 10, 0ms)));
  EXPECT_FALSE(queue.offer(channel, message(2, 10, 100ms)));
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{1, 2}));
  EXPECT_EQ(batch.rate_limited, 0u);
  EXPECT_FALSE(queue.offer(channel, message(3, 10, 200ms)));
  EXPECT_FALSE(queue.offer(channel, message(4, 10, 900ms)));
  EXPECT_FALSE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_TRUE(queue.offer(channel, message(5, 10, 2000ms)));
  ASSERT_TRUE(queue.take(channel, 10, 1 << 20, batch));
  EXPECT_EQ(sequences(batch), (std::vector<uint64_t>{5}));
  EXPECT_EQ(batch.rate_limited, 2u);
}

TEST(SendQueue, ClosingAChannelFreesItsBudget)
{
  SendQueue queue(2, 1 << 20);
  const auto a = queue.open({});
  const auto b = queue.open({});
  queue.offer(a, message(1));
  queue.offer(a, message(2));
  queue.close(a);
  EXPECT_EQ(queue.queued_messages(), 0u);
  EXPECT_EQ(queue.queued_bytes(), 0u);
  EXPECT_FALSE(queue.offer(a, message(3)));
  EXPECT_EQ(queue.queued_messages(), 0u);
  queue.offer(b, message(4));
  queue.offer(b, message(5));
  SendQueue::Batch batch;
  ASSERT_TRUE(queue.take(b, 10, 1 << 20, batch));
  EXPECT_EQ(batch.dropped, 0u);
  EXPECT_FALSE(queue.take(a, 10, 1 << 20, batch));
}
