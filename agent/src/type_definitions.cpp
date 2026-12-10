#include "ros2studio_agent/type_definitions.hpp"

#include <cctype>
#include <cstddef>
#include <fstream>
#include <iterator>
#include <optional>
#include <set>
#include <sstream>
#include <string>
#include <utility>
#include <vector>

#include "ament_index_cpp/get_package_prefix.hpp"
#include "ament_index_cpp/get_package_share_directory.hpp"

namespace ros2studio_agent
{

namespace
{

/// Bounds of one definition: dependencies, size of one file, size of the whole text.
constexpr std::size_t kMaxTypes = 256;
constexpr std::size_t kMaxFileBytes = 256 * 1024;
constexpr std::size_t kMaxTextBytes = 1024 * 1024;

/// Precedes each dependency, as rosbag2 writes it.
const char * const kSeparator =
  "\n================================================================================\nMSG: ";

bool is_identifier(const std::string & s)
{
  if (s.empty() || std::isdigit(static_cast<unsigned char>(s[0]))) {
    return false;
  }
  for (const char c : s) {
    if (!std::isalnum(static_cast<unsigned char>(c)) && c != '_') {
      return false;
    }
  }
  return true;
}

bool is_builtin(const std::string & type)
{
  static const std::set<std::string> builtins = {
    "bool", "byte", "char", "float32", "float64", "int8", "uint8", "int16", "uint16", "int32",
    "uint32", "int64", "uint64", "string", "wstring"};
  return builtins.count(type) > 0;
}

std::vector<std::string> split(const std::string & s, char separator)
{
  std::vector<std::string> parts;
  std::string::size_type start = 0;
  while (true) {
    const auto end = s.find(separator, start);
    parts.push_back(s.substr(start, end - start));
    if (end == std::string::npos) {
      return parts;
    }
    start = end + 1;
  }
}

std::optional<std::string> ament_share_directory(const std::string & package)
{
  try {
    return ament_index_cpp::get_package_share_directory(package);
  } catch (const ament_index_cpp::PackageNotFoundError &) {
    return std::nullopt;
  }
}

}  // namespace

std::optional<InterfaceName> parse_interface_name(const std::string & type)
{
  const auto parts = split(type, '/');
  InterfaceName name;
  if (parts.size() == 2) {
    name = InterfaceName{parts[0], "msg", parts[1]};
  } else if (parts.size() == 3) {
    name = InterfaceName{parts[0], parts[1], parts[2]};
  } else {
    return std::nullopt;
  }
  if (!is_identifier(name.package) || !is_identifier(name.name) ||
    (name.kind != "msg" && name.kind != "srv" && name.kind != "action"))
  {
    return std::nullopt;
  }
  return name;
}

std::optional<std::vector<std::string>> field_types(
  const std::string & text, const std::string & package)
{
  std::vector<std::string> types;
  std::set<std::string> seen;
  std::istringstream lines(text);
  std::string line;
  while (std::getline(lines, line)) {
    std::istringstream words(line);
    std::string type;
    if (!(words >> type) || type[0] == '#') {
      continue;
    }
    // Array suffix ("[]", "[3]", "[<=3]") and string bound ("string<=8").
    type = type.substr(0, type.find('['));
    type = type.substr(0, type.find("<="));
    if (is_builtin(type)) {
      continue;
    }
    std::string full;
    if (type.find('/') == std::string::npos) {
      if (!is_identifier(type)) {
        return std::nullopt;
      }
      full = package + "/" + type;
    } else {
      const auto name = parse_interface_name(type);
      if (!name || name->kind != "msg") {
        return std::nullopt;
      }
      full = name->package + "/" + name->name;
    }
    if (seen.insert(full).second) {
      types.push_back(full);
    }
  }
  return types;
}

TypeDefinitions::TypeDefinitions(ShareDirectory share_directory, std::size_t max_cached)
: share_directory_(share_directory ? std::move(share_directory) : ament_share_directory),
  max_cached_(max_cached)
{
}

std::optional<v1::TypeDefinition> TypeDefinitions::get(const std::string & type)
{
  const auto name = parse_interface_name(type);
  if (!name || name->kind != "msg") {
    return std::nullopt;
  }
  const std::string key = name->full();
  {
    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = cache_.find(key);
    if (it != cache_.end()) {
      return it->second;
    }
  }
  // Loaded without the lock: two threads may load the same type, with the same result.
  auto definition = load(*name);
  if (definition) {
    std::lock_guard<std::mutex> lock(mutex_);
    if (cache_.size() >= max_cached_) {
      cache_.clear();
    }
    cache_[key] = *definition;
  }
  return definition;
}

std::optional<v1::TypeDefinition> TypeDefinitions::load(const InterfaceName & name) const
{
  auto text = read_msg(name.package, name.name);
  if (!text) {
    return std::nullopt;
  }
  // Breadth first from the root, each type once.
  std::vector<std::string> pending{name.package + "/" + name.name};
  std::set<std::string> seen{pending.front()};
  std::vector<std::string> texts{*text};
  for (std::size_t i = 0; i < pending.size(); ++i) {
    const auto & current = pending[i];
    const auto package = current.substr(0, current.find('/'));
    const auto deps = field_types(texts[i], package);
    if (!deps) {
      return std::nullopt;
    }
    for (const auto & dep : *deps) {
      if (!seen.insert(dep).second) {
        continue;
      }
      if (pending.size() >= kMaxTypes) {
        return std::nullopt;
      }
      const auto slash = dep.find('/');
      auto dep_text = read_msg(dep.substr(0, slash), dep.substr(slash + 1));
      if (!dep_text) {
        return std::nullopt;
      }
      pending.push_back(dep);
      texts.push_back(std::move(*dep_text));
    }
  }

  std::string full = texts[0];
  for (std::size_t i = 1; i < pending.size(); ++i) {
    full += kSeparator + pending[i] + "\n" + texts[i];
    if (full.size() > kMaxTextBytes) {
      return std::nullopt;
    }
  }
  v1::TypeDefinition definition;
  definition.set_type(name.full());
  definition.set_encoding("ros2msg");
  definition.set_text(std::move(full));
  return definition;
}

std::optional<std::string> TypeDefinitions::read_msg(
  const std::string & package, const std::string & name) const
{
  if (!is_identifier(package) || !is_identifier(name)) {
    return std::nullopt;
  }
  const auto share = share_directory_(package);
  if (!share) {
    return std::nullopt;
  }
  std::ifstream file(*share + "/msg/" + name + ".msg", std::ios::binary);
  if (!file) {
    return std::nullopt;
  }
  std::string text;
  char buffer[4096];
  while (file.read(buffer, sizeof(buffer)) || file.gcount() > 0) {
    text.append(buffer, static_cast<std::size_t>(file.gcount()));
    if (text.size() > kMaxFileBytes) {
      return std::nullopt;
    }
  }
  return text;
}

}  // namespace ros2studio_agent
