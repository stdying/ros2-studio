#include "ros2studio_agent/topic_hub.hpp"

#include <chrono>
#include <memory>
#include <set>
#include <string>
#include <utility>
#include <vector>

#include "ros2studio_agent/agent_service.hpp"
#include "ros2studio_agent/qos.hpp"
#include "ros2studio_agent/type_definitions.hpp"

namespace ros2studio_agent
{

/// The clients of one ROS subscription. The callback holds it, so it outlives the hub's
/// entry while a delivery is under way; a sink may thus be called once after it left.
struct TopicHub::Fanout
{
  void deliver(
    const std::shared_ptr<const rclcpp::SerializedMessage> & cdr, const rclcpp::MessageInfo & info)
  {
    const auto & rmw = info.get_rmw_message_info();
    IncomingMessage message;
    message.cdr = cdr;
    message.arrival = std::chrono::steady_clock::now();
    message.receive_time_ns = rmw.received_timestamp > 0 ? rmw.received_timestamp :
      std::chrono::duration_cast<std::chrono::nanoseconds>(
      std::chrono::system_clock::now().time_since_epoch()).count();
    if (rmw.source_timestamp > 0) {
      message.publish_time_ns = rmw.source_timestamp;
    }
    // 0 or UNSUPPORTED: the rmw does not report sequence numbers.
    if (rmw.publication_sequence_number != 0 &&
      rmw.publication_sequence_number != RMW_MESSAGE_INFO_SEQUENCE_NUMBER_UNSUPPORTED)
    {
      message.sequence = rmw.publication_sequence_number;
    }
    std::vector<std::shared_ptr<MessageSink>> targets;
    {
      std::lock_guard<std::mutex> lock(mutex);
      targets.reserve(sinks.size());
      for (const auto & [id, sink] : sinks) {
        targets.push_back(sink);
      }
    }
    for (const auto & sink : targets) {
      (*sink)(message);
    }
  }

  std::mutex mutex;
  std::map<uint64_t, std::shared_ptr<MessageSink>> sinks;
};

Membership::Membership(TopicHub & hub, std::string key, uint64_t sink)
: hub_(hub), key_(std::move(key)), sink_(sink)
{
}

Membership::~Membership()
{
  hub_.leave(key_, sink_);
}

TopicHub::TopicHub(rclcpp::Node::SharedPtr node)
: node_(std::move(node))
{
}

TopicHub::~TopicHub() = default;

grpc::Status TopicHub::resolve_type(
  const std::string & topic, const std::vector<rclcpp::TopicEndpointInfo> & publishers,
  std::string & type) const
{
  if (!type.empty()) {
    const auto name = parse_interface_name(type);
    if (!name) {
      return error_status(
        grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT,
        "`" + type + "` is not a type name (package/msg/Name)");
    }
    type = name->full();
    return grpc::Status::OK;
  }
  std::set<std::string> types;
  for (const auto & publisher : publishers) {
    types.insert(publisher.topic_type());
  }
  const auto all = node_->get_topic_names_and_types();
  const auto it = all.find(topic);
  if (it != all.end()) {
    types.insert(it->second.begin(), it->second.end());
  }
  if (types.empty()) {
    return error_status(
      grpc::StatusCode::NOT_FOUND, v1::ERROR_CODE_NOT_FOUND,
      "topic `" + topic + "` is not in the graph; give its type to subscribe in advance");
  }
  if (types.size() > 1) {
    return error_status(
      grpc::StatusCode::FAILED_PRECONDITION, v1::ERROR_CODE_FAILED_PRECONDITION,
      "topic `" + topic + "` has several types; choose one");
  }
  type = *types.begin();
  return grpc::Status::OK;
}

grpc::Status TopicHub::join(
  const std::string & topic, const std::string & requested_type, const v1::Qos * requested_qos,
  MessageSink sink, Joined & joined)
{
  if (topic.empty() || topic[0] != '/') {
    return error_status(
      grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT,
      "topic `" + topic + "` is not an absolute name");
  }
  std::vector<rclcpp::TopicEndpointInfo> publishers;
  try {
    publishers = node_->get_publishers_info_by_topic(topic);
  } catch (const std::exception & e) {
    return error_status(
      grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT,
      "topic `" + topic + "`: " + e.what());
  }
  std::string type = requested_type;
  auto status = resolve_type(topic, publishers, type);
  if (!status.ok()) {
    return status;
  }
  std::vector<rclcpp::TopicEndpointInfo> same_type;
  for (const auto & publisher : publishers) {
    if (publisher.topic_type() == type) {
      same_type.push_back(publisher);
    }
  }
  rclcpp::QoS qos = adapted_qos(same_type);
  if (requested_qos != nullptr) {
    const auto problem = apply_qos(*requested_qos, qos);
    if (!problem.empty()) {
      return error_status(
        grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT, "qos: " + problem);
    }
  }
  // Clients asking for the same QoS share a subscription; without a request the first
  // client's adapted profile is shared. Transient local subscriptions are not shared: DDS
  // delivers the publishers' history only to a new subscription, and a client joining an
  // existing one would never get it (/map, /tf_static, ...).
  std::string key = topic + "\n" + type + "\n" +
    (requested_qos != nullptr ? requested_qos->SerializeAsString() : std::string());
  const bool exclusive = qos.durability() == rclcpp::DurabilityPolicy::TransientLocal;

  auto shared_sink = std::make_shared<MessageSink>(std::move(sink));
  std::lock_guard<std::mutex> lock(mutex_);
  const uint64_t id = next_sink_++;
  if (exclusive) {
    key += "\n#" + std::to_string(id);
  }
  auto it = shared_.find(key);
  if (it == shared_.end()) {
    Shared entry;
    entry.fanout = std::make_shared<Fanout>();
    // The sink is in place before the subscription exists: the executor may deliver the
    // history of a transient local publisher as soon as the subscription is created.
    entry.fanout->sinks[id] = std::move(shared_sink);
    entry.type = type;
    try {
      entry.subscription = node_->create_generic_subscription(
        topic, type, qos,
        [fanout = entry.fanout](
          std::shared_ptr<const rclcpp::SerializedMessage> cdr, const rclcpp::MessageInfo & info) {
          fanout->deliver(cdr, info);
        });
    } catch (const rclcpp::exceptions::RCLError & e) {
      return error_status(
        grpc::StatusCode::INTERNAL, v1::ERROR_CODE_INTERNAL,
        "cannot subscribe to `" + topic + "`: " + e.what());
    } catch (const std::invalid_argument & e) {
      return error_status(
        grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT,
        "cannot subscribe to `" + topic + "`: " + e.what());
    } catch (const std::exception & e) {
      // The type support library of the type cannot be loaded.
      return error_status(
        grpc::StatusCode::NOT_FOUND, v1::ERROR_CODE_NOT_FOUND,
        "type `" + type + "` is not installed on the Agent: " + e.what());
    }
    entry.qos = to_qos(entry.subscription->get_actual_qos().get_rmw_qos_profile());
    it = shared_.emplace(key, std::move(entry)).first;
    RCLCPP_INFO(
      node_->get_logger(), "subscribed to %s (%s); %zu ROS subscriptions", topic.c_str(),
      type.c_str(), shared_.size());
  } else {
    std::lock_guard<std::mutex> fanout_lock(it->second.fanout->mutex);
    it->second.fanout->sinks[id] = std::move(shared_sink);
  }
  joined.membership.reset(new Membership(*this, key, id));
  joined.type = it->second.type;
  joined.qos = it->second.qos;
  return grpc::Status::OK;
}

void TopicHub::leave(const std::string & key, uint64_t sink)
{
  std::shared_ptr<rclcpp::GenericSubscription> released;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = shared_.find(key);
    if (it == shared_.end()) {
      return;
    }
    bool empty = false;
    {
      std::lock_guard<std::mutex> fanout_lock(it->second.fanout->mutex);
      it->second.fanout->sinks.erase(sink);
      empty = it->second.fanout->sinks.empty();
    }
    if (!empty) {
      return;
    }
    released = std::move(it->second.subscription);
    RCLCPP_INFO(
      node_->get_logger(), "unsubscribed from %s; %zu ROS subscriptions",
      released->get_topic_name(), shared_.size() - 1);
    shared_.erase(it);
  }
  // Destroyed outside the lock; the executor keeps it alive while a callback runs.
  released.reset();
}

std::size_t TopicHub::size() const
{
  std::lock_guard<std::mutex> lock(mutex_);
  return shared_.size();
}

}  // namespace ros2studio_agent
