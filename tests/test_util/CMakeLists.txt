set(HEADERS
  include/test_util/node_dag_creation_fixture.hpp
  include/test_util/samples.hpp
  include/test_util/test_util.hpp
)

set(SOURCES
    src/app_nodes.cpp
    src/samples.cpp
    src/test_util.cpp
)

# The manager-shaped DAG construction fixture is pure-C++ reference coverage.
# Rust-mode fixtures exercise the native root through tests/rust/consensus.
if(NOT RUSTAXA_ENABLE)
  list(APPEND SOURCES src/node_dag_creation_fixture.cpp)
endif()

# Configure file with version
add_library(test_util ${SOURCES} ${HEADERS})
target_include_directories(test_util PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/include)
target_link_libraries(test_util PUBLIC app core_libs gtest::gtest)

if(RUSTAXA_ENABLE)
  set(fixture_dir "${PROJECT_SOURCE_DIR}/tests/rust/consensus")
  add_library(configuration_fixture STATIC
      "${fixture_dir}/configuration_fixture.cpp"
      "${fixture_dir}/native_config_projection.cpp")
  rustaxa_use_fixture(configuration_fixture)
  target_include_directories(configuration_fixture PUBLIC "${fixture_dir}")
  target_link_libraries(configuration_fixture PUBLIC app)
  target_link_libraries(test_util PUBLIC configuration_fixture)
endif()

install(TARGETS common
    ARCHIVE  DESTINATION ${CMAKE_INSTALL_LIBDIR}
    LIBRARY  DESTINATION ${CMAKE_INSTALL_LIBDIR}
)
