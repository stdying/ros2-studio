// Type definitions from the ament index (task P2-03, spec §6.8): names, dependencies, the
// rosbag2 layout, and the definitions of installed types including one the Agent is not
// built with.

#include <gtest/gtest.h>

#include <unistd.h>

#include <filesystem>
#include <fstream>
#include <map>
#include <optional>
#include <set>
#include <string>
#include <vector>

#include "rosbag2_cpp/message_definitions/local_message_definition_source.hpp"
#include "ros2studio_agent/type_definitions.hpp"

namespace fs = std::filesystem;
using ros2studio_agent::field_types;
using ros2studio_agent::parse_interface_name;
using ros2studio_agent::TypeDefinitions;

namespace
{

const std::string kSeparator =
  "\n================================================================================\nMSG: ";

/// Packages with `.msg` files in a temporary directory.
class FakeIndex
{
public:
  FakeIndex()
  : root_(fs::temp_directory_path() / ("type_definitions_" + std::to_string(getpid())))
  {
    fs::remove_all(root_);
  }
  ~FakeIndex() {fs::remove_all(root_);}

  void add(const std::string & package, const std::string & name, const std::string & text)
  {
    fs::create_directories(root_ / package / "msg");
    std::ofstream(root_ / package / "msg" / (name + ".msg")) << text;
  }
  void remove(const std::string & package, const std::string & name)
  {
    fs::remove(root_ / package / "msg" / (name + ".msg"));
  }

  TypeDefinitions::ShareDirectory lookup() const
  {
    return [root = root_](const std::string & package) -> std::optional<std::string> {
             if (!fs::is_directory(root / package)) {
               return std::nullopt;
             }
             return (root / package).string();
           };
  }

private:
  fs::path root_;
};

/// The root text and the dependencies (name -> text) of a full definition.
struct Segments
{
  std::string root;
  std::map<std::string, std::string> deps;
};

Segments segments(const std::string & text)
{
  Segments s;
  auto at = text.find(kSeparator);
  s.root = text.substr(0, at);
  while (at != std::string::npos) {
    const auto start = at + kSeparator.size();
    at = text.find(kSeparator, start);
    const auto segment = text.substr(start, at == std::string::npos ? at : at - start);
    const auto line_end = segment.find('\n');
    s.deps[segment.substr(0, line_end)] = segment.substr(line_end + 1);
  }
  return s;
}

}  // namespace

TEST(TypeNames, AcceptOnlyIdentifiers)
{
  const auto full = parse_interface_name("sensor_msgs/msg/LaserScan");
  ASSERT_TRUE(full);
  EXPECT_EQ(full->package, "sensor_msgs");
  EXPECT_EQ(full->kind, "msg");
  EXPECT_EQ(full->name, "LaserScan");
  EXPECT_EQ(parse_interface_name("std_msgs/Header")->full(), "std_msgs/msg/Header");
  EXPECT_EQ(parse_interface_name("pkg/srv/Call_Request")->kind, "srv");
  EXPECT_EQ(parse_interface_name("pkg/action/Do_FeedbackMessage")->kind, "action");
  for (const char * bad : {"", "Header", "a/b/c/d", "pkg/foo/X", "../pkg/msg/X", "pkg/msg/..",
      "pkg/msg/../../../etc/passwd", "pkg//X", "pkg/msg/X.msg", "pkg/msg/X Y", "1pkg/msg/X"})
  {
    EXPECT_FALSE(parse_interface_name(bad)) << bad;
  }
}

TEST(TypeNames, FieldTypesFollowTheMsgGrammar)
{
  const auto types = field_types(
    "# comment with Fake/Type\n"
    "  \n"
    "int32 X=1  # constant\n"
    "string S=\"x y\"\n"
    "std_msgs/Header header\n"
    "Item[] items\n"
    "Item[<=3] few\n"
    "geometry_msgs/msg/Point32[2] corners\n"
    "string<=16 name \"unnamed\"\n"
    "wstring[<=2] wide\n"
    "builtin_interfaces/Time stamp # trailing\n"
    "std_msgs/Header again\n",
    "pkg");
  ASSERT_TRUE(types);
  EXPECT_EQ(
    *types, (std::vector<std::string>{"std_msgs/Header", "pkg/Item", "geometry_msgs/Point32",
      "builtin_interfaces/Time"}));
  EXPECT_FALSE(field_types("../evil x\n", "pkg"));
  EXPECT_FALSE(field_types("pkg/srv/X x\n", "pkg"));
}

TEST(TypeDefinitionsFromFiles, JoinDependenciesLikeRosbag2)
{
  FakeIndex index;
  index.add("pkg", "Root", "# root\nOther o\nlib/Leaf a\nlib/Leaf b\n");
  index.add("pkg", "Other", "lib/Leaf[] leaves\nint8 x");  // no final newline
  index.add("lib", "Leaf", "float64 v\n");
  TypeDefinitions types(index.lookup());
  const auto definition = types.get("pkg/msg/Root");
  ASSERT_TRUE(definition);
  EXPECT_EQ(definition->type(), "pkg/msg/Root");
  EXPECT_EQ(definition->encoding(), "ros2msg");
  // Breadth first, each type once.
  EXPECT_EQ(
    definition->text(),
    "# root\nOther o\nlib/Leaf a\nlib/Leaf b\n" + kSeparator +
    "pkg/Other\nlib/Leaf[] leaves\nint8 x" +
    kSeparator + "lib/Leaf\nfloat64 v\n");
  // The short form names the same type.
  EXPECT_EQ(types.get("pkg/Root")->text(), definition->text());
}

TEST(TypeDefinitionsFromFiles, MissingTypesAndDependenciesAreNotFound)
{
  FakeIndex index;
  index.add("pkg", "Root", "lib/Leaf a\n");
  index.add("pkg", "Bad", "pkg/srv/X x\n");
  TypeDefinitions types(index.lookup());
  EXPECT_FALSE(types.get("pkg/msg/Root"));  // lib is not installed
  EXPECT_FALSE(types.get("pkg/msg/Nothing"));
  EXPECT_FALSE(types.get("nopkg/msg/Root"));
  EXPECT_FALSE(types.get("pkg/msg/Bad"));
  EXPECT_FALSE(types.get("pkg/srv/Root"));
  EXPECT_FALSE(types.get("pkg/msg/../Root"));
  // Found once installed: misses are not cached.
  index.add("lib", "Leaf", "float64 v\n");
  EXPECT_TRUE(types.get("pkg/msg/Root"));
}

TEST(TypeDefinitionsFromFiles, FoundDefinitionsAreCached)
{
  FakeIndex index;
  index.add("pkg", "Root", "int8 x\n");
  TypeDefinitions types(index.lookup(), 1);
  ASSERT_TRUE(types.get("pkg/msg/Root"));
  index.remove("pkg", "Root");
  EXPECT_TRUE(types.get("pkg/msg/Root"));
  // The bounded cache forgets old entries.
  index.add("pkg", "Other", "int8 y\n");
  ASSERT_TRUE(types.get("pkg/msg/Other"));
  EXPECT_FALSE(types.get("pkg/msg/Root"));
}

TEST(TypeDefinitionsFromFiles, DependencyCyclesEnd)
{
  FakeIndex index;
  index.add("pkg", "A", "B[] b\n");
  index.add("pkg", "B", "A[] a\n");
  TypeDefinitions types(index.lookup());
  const auto definition = types.get("pkg/msg/A");
  ASSERT_TRUE(definition);
  EXPECT_EQ(definition->text(), "B[] b\n" + kSeparator + "pkg/B\nA[] a\n");
}

// The installed types of the ROS environment, compared with what rosbag2 writes into MCAP
// schemas for them: the same root text and the same dependencies (rosbag2's order differs).
TEST(TypeDefinitionsFromAmentIndex, MatchRosbag2)
{
  TypeDefinitions types;
  rosbag2_cpp::LocalMessageDefinitionSource rosbag2;
  for (const char * type : {"std_msgs/msg/String", "sensor_msgs/msg/LaserScan",
      "geometry_msgs/msg/PoseStamped", "ros2studio_agent_test_msgs/msg/Custom"})
  {
    const auto definition = types.get(type);
    ASSERT_TRUE(definition) << type;
    const auto expected = rosbag2.get_full_text(type);
    EXPECT_EQ(expected.encoding, "ros2msg");
    const auto ours = segments(definition->text());
    const auto theirs = segments(expected.encoded_message_definition);
    EXPECT_EQ(ours.root, theirs.root) << type;
    EXPECT_EQ(ours.deps, theirs.deps) << type;
  }
}

TEST(TypeDefinitionsFromAmentIndex, CustomTypeWithItsDependencies)
{
  TypeDefinitions types;
  const auto definition = types.get("ros2studio_agent_test_msgs/msg/Custom");
  ASSERT_TRUE(definition);
  const auto s = segments(definition->text());
  EXPECT_NE(s.root.find("Item[<=3] bounded_items"), std::string::npos);
  std::set<std::string> deps;
  for (const auto & [name, text] : s.deps) {
    deps.insert(name);
  }
  EXPECT_EQ(
    deps, (std::set<std::string>{"std_msgs/Header", "builtin_interfaces/Time",
      "ros2studio_agent_test_msgs/Item", "geometry_msgs/Point32"}));
}

TEST(TypeDefinitionsFromAmentIndex, NotInstalledOrNotAMessage)
{
  TypeDefinitions types;
  EXPECT_FALSE(types.get("no_such_package/msg/Thing"));
  EXPECT_FALSE(types.get("std_msgs/msg/NoSuchType"));
  // Services, actions and their derived types have no .msg file; rosbag2 has no
  // definition for them either.
  EXPECT_FALSE(types.get("rcl_interfaces/srv/ListParameters"));
  EXPECT_FALSE(types.get("tf2_msgs/action/LookupTransform_FeedbackMessage"));
}
