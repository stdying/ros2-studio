// Client sessions opened by Hello and kept alive by Heartbeat (spec §6.2).

#ifndef ROS2STUDIO_AGENT__SESSION_HPP_
#define ROS2STUDIO_AGENT__SESSION_HPP_

#include <chrono>
#include <cstddef>
#include <functional>
#include <mutex>
#include <optional>
#include <string>
#include <unordered_map>
#include <vector>

namespace ros2studio_agent
{

/// A short, non-secret name of a session for logs: the session id is a bearer credential
/// and must not be logged (logs reach /rosout). Hex of a hash of the id.
std::string session_tag(const std::string & session_id);

/// Thread-safe table of sessions. A session expires when it has not been touched for
/// `timeout`; expired sessions are removed lazily and by expire(), which reports both.
class SessionRegistry
{
public:
  using Clock = std::function<std::chrono::steady_clock::time_point()>;

  SessionRegistry(
    std::size_t max_sessions, std::chrono::milliseconds timeout,
    Clock clock = std::chrono::steady_clock::now);

  /// Opens a session and returns its id; nullopt when `max_sessions` are open. The id is
  /// 128 bits from the kernel's CSPRNG. `previous` (a client that reconnects names the
  /// session it had) ends that session first if it belongs to the same `client_id`, so that
  /// retried Hellos do not hold slots until they expire; `replaced` tells whether it did (the
  /// session is also reported by expire()). Throws std::runtime_error, changing nothing,
  /// when the random source fails.
  std::optional<std::string> open(
    const std::string & client_id, const std::string & previous = {}, bool * replaced = nullptr);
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
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__SESSION_HPP_
