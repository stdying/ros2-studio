// Full type definitions from the ament index of the Agent's ROS environment (spec §6.3,
// §6.8): the `.msg` text of a type followed by the texts of all types it depends on, in the
// MCAP `ros2msg` layout, joined exactly as rosbag2 joins it (dependency order aside).

#ifndef ROS2STUDIO_AGENT__TYPE_DEFINITIONS_HPP_
#define ROS2STUDIO_AGENT__TYPE_DEFINITIONS_HPP_

#include <cstddef>
#include <functional>
#include <map>
#include <mutex>
#include <optional>
#include <string>
#include <vector>

#include "ros2studio/agent/v1/subscribe.pb.h"

namespace ros2studio_agent
{

namespace v1 = ::ros2studio::agent::v1;

/// `package/kind/Name` with identifiers only, e.g. sensor_msgs/msg/LaserScan.
struct InterfaceName
{
  std::string package;
  /// "msg", "srv" or "action".
  std::string kind;
  std::string name;

  std::string full() const {return package + "/" + kind + "/" + name;}
};

/// Parses "package/kind/Name", or "package/Name" (kind "msg"). Identifiers are letters,
/// digits and underscores, so a name never leads outside the package's share directory.
std::optional<InterfaceName> parse_interface_name(const std::string & type);

/// The message types the fields of `.msg` text refer to, as "package/Name" in order of first
/// use; unqualified names belong to `package`. nullopt when a field type is malformed.
std::optional<std::vector<std::string>> field_types(
  const std::string & text, const std::string & package);

/// Resolves and caches definitions. Thread-safe.
class TypeDefinitions
{
public:
  /// The share directory of an installed package; nullopt when it is not installed.
  using ShareDirectory = std::function<std::optional<std::string>(const std::string & package)>;

  /// Looks packages up in the ament index (AMENT_PREFIX_PATH) by default.
  explicit TypeDefinitions(ShareDirectory share_directory = {}, std::size_t max_cached = 1024);

  /// The definition of a message type (`package/msg/Name` or `package/Name`) with all its
  /// dependencies; nullopt when the type or one of its dependencies has no `.msg` file
  /// (also for services, actions and the types derived from them).
  std::optional<v1::TypeDefinition> get(const std::string & type);

private:
  std::optional<v1::TypeDefinition> load(const InterfaceName & name) const;
  std::optional<std::string> read_msg(const std::string & package, const std::string & name) const;

  const ShareDirectory share_directory_;
  const std::size_t max_cached_;
  std::mutex mutex_;
  /// Only found definitions: a package installed later is picked up on the next request.
  std::map<std::string, v1::TypeDefinition> cache_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__TYPE_DEFINITIONS_HPP_
