#include "ros2studio_agent/session.hpp"

#include <cstdio>
#include <string>
#include <utility>
#include <vector>

namespace ros2studio_agent
{

SessionRegistry::SessionRegistry(
  std::size_t max_sessions, std::chrono::milliseconds timeout, Clock clock)
: max_sessions_(max_sessions), timeout_(timeout), clock_(std::move(clock)),
  random_(std::random_device{}())
{
}

std::optional<std::string> SessionRegistry::open(const std::string & client_id)
{
  std::lock_guard<std::mutex> lock(mutex_);
  const auto now = clock_();
  for (auto & id : expire_locked(now)) {
    ended_.push_back(std::move(id));
  }
  if (sessions_.size() >= max_sessions_) {
    return std::nullopt;
  }
  std::string id = new_id();
  while (sessions_.count(id) != 0) {
    id = new_id();
  }
  sessions_.emplace(id, Session{client_id, now});
  return id;
}

bool SessionRegistry::touch(const std::string & session_id)
{
  std::lock_guard<std::mutex> lock(mutex_);
  const auto now = clock_();
  auto it = sessions_.find(session_id);
  if (it == sessions_.end()) {
    return false;
  }
  if (now - it->second.last_seen > timeout_) {
    ended_.push_back(it->first);
    sessions_.erase(it);
    return false;
  }
  it->second.last_seen = now;
  return true;
}

std::vector<std::string> SessionRegistry::expire()
{
  std::lock_guard<std::mutex> lock(mutex_);
  auto ended = std::move(ended_);
  ended_.clear();
  for (auto & id : expire_locked(clock_())) {
    ended.push_back(std::move(id));
  }
  return ended;
}

std::size_t SessionRegistry::size() const
{
  std::lock_guard<std::mutex> lock(mutex_);
  return sessions_.size();
}

std::vector<std::string> SessionRegistry::expire_locked(std::chrono::steady_clock::time_point now)
{
  std::vector<std::string> expired;
  for (auto it = sessions_.begin(); it != sessions_.end(); ) {
    if (now - it->second.last_seen > timeout_) {
      expired.push_back(it->first);
      it = sessions_.erase(it);
    } else {
      ++it;
    }
  }
  return expired;
}

std::string SessionRegistry::new_id()
{
  char text[33];
  std::snprintf(
    text, sizeof(text), "%016llx%016llx", static_cast<unsigned long long>(random_()),
    static_cast<unsigned long long>(random_()));
  return text;
}

}  // namespace ros2studio_agent
