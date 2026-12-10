#include "ros2studio_agent/session.hpp"

#include <sys/random.h>

#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace ros2studio_agent
{

std::string session_tag(const std::string & session_id)
{
  // FNV-1a, 32 bits: enough to tell sessions apart in a log, useless to an attacker.
  uint32_t hash = 2166136261u;
  for (const unsigned char c : session_id) {
    hash = (hash ^ c) * 16777619u;
  }
  char text[9];
  std::snprintf(text, sizeof(text), "%08x", static_cast<unsigned>(hash));
  return text;
}

SessionRegistry::SessionRegistry(
  std::size_t max_sessions, std::chrono::milliseconds timeout, Clock clock)
: max_sessions_(max_sessions), timeout_(timeout), clock_(std::move(clock))
{
}

std::optional<std::string> SessionRegistry::open(
  const std::string & client_id, const std::string & previous, bool * replaced)
{
  // Drawn first: when the random source fails (throws), nothing has changed.
  std::string id = new_id();
  std::lock_guard<std::mutex> lock(mutex_);
  const auto now = clock_();
  for (auto & ended : expire_locked(now)) {
    ended_.push_back(std::move(ended));
  }
  if (replaced != nullptr) {
    *replaced = false;
  }
  if (!previous.empty()) {
    const auto it = sessions_.find(previous);
    if (it != sessions_.end() && it->second.client_id == client_id) {
      ended_.push_back(it->first);
      sessions_.erase(it);
      if (replaced != nullptr) {
        *replaced = true;
      }
    }
  }
  if (sessions_.size() >= max_sessions_) {
    return std::nullopt;
  }
  // 128 random bits do not collide in practice; checked anyway.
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
  unsigned char bytes[16];
  std::size_t filled = 0;
  while (filled < sizeof(bytes)) {
    const ssize_t n = getrandom(bytes + filled, sizeof(bytes) - filled, 0);
    if (n < 0) {
      if (errno == EINTR) {
        continue;
      }
      throw std::runtime_error("getrandom failed");
    }
    filled += static_cast<std::size_t>(n);
  }
  char text[33];
  for (std::size_t i = 0; i < sizeof(bytes); ++i) {
    std::snprintf(text + 2 * i, 3, "%02x", bytes[i]);
  }
  return text;
}

}  // namespace ros2studio_agent
