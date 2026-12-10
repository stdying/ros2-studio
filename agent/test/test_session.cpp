#include <gtest/gtest.h>

#include <algorithm>
#include <chrono>
#include <set>
#include <string>
#include <vector>

#include "ros2studio_agent/session.hpp"

using std::chrono::milliseconds;
using std::chrono::steady_clock;

class Sessions : public ::testing::Test
{
protected:
  steady_clock::time_point now{};
  ros2studio_agent::SessionRegistry sessions{2, milliseconds(3000), [this]() {return now;}};
};

TEST_F(Sessions, OpensDistinctSessionsUpToTheLimit)
{
  const auto a = sessions.open("client-a");
  const auto b = sessions.open("client-b");
  ASSERT_TRUE(a && b);
  EXPECT_NE(*a, *b);
  EXPECT_EQ(a->size(), 32u);
  EXPECT_FALSE(sessions.open("client-c"));
  EXPECT_EQ(sessions.size(), 2u);
}

TEST_F(Sessions, TouchKeepsASessionAlive)
{
  const auto id = *sessions.open("c");
  now += milliseconds(2500);
  EXPECT_TRUE(sessions.touch(id));
  now += milliseconds(2500);
  EXPECT_TRUE(sessions.touch(id));
  EXPECT_FALSE(sessions.touch("unknown"));
}

TEST_F(Sessions, ExpiresAfterTheTimeout)
{
  const auto id = *sessions.open("c");
  now += milliseconds(3001);
  EXPECT_FALSE(sessions.touch(id));
  EXPECT_EQ(sessions.size(), 0u);
}

TEST_F(Sessions, ExpireReportsAndFreesSlots)
{
  const auto old_id = *sessions.open("old");
  now += milliseconds(2000);
  const auto fresh_id = *sessions.open("fresh");
  now += milliseconds(1500);
  const auto expired = sessions.expire();
  ASSERT_EQ(expired.size(), 1u);
  EXPECT_EQ(expired[0], old_id);
  EXPECT_TRUE(sessions.touch(fresh_id));
  // The expired slot is free again; open() also expires lazily.
  EXPECT_TRUE(sessions.open("next"));
  now += milliseconds(3001);
  EXPECT_TRUE(sessions.open("after"));
  EXPECT_EQ(sessions.size(), 1u);
}

TEST_F(Sessions, ExpireAlsoReportsSessionsEndedLazily)
{
  const auto by_touch = *sessions.open("a");
  const auto by_open = *sessions.open("b");
  now += milliseconds(3001);
  EXPECT_FALSE(sessions.touch(by_touch));
  // open() removes `by_open` to make room.
  const auto fresh = *sessions.open("c");
  auto ended = sessions.expire();
  std::sort(ended.begin(), ended.end());
  std::vector<std::string> expected{by_touch, by_open};
  std::sort(expected.begin(), expected.end());
  EXPECT_EQ(ended, expected);
  EXPECT_TRUE(sessions.expire().empty());
  EXPECT_TRUE(sessions.touch(fresh));
}

TEST(SessionIds, AreUnpredictableHex)
{
  ros2studio_agent::SessionRegistry sessions{1000, milliseconds(1000)};
  std::set<std::string> ids;
  for (int i = 0; i < 1000; ++i) {
    const auto id = *sessions.open("c");
    EXPECT_EQ(id.find_first_not_of("0123456789abcdef"), std::string::npos);
    ids.insert(id);
  }
  EXPECT_EQ(ids.size(), 1000u);
}

// A client that reconnects names its previous session: its slot is free at once and the
// session is reported as ended (its streams close). Only the same client may do that.
TEST_F(Sessions, AReconnectingClientReplacesItsPreviousSession)
{
  const auto a = sessions.open("client-a");
  const auto b = sessions.open("client-b");
  ASSERT_TRUE(a && b);
  bool replaced = true;
  EXPECT_FALSE(sessions.open("client-c", *a, &replaced));
  EXPECT_FALSE(replaced);
  const auto again = sessions.open("client-a", *a, &replaced);
  ASSERT_TRUE(again);
  EXPECT_TRUE(replaced);
  EXPECT_NE(*again, *a);
  EXPECT_FALSE(sessions.touch(*a));
  EXPECT_TRUE(sessions.touch(*b));
  EXPECT_EQ(sessions.expire(), (std::vector<std::string>{*a}));
  // An unknown previous session is ignored.
  now += milliseconds(3001);
  EXPECT_TRUE(sessions.open("client-a", "0123"));
}

TEST(SessionTags, AreShortAndStable)
{
  const std::string id = "0123456789abcdef0123456789abcdef";
  const auto tag = ros2studio_agent::session_tag(id);
  EXPECT_EQ(tag.size(), 8u);
  EXPECT_EQ(tag, ros2studio_agent::session_tag(id));
  EXPECT_NE(tag, ros2studio_agent::session_tag("0123456789abcdef0123456789abcdee"));
  EXPECT_EQ(id.find(tag), std::string::npos);
}
