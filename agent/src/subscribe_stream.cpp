#include "ros2studio_agent/subscribe_stream.hpp"

#include <memory>
#include <utility>

#include "rclcpp/logging.hpp"

namespace ros2studio_agent
{

MessageSink queue_sink(
  std::shared_ptr<SendQueue> queue, uint64_t channel, std::shared_ptr<StreamLink> link)
{
  return [queue = std::move(queue), channel, link = std::move(link)](
    const IncomingMessage & message) {
           // The queue lock is released before the link lock is taken (the stream takes them
           // the other way round).
           if (queue->offer(channel, message)) {
             std::lock_guard<std::mutex> lock(link->mutex);
             if (link->stream != nullptr) {
               link->stream->wake_locked();
             }
           }
         };
}

SubscribeStream::SubscribeStream(SubscribeParts parts, rclcpp::Logger logger)
: parts_(std::move(parts)), logger_(std::move(logger))
{
  std::lock_guard<std::mutex> lock(parts_.link->mutex);
  parts_.link->stream = this;
  pump_locked();
}

void SubscribeStream::OnWriteDone(bool ok)
{
  std::lock_guard<std::mutex> lock(parts_.link->mutex);
  writing_ = false;
  if (pending_) {
    Finish(*pending_);
    pending_.reset();
    return;
  }
  if (!ok) {
    finish_locked(grpc::Status(grpc::StatusCode::CANCELLED, "write failed"));
    return;
  }
  pump_locked();
}

void SubscribeStream::OnCancel()
{
  std::lock_guard<std::mutex> lock(parts_.link->mutex);
  finish_locked(grpc::Status::CANCELLED);
}

void SubscribeStream::OnDone()
{
  RCLCPP_INFO(
    logger_, "[%s] subscription %llu to %s ended", parts_.correlation_id.c_str(),
    static_cast<unsigned long long>(parts_.id), parts_.topic.c_str());
  // Leaving may destroy the ROS subscription; no lock of this stream is held meanwhile.
  parts_.membership.reset();
  parts_.queue->close(parts_.channel);
  parts_.registry->remove(parts_.id);
  {
    std::lock_guard<std::mutex> lock(parts_.link->mutex);
    parts_.link->stream = nullptr;
  }
  delete this;
}

void SubscribeStream::pump_locked()
{
  if (writing_ || finishing_) {
    return;
  }
  event_.Clear();
  if (!subscribed_sent_) {
    subscribed_sent_ = true;
    *event_.mutable_subscribed() = parts_.subscribed;
  } else {
    if (!parts_.queue->take(parts_.channel, kBatchMessages, kBatchBytes, batch_)) {
      return;
    }
    auto * batch = event_.mutable_batch();
    batch->set_subscription_id(parts_.id);
    batch->set_dropped_since_last(batch_.dropped);
    batch->set_rate_limited_since_last(batch_.rate_limited);
    for (const auto & message : batch_.messages) {
      auto * raw = batch->add_messages();
      raw->set_receive_time_ns(message.receive_time_ns);
      if (message.publish_time_ns) {
        raw->set_publish_time_ns(*message.publish_time_ns);
      }
      if (message.sequence) {
        raw->set_sequence(*message.sequence);
      }
      raw->set_size(message.size);
      raw->set_omitted(message.omitted);
      if (message.cdr) {
        const auto & cdr = message.cdr->get_rcl_serialized_message();
        raw->set_cdr(cdr.buffer, cdr.buffer_length);
      }
    }
    batch_.messages.clear();
  }
  writing_ = true;
  StartWrite(&event_);
}

void SubscribeStream::finish_locked(const grpc::Status & status)
{
  if (finishing_) {
    return;
  }
  finishing_ = true;
  if (writing_) {
    pending_ = status;
  } else {
    Finish(status);
  }
}

}  // namespace ros2studio_agent
