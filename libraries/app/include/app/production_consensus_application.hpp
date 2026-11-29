#pragma once
#ifdef RUSTAXA_ENABLE
#include "rust/cxx.h"
namespace rustaxa {
struct HostStartup;
}  // namespace rustaxa

namespace taraxa {
class App;

// Execute a Rust command. Return true when App is ready to start its services.
bool runNodeCommand(App& app, int argc, char* argv[]);
rust::Box<rustaxa::HostStartup> selectExistingTomlNode(int argc, char* argv[]);
void initializeExistingTomlNode(App& app, rustaxa::HostStartup& selected);

}  // namespace taraxa
#endif
