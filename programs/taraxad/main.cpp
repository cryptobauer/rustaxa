#include <boost/exception/diagnostic_information.hpp>

#include "app/app.hpp"
#ifdef RUSTAXA_ENABLE
#include <pthread.h>
#include <signal.h>

#include <system_error>

#include "app/production_consensus_application.hpp"
#else
#include "cli/config.hpp"
#include "cli/tools.hpp"
#endif
#include "common/config_exception.hpp"
#include "common/init.hpp"
#include "plugin/light.hpp"
#include "plugin/rpc.hpp"

using namespace taraxa;

int main(int argc, char* argv[]) {
#ifdef RUSTAXA_ENABLE
  sigset_t stop_signals;
  sigemptyset(&stop_signals);
  sigaddset(&stop_signals, SIGINT);
  sigaddset(&stop_signals, SIGTERM);
  if (const int error = pthread_sigmask(SIG_BLOCK, &stop_signals, nullptr)) {
    std::cerr << "Cannot block stop signals: " << std::generic_category().message(error) << std::endl;
    return 1;
  }
#endif
  static_init();

#ifndef RUSTAXA_ENABLE
  if (!checkDiskSpace(cli::tools::getTaraxaDataDefaultDir(), 512)) {
    std::cerr << "Insufficient disk space" << std::endl;
    return 1;
  }
#endif
  try {
    {
      auto app = std::make_shared<App>();

#ifdef RUSTAXA_ENABLE
      app->addAvailablePlugin(std::make_shared<plugin::Rpc>(app));
      app->addAvailablePlugin(std::make_shared<plugin::Light>(app));
      if (runNodeCommand(*app, argc, argv)) app->start();
#else
      {
        cli::Config cli_conf;
        app->registerPlugin<plugin::Rpc>(cli_conf);
        app->registerPlugin<plugin::Light>(cli_conf);
        std::vector<const char*> arguments(argv, argv + argc);
        cli_conf.parseCommandLine(argc, arguments.data(), app->registeredPlugins());
        if (cli_conf.nodeConfigured()) {
          for (const auto& plugin : cli_conf.getEnabledPlugins()) app->enablePlugin(plugin);
          app->init(cli_conf);
          app->start();
        }
      }
#endif

      if (app->isStarted()) {
        std::cout << "Taraxa node started" << std::endl;
#ifdef RUSTAXA_ENABLE
        // Consume the stop signal in this thread. App joins native workers here.
        int signal = 0;
        if (const int error = sigwait(&stop_signals, &signal)) {
          throw std::system_error(error, std::generic_category(), "Cannot wait for stop signal");
        }
        app->close();
#else
        // TODO graceful shutdown
        std::mutex mu;
        std::unique_lock l(mu);
        std::condition_variable().wait(l);
#endif
      }
    }
    std::cout << "Taraxa Node exited ..." << std::endl;
    return 0;
  } catch (taraxa::ConfigException const& e) {
    std::cerr << "Configuration exception: " << e.what() << std::endl;
  } catch (...) {
    std::cerr << boost::current_exception_diagnostic_information() << std::endl;
  }
  return 1;
}
