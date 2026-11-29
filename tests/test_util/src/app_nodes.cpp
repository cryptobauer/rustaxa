#include "test_util/test_util.hpp"

#include "app/app.hpp"
#include "plugin/light.hpp"
#include "plugin/rpc.hpp"
#ifdef RUSTAXA_ENABLE
#include "configuration_fixture.hpp"
#endif

namespace taraxa {
std::shared_ptr<AppBase> NodesTest::create_node(TestConfig& cfg, bool start) {
  auto app = std::make_shared<App>();

  app->registerPlugin<plugin::Rpc>(cfg);
  app->registerPlugin<plugin::Light>(cfg);

  if (cfg.nodeConfigured()) {
    for (const auto& plugin : cfg.getEnabledPlugins()) {
      app->enablePlugin(plugin);
    }
#ifdef RUSTAXA_ENABLE
    initializeFixtureApp(*app, cfg);
#else
    app->init(cfg);
#endif
  }
  if (start) {
    app->start();
  }
  return app;
}

std::vector<TestConfig> NodesTest::make_test_cfgs(const std::vector<FullNodeConfig>& cfgs) {
  std::vector<TestConfig> test_cfgs;
  for (const auto& cfg : cfgs) {
    test_cfgs.emplace_back(cfg);
  }
  return test_cfgs;
}

std::shared_ptr<AppBase> NodesTest::create_node(const FullNodeConfig& cfg, bool start) {
  TestConfig test_cfg(cfg);
  return create_node(test_cfg, start);
}

std::vector<std::shared_ptr<AppBase>> NodesTest::create_nodes(uint count, bool start) {
  auto cfgs = make_node_cfgs(count);
  return create_nodes(cfgs, start);
}

std::vector<std::shared_ptr<AppBase>> NodesTest::create_nodes(std::vector<TestConfig>& cfgs, bool start) {
  auto node_count = cfgs.size();
  std::vector<std::shared_ptr<AppBase>> nodes;
  for (uint j = 0; j < node_count; ++j) {
    nodes.emplace_back(create_node(cfgs[j], start));
  }
  return nodes;
}

std::vector<std::shared_ptr<AppBase>> NodesTest::create_nodes(const std::vector<FullNodeConfig>& cfgs, bool start) {
  auto test_cfgs = make_test_cfgs(cfgs);
  return create_nodes(test_cfgs, start);
}

std::vector<std::shared_ptr<AppBase>> NodesTest::launch_nodes(std::vector<taraxa::TestConfig>& cfgs) {
  constexpr auto RETRY_COUNT = 4;
  auto node_count = cfgs.size();
  for (auto i = RETRY_COUNT;; --i) {
    auto nodes = create_nodes(cfgs, true);
    if (node_count == 1) {
      return nodes;
    }
    if (wait_connect(nodes)) {
      std::cout << "Nodes connected and initial status packets passed" << std::endl;
      return nodes;
    }

    if (i == 0) {
      EXPECT_TRUE(false) << "nodes didn't connect properly";
      return nodes;
    }
  }
}

std::vector<std::shared_ptr<AppBase>> NodesTest::launch_nodes(const std::vector<taraxa::FullNodeConfig>& cfgs) {
  auto test_cfgs = make_test_cfgs(cfgs);
  return launch_nodes(test_cfgs);
}

}  // namespace taraxa
