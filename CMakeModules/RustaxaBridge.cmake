if(TARGET rustaxa-bridge)
    return()
endif()

find_program(CARGO_EXE NAMES cargo REQUIRED)
find_package(RocksDB REQUIRED)
find_package(Boost 1.87.0 EXACT CONFIG REQUIRED)
file(GENERATE OUTPUT "${PROJECT_BINARY_DIR}/rust/boost-include-dirs.txt" CONTENT "${Boost_INCLUDE_DIRS}")

get_target_property(RUSTAXA_ROCKSDB_INCLUDE_DIRS RocksDB::rocksdb INTERFACE_INCLUDE_DIRECTORIES)
get_target_property(RUSTAXA_ROCKSDB_LIB_DIRS RocksDB::rocksdb INTERFACE_LINK_DIRECTORIES)
if(NOT RUSTAXA_ROCKSDB_INCLUDE_DIRS)
    set(RUSTAXA_ROCKSDB_INCLUDE_DIRS "${RocksDB_INCLUDE_DIRS}")
endif()
if(NOT RUSTAXA_ROCKSDB_LIB_DIRS)
    get_target_property(RUSTAXA_ROCKSDB_LOCATION_RELEASE RocksDB::rocksdb IMPORTED_LOCATION_RELEASE)
    get_target_property(RUSTAXA_ROCKSDB_LOCATION RocksDB::rocksdb IMPORTED_LOCATION)
    if(RUSTAXA_ROCKSDB_LOCATION_RELEASE)
        get_filename_component(RUSTAXA_ROCKSDB_LIB_DIRS "${RUSTAXA_ROCKSDB_LOCATION_RELEASE}" DIRECTORY)
    elseif(RUSTAXA_ROCKSDB_LOCATION)
        get_filename_component(RUSTAXA_ROCKSDB_LIB_DIRS "${RUSTAXA_ROCKSDB_LOCATION}" DIRECTORY)
    else()
        set(RUSTAXA_ROCKSDB_LIB_DIRS "")
    endif()
endif()
if(NOT RUSTAXA_ROCKSDB_LIB_DIRS)
    foreach(ROCKSDB_INCLUDE_DIR IN LISTS RUSTAXA_ROCKSDB_INCLUDE_DIRS)
        get_filename_component(ROCKSDB_PACKAGE_DIR "${ROCKSDB_INCLUDE_DIR}" DIRECTORY)
        if(EXISTS "${ROCKSDB_PACKAGE_DIR}/lib/${CMAKE_STATIC_LIBRARY_PREFIX}rocksdb${CMAKE_STATIC_LIBRARY_SUFFIX}")
            set(RUSTAXA_ROCKSDB_LIB_DIRS "${ROCKSDB_PACKAGE_DIR}/lib")
            break()
        endif()
    endforeach()
endif()
if(NOT RUSTAXA_ROCKSDB_INCLUDE_DIRS OR NOT RUSTAXA_ROCKSDB_LIB_DIRS)
    message(FATAL_ERROR "Rustaxa requires the headers and library of the configured RocksDB package")
endif()

set(RUST_ROOT "${PROJECT_SOURCE_DIR}/rust")
set(RUST_TARGET_DIR "${PROJECT_BINARY_DIR}/rust/target")
set(BRIDGE_INCLUDE_DIR "${PROJECT_BINARY_DIR}/rust_bridge_include")

file(MAKE_DIRECTORY "${BRIDGE_INCLUDE_DIR}/rustaxa-bridge")

if(CMAKE_BUILD_TYPE STREQUAL "Debug")
    set(CARGO_MODE_ARGS "")
    set(RUST_LIB_DIR "${RUST_TARGET_DIR}/debug")
else()
    set(CARGO_MODE_ARGS "--release")
    set(RUST_LIB_DIR "${RUST_TARGET_DIR}/release")
endif()

# CXX headers depend on Cargo features. Keep the two generated trees isolated
# so a cached Cargo build cannot leave headers from the other composition.
set(RUST_LIB_NAME "${CMAKE_STATIC_LIBRARY_PREFIX}rustaxa_bridge${CMAKE_STATIC_LIBRARY_SUFFIX}")
set(RUST_FIXTURE_TARGET_DIR "${PROJECT_BINARY_DIR}/rust/fixture-target")
get_filename_component(RUST_PROFILE "${RUST_LIB_DIR}" NAME)
set(RUST_LIB "${RUST_LIB_DIR}/${RUST_LIB_NAME}")
set(RUST_FIXTURE_LIB "${RUST_FIXTURE_TARGET_DIR}/${RUST_PROFILE}/${RUST_LIB_NAME}")
set(RUST_APPLICATION_HOST_LIB "${RUST_LIB_DIR}/${CMAKE_STATIC_LIBRARY_PREFIX}rustaxa_application_host_bridge${CMAKE_STATIC_LIBRARY_SUFFIX}")
set(FIXTURE_INCLUDE_DIR "${PROJECT_BINARY_DIR}/rust_fixture_include")
file(MAKE_DIRECTORY "${FIXTURE_INCLUDE_DIR}")
set(cargo_environment
    "RUSTAXA_BOOST_INCLUDE_DIRS=${Boost_INCLUDE_DIRS}"
    "CC=${CMAKE_C_COMPILER}"
    "CXX=${CMAKE_CXX_COMPILER}"
    "ROCKSDB_INCLUDE_DIR=${RUSTAXA_ROCKSDB_INCLUDE_DIRS}"
    "ROCKSDB_LIB_DIR=${RUSTAXA_ROCKSDB_LIB_DIRS}"
    "ROCKSDB_STATIC=1"
    "TARAXA_VRF_LIB_DIR=${PROJECT_BINARY_DIR}/deps/taraxa-vrf/lib")
set(cargo_build "${CARGO_EXE}" build --locked ${CARGO_MODE_ARGS} -p rustaxa-bridge)

add_custom_target(rust-workspace-build ALL
    COMMAND ${CMAKE_COMMAND} -E env ${cargo_environment}
        "RUSTAXA_APPLICATION_HOST_BRIDGE_OUT=${RUST_APPLICATION_HOST_LIB}" ${cargo_build} --target-dir "${RUST_TARGET_DIR}"
    COMMAND ${CMAKE_COMMAND} -DTARGET_DIR=${RUST_TARGET_DIR} -DINCLUDE_DIR=${BRIDGE_INCLUDE_DIR}
        -P "${PROJECT_SOURCE_DIR}/CMakeModules/SyncRustaxaBridgeHeaders.cmake"
    WORKING_DIRECTORY "${RUST_ROOT}"
    BYPRODUCTS "${RUST_LIB}" "${RUST_APPLICATION_HOST_LIB}"
    VERBATIM)
if(TARGET vrf_lib_submodule)
    add_dependencies(rust-workspace-build vrf_lib_submodule)
endif()

add_custom_target(rust-fixture-build
    COMMAND ${CMAKE_COMMAND} -E env ${cargo_environment} ${cargo_build} --features production_integration_test --target-dir "${RUST_FIXTURE_TARGET_DIR}"
    COMMAND ${CMAKE_COMMAND} -DTARGET_DIR=${RUST_FIXTURE_TARGET_DIR} -DINCLUDE_DIR=${FIXTURE_INCLUDE_DIR}
        -DFIXTURE=ON -P "${PROJECT_SOURCE_DIR}/CMakeModules/SyncRustaxaBridgeHeaders.cmake"
    WORKING_DIRECTORY "${RUST_ROOT}"
    BYPRODUCTS "${RUST_FIXTURE_LIB}"
    VERBATIM)
add_dependencies(rust-fixture-build rust-workspace-build)

add_library(rustaxa-node-archive STATIC IMPORTED GLOBAL)
set_target_properties(rustaxa-node-archive PROPERTIES IMPORTED_LOCATION "${RUST_LIB}")
add_library(rustaxa-fixture-archive STATIC IMPORTED GLOBAL)
set_target_properties(rustaxa-fixture-archive PROPERTIES IMPORTED_LOCATION "${RUST_FIXTURE_LIB}")

# Both archives have the same public production ABI. The final executable selects
# one archive for its entire dependency graph, including static C++ libraries.
add_library(rustaxa-bridge INTERFACE)
add_dependencies(rustaxa-bridge rust-workspace-build)
target_link_libraries(rustaxa-bridge INTERFACE
    "$<IF:$<BOOL:$<TARGET_PROPERTY:RUSTAXA_FIXTURE>>,rustaxa-fixture-archive,rustaxa-node-archive>")

function(rustaxa_use_fixture target)
    add_dependencies(${target} rust-fixture-build)
    set_property(TARGET ${target} PROPERTY RUSTAXA_FIXTURE ON)
    target_include_directories(${target} BEFORE PRIVATE "${FIXTURE_INCLUDE_DIR}" "${PROJECT_SOURCE_DIR}/tests/rust/consensus")
endfunction()

add_library(rustaxa-application-host-bridge STATIC IMPORTED GLOBAL)
add_dependencies(rustaxa-application-host-bridge rust-workspace-build)

set(RUSTAXA_BRIDGE_LINK_LIBRARIES
    gmp::gmp
    mpfr::mpfr
)

if(UNIX AND NOT APPLE)
    list(APPEND RUSTAXA_BRIDGE_LINK_LIBRARIES pthread dl)
elseif(APPLE)
    list(APPEND RUSTAXA_BRIDGE_LINK_LIBRARIES pthread)
endif()

target_include_directories(rustaxa-bridge INTERFACE
    "${BRIDGE_INCLUDE_DIR}" "${PROJECT_SOURCE_DIR}/libraries/core_libs/consensus/include")
# Each Rust archive includes GMP objects. Link the selected archive before
# Conan GMP to avoid duplicate definitions of its assembly entry points.
set_target_properties(rustaxa-node-archive rustaxa-fixture-archive PROPERTIES
    INTERFACE_LINK_LIBRARIES "${RUSTAXA_BRIDGE_LINK_LIBRARIES}")

set_target_properties(rustaxa-application-host-bridge PROPERTIES
    IMPORTED_LOCATION "${RUST_APPLICATION_HOST_LIB}"
    INTERFACE_INCLUDE_DIRECTORIES "${BRIDGE_INCLUDE_DIR}"
    INTERFACE_LINK_LIBRARIES "rustaxa-bridge"
)

# The CXX callbacks live in the application-host archive, but Rust codegen can
# still place unused host-adapter functions in a base-staticlib CGU selected by
# a leaf bridge call. Discard those unreferenced function sections so Unix leaf
# consumers do not acquire application-host symbol requirements.
if(UNIX AND NOT APPLE)
    set_property(TARGET rustaxa-bridge APPEND PROPERTY INTERFACE_LINK_OPTIONS "-Wl,--gc-sections")
endif()

add_library(Rustaxa::bridge ALIAS rustaxa-bridge)
add_library(Rustaxa::application-host-bridge ALIAS rustaxa-application-host-bridge)
