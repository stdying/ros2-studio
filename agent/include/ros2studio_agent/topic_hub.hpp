// ROS subscriptions shared by all clients (spec §6.4): one GenericSubscription per topic,
// type and requested QoS, whatever the number of clients; released with its last client.
// Transient local subscriptions are the exception: one per client, so that each gets the
// publishers' history from DDS.

#ifndef ROS2STUDIO_AGENT__TOPIC_HUB_HPP_
#define ROS2STUDIO_AGENT__TOPIC_HUB_HPP_

#include <grpcpp/grpcpp.h>

#include <cstddef>
#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <string>

#include "rclcpp/rclcpp.hpp"
#include "ros2studio/agent/v1/subscribe.pb.h"
#include "ros2studio_agent/send_queue.hpp"

namespace ros2studio_agent
{

namespace v1 = ::ros2studio::agent::v1;

/// Receives the messages of a shared subscription; called on the executor thread.
using MessageSink = std::function<void(const IncomingMessage &)>;

class TopicHub;

/// A client's place in a shared subscription; leaving (destruction) releases the ROS
/// subscription when no other client uses it.
class Membership
{
public:
  ~Membership();
  Membership(const Membership &) = delete;
  Membership & operator=(const Membership &) = delete;

private:
  friend class TopicHub;
  Membership(TopicHub & hub, std::string key, uint64_t sink);

  TopicHub & hub_;
  const std::string key_;
  const uint64_t sink_;
};

/// Thread-safe. Creating and destroying subscriptions from gRPC threads is fine while the
/// node's executor spins; the callbacks run on the executor.
class TopicHub
{
public:
  explicit TopicHub(rclcpp::Node::SharedPtr node);
  ~TopicHub();

  struct Joined
  {
    std::unique_ptr<Membership> membership;
    /// The type actually subscribed.
    std::string type;
    /// The QoS actually used by the ROS subscription.
    v1::Qos qos;
  };

  /// Adds `sink` to the subscription of `topic` (absolute name) with `type` (empty: the
  /// topic's only type) and `qos` (unset: compatible with the publishers; set fields
  /// override, see apply_qos()). Fails with INVALID_ARGUMENT (bad name or QoS), NOT_FOUND
  /// (no type known for the topic, or the type is not installed), FAILED_PRECONDITION
  /// (several types and none chosen).
  grpc::Status join(
    const std::string & topic, const std::string & type, const v1::Qos * qos, MessageSink sink,
    Joined & joined);

  /// Number of ROS subscriptions (for tests and logs).
  std::size_t size() const;

private:
  friend class Membership;
  struct Fanout;
  struct Shared
  {
    std::shared_ptr<rclcpp::GenericSubscription> subscription;
    std::shared_ptr<Fanout> fanout;
    std::string type;
    v1::Qos qos;
  };

  void leave(const std::string & key, uint64_t sink);
  /// The topic's type when `type` is empty; error otherwise.
  grpc::Status resolve_type(
    const std::string & topic, const std::vector<rclcpp::TopicEndpointInfo> & publishers,
    std::string & type) const;

  rclcpp::Node::SharedPtr node_;
  mutable std::mutex mutex_;
  std::map<std::string, Shared> shared_;
  uint64_t next_sink_{1};
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__TOPIC_HUB_HPP_
