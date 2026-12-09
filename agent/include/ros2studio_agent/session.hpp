// Client sessions opened by Hello and kept alive by Heartbeat (spec §6.2).

#ifndef ROS2STUDIO_AGENT__SESSION_HPP_
#define ROS2STUDIO_AGENT__SESSION_HPP_

#include <chrono>
#include <cstddef>
#include <functional>
#include <mutex>
#include <optional>
#include <random>
#include <string>
#include <unordered_map>
#include <vector>

namespace ros2studio_agent
{

/// Thread-safe table of sessions. A session expires when it has not been touched for
/// `timeout`; expired sessions are removed lazily and by expire(), which reports both.
class SessionRegistry
{
public:
  using Clock = std::function<std::chrono::steady_clock::time_point()>;

  SessionRegistry(
    std::size_t max_sessions, std::chrono::milliseconds timeout,
    Clock clock = std::chrono::steady_clock::now);

  /// Opens a session and returns its id; nullopt when `max_sessions` are open.
  std::optional<std::string> open(const std::string & client_id);
  /// Marks a session alive; false when it is unknown or has expired.
  bool touch(const std::string & session_id);
  /// Removes the expired sessions and returns the ids of all sessions that ended since the
  /// last call (also those removed lazily by open() and touch()).
  std::vector<std::string> expire();
  std::size_t size() const;

private:
  struct Session
  {
    std::string client_id;
    std::chrono::steady_clock::time_point last_seen;
  };

  /// Caller holds mutex_.
  std::vector<std::string> expire_locked(std::chrono::steady_clock::time_point now);
  std::string new_id();

  const std::size_t max_sessions_;
  const std::chrono::milliseconds timeout_;
  const Clock clock_;
  mutable std::mutex mutex_;
  std::unordered_map<std::string, Session> sessions_;
  /// Removed lazily, not yet returned by expire().
  std::vector<std::string> ended_;
  std::mt19937_64 random_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__SESSION_HPP_
