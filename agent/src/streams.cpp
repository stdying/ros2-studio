#include "ros2studio_agent/streams.hpp"

#include <memory>
#include <string>
#include <utility>
#include <vector>

namespace ros2studio_agent
{

namespace
{

template<typename F>
void each(const std::vector<std::shared_ptr<StreamLink>> & links, F && f)
{
  for (const auto & link : links) {
    std::lock_guard<std::mutex> lock(link->mutex);
    if (link->stream != nullptr) {
      f(*link->stream);
    }
  }
}

}  // namespace

uint64_t StreamRegistry::add(const std::string & session_id, std::shared_ptr<StreamLink> link)
{
  std::lock_guard<std::mutex> lock(mutex_);
  const uint64_t id = next_id_++;
  entries_[id] = Entry{session_id, std::move(link)};
  return id;
}

void StreamRegistry::remove(uint64_t id)
{
  std::lock_guard<std::mutex> lock(mutex_);
  entries_.erase(id);
}

std::vector<std::shared_ptr<StreamLink>> StreamRegistry::links(
  const std::function<bool(const Entry &)> & select) const
{
  std::lock_guard<std::mutex> lock(mutex_);
  std::vector<std::shared_ptr<StreamLink>> selected;
  for (const auto & [id, entry] : entries_) {
    if (select(entry)) {
      selected.push_back(entry.link);
    }
  }
  return selected;
}

void StreamRegistry::wake_all()
{
  each(links([](const Entry &) {return true;}), [](Stream & s) {s.wake_locked();});
}

void StreamRegistry::close_session(const std::string & session_id, const grpc::Status & status)
{
  each(
    links([&](const Entry & e) {return e.session_id == session_id;}),
    [&](Stream & s) {s.close_locked(status);});
}

void StreamRegistry::close_all(const grpc::Status & status)
{
  each(links([](const Entry &) {return true;}), [&](Stream & s) {s.close_locked(status);});
}

std::size_t StreamRegistry::size() const
{
  std::lock_guard<std::mutex> lock(mutex_);
  return entries_.size();
}

}  // namespace ros2studio_agent
