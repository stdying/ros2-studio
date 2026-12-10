// One Subscribe call (spec §6.3, §6.4): `Subscribed` first, then message batches taken from
// the session's send queue, one write at a time.

#ifndef ROS2STUDIO_AGENT__SUBSCRIBE_STREAM_HPP_
#define ROS2STUDIO_AGENT__SUBSCRIBE_STREAM_HPP_

#include <grpcpp/grpcpp.h>

#include <cstdint>
#include <memory>
#include <optional>
#include <string>

#include "rclcpp/logger.hpp"
#include "ros2studio/agent/v1/subscribe.pb.h"
#include "ros2studio_agent/send_queue.hpp"
#include "ros2studio_agent/streams.hpp"
#include "ros2studio_agent/topic_hub.hpp"

namespace ros2studio_agent
{

namespace v1 = ::ros2studio::agent::v1;

/// Upper bounds of one MessageBatch; a single larger message still goes alone.
constexpr std::size_t kBatchMessages = 256;
constexpr uint64_t kBatchBytes = 1024 * 1024;

/// What a Subscribe call holds; everything is released when the call ends.
struct SubscribeParts
{
  StreamRegistry * registry{nullptr};
  /// Id in `registry`, also the subscription id of the protocol.
  uint64_t id{0};
  std::shared_ptr<StreamLink> link;
  std::shared_ptr<SendQueue> queue;
  uint64_t channel{0};
  std::unique_ptr<Membership> membership;
  v1::Subscribed subscribed;
  std::string topic;
  std::string correlation_id;
};

/// The sink that feeds `queue` / `channel` and wakes the stream behind `link`.
MessageSink queue_sink(
  std::shared_ptr<SendQueue> queue, uint64_t channel, std::shared_ptr<StreamLink> link);

class SubscribeStream final : public grpc::ServerWriteReactor<v1::SubscribeEvent>, public Stream
{
public:
  SubscribeStream(SubscribeParts parts, rclcpp::Logger logger);

  void OnWriteDone(bool ok) override;
  void OnCancel() override;
  void OnDone() override;

  void wake_locked() override {pump_locked();}
  void close_locked(const grpc::Status & status) override {finish_locked(status);}

private:
  void pump_locked();
  /// Finish() must not overlap a write: it waits for OnWriteDone().
  void finish_locked(const grpc::Status & status);

  SubscribeParts parts_;
  rclcpp::Logger logger_;
  v1::SubscribeEvent event_;
  SendQueue::Batch batch_;
  bool subscribed_sent_{false};
  bool writing_{false};
  bool finishing_{false};
  std::optional<grpc::Status> pending_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__SUBSCRIBE_STREAM_HPP_
