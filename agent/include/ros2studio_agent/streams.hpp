// Server-streaming calls that outlive their handler: woken when there is something to
// send, ended when their session ends or the Agent stops (spec §6.2, §6.4).

#ifndef ROS2STUDIO_AGENT__STREAMS_HPP_
#define ROS2STUDIO_AGENT__STREAMS_HPP_

#include <grpcpp/grpcpp.h>

#include <cstdint>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

namespace ros2studio_agent
{

/// Implemented by stream reactors. Both methods are called with the stream's link mutex
/// held, from any thread.
class Stream
{
public:
  virtual ~Stream() = default;
  /// New data may be available.
  virtual void wake_locked() = 0;
  /// Ends the call with `status` (if it has not ended yet).
  virtual void close_locked(const grpc::Status & status) = 0;
};

/// Lets other threads reach a reactor that gRPC may delete at any time: the reactor holds
/// `mutex` in all its callbacks and clears `stream` in OnDone() before it is deleted.
struct StreamLink
{
  std::mutex mutex;
  Stream * stream{nullptr};
};

/// All open streams with the session they belong to. Thread-safe; never calls a stream
/// while holding its own lock.
class StreamRegistry
{
public:
  /// Registers a stream; returns its id (never 0), or 0 when the session already has
  /// `max_per_session` streams here (0: no limit).
  uint64_t add(
    const std::string & session_id, std::shared_ptr<StreamLink> link,
    std::size_t max_per_session = 0);
  void remove(uint64_t id);

  void wake_all();
  void close_session(const std::string & session_id, const grpc::Status & status);
  void close_all(const grpc::Status & status);
  std::size_t size() const;

private:
  struct Entry
  {
    std::string session_id;
    std::shared_ptr<StreamLink> link;
  };

  std::vector<std::shared_ptr<StreamLink>> links(
    const std::function<bool(const Entry &)> & select) const;

  mutable std::mutex mutex_;
  uint64_t next_id_{1};
  std::map<uint64_t, Entry> entries_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__STREAMS_HPP_
