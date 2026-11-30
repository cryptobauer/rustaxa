add_subdirectory(network/rpc)

file(GLOB_RECURSE CONSENSUS_HEADERS ${CMAKE_CURRENT_SOURCE_DIR}/consensus/*.hpp)
file(GLOB_RECURSE CONSENSUS_SOURCES ${CMAKE_CURRENT_SOURCE_DIR}/consensus/*.cpp)
list(FILTER CONSENSUS_HEADERS EXCLUDE REGEX "/shims/")
list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/shims/")
if(RUSTAXA_ENABLE)
    # The concrete process, signer, transport, and execution host leaves belong
    # to the application shell. They are compiled by the app target so leaf
    # rustaxa-bridge consumers do not inherit full-node linkage requirements.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX
         "/consensus/src/application/consensus_host_ports\\.cpp$")

    # Rust mode no longer exposes the standalone DAG/PivotTree graph facade. Its
    # DAG manager, DAG block proposer, TransactionManager, and native queue
    # runtime overlays are fully standalone. KeyManager and sortition ownership
    # are native and have no Rust-mode C++ manager facade.
    # Keep the untouched legacy implementations only in pure C++ reference builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/dag/dag\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/dag/dag_manager\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/dag/dag_block_proposer\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/key_manager/key_manager\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/transaction/transaction_manager\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/transaction/transaction_queue\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/dag/sortition_params_manager\\.cpp$")

    # Native verified-vote admission owns Rust-mode slashing planning; no
    # SlashingManager overlay remains. Keep the untouched legacy implementation
    # in pure C++ builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/transaction/gas_pricer\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/slashing_manager/slashing_manager\\.cpp$")

    # The Rust-mode FinalChain overlay is fully standalone. Rewards-stat
    # planning is owned by native FinalChain and has no Rust-mode C++ facade.
    # Keep the untouched legacy implementations only in pure C++ reference builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/final_chain/final_chain\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/rewards/rewards_stats\\.cpp$")

    # The application root owns Rust-mode PBFT vote generation, admission,
    # progress, rewards, and persistence. Keep the untouched legacy VoteManager
    # implementation only in pure C++ builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/vote_manager/vote_manager\\.cpp$")

    # Native verified-vote ownership is consumed directly through application
    # tasks. Keep the untouched legacy implementation only in pure C++ builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/vote_manager/verified_votes\\.cpp$")

    # Native PBFT service ownership replaces the Rust-mode C++ ProposedBlocks
    # facade. Keep the untouched legacy implementation only in pure C++ builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/pbft/proposed_blocks\\.cpp$")

    # Native pillar ownership is application-root internal. Keep the untouched
    # legacy manager and vote runtime only in pure C++ builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/pillar_chain/pillar_chain_manager\\.cpp$")
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/pillar_chain/pillar_votes\\.cpp$")

    # Rust mode has no PbftChain facade; the native application root owns its
    # state. Keep the untouched legacy implementation only in pure C++ builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/pbft/pbft_chain\\.cpp$")

    # Native PBFT orchestration is hosted privately by ConsensusApplication.
    # Keep the untouched legacy PbftManager implementation only in pure C++ builds.
    list(FILTER CONSENSUS_SOURCES EXCLUDE REGEX "/consensus/src/pbft/pbft_manager\\.cpp$")
endif()

file(GLOB_RECURSE NETWORK_HEADERS ${CMAKE_CURRENT_SOURCE_DIR}/network/*.hpp)
file(GLOB_RECURSE NETWORK_SOURCES ${CMAKE_CURRENT_SOURCE_DIR}/network/*.cpp)
set(PUBLIC_CPP_SOURCE_PATTERN "/network/(rpc/|graphql/|src/(http_server|subscriptions|ws_server)[.]cpp$)")
if(RUSTAXA_ENABLE)
    list(FILTER NETWORK_SOURCES EXCLUDE REGEX "/network/src/(network[.]cpp$|tarcap/|threadpool/)")
    set(PUBLIC_CPP_FIXTURE_SOURCES ${NETWORK_SOURCES})
    list(FILTER PUBLIC_CPP_FIXTURE_SOURCES INCLUDE REGEX "${PUBLIC_CPP_SOURCE_PATTERN}")
    list(FILTER NETWORK_SOURCES EXCLUDE REGEX "${PUBLIC_CPP_SOURCE_PATTERN}")
else()
    list(FILTER NETWORK_SOURCES EXCLUDE REGEX "/network/shims/")
endif()

include(${PROJECT_SOURCE_DIR}/CMakeModules/cpp_graphql_gen.cmake)
if(NOT RUSTAXA_ENABLE)
    list(APPEND NETWORK_SOURCES ${GRAPHQL_GENERATED_SOURCES})
    list(REMOVE_DUPLICATES NETWORK_SOURCES)
endif()
file(GLOB_RECURSE NETWORK_HEADERS ${CMAKE_CURRENT_SOURCE_DIR}/network/*.h)

file(GLOB_RECURSE STORAGE_HEADERS ${CMAKE_CURRENT_SOURCE_DIR}/storage/*.hpp)
file(GLOB_RECURSE STORAGE_SOURCES ${CMAKE_CURRENT_SOURCE_DIR}/storage/*.cpp)
if(RUSTAXA_ENABLE)
    # Native application-owned rustaxa-storage is the sole Rust-mode consensus database owner.
    # Legacy DbStorage and migration implementations remain untouched and are selected only in pure-C++ builds.
    set(STORAGE_SOURCES "")
endif()

file(GLOB_RECURSE REWARDS_HEADERS ${CMAKE_CURRENT_SOURCE_DIR}/rewards/*.hpp)
file(GLOB_RECURSE REWARDS_SOURCES ${CMAKE_CURRENT_SOURCE_DIR}/rewards/*.cpp)

set(HEADERS
  ${CONSENSUS_HEADERS}
  ${NETWORK_HEADERS}
  ${STORAGE_HEADERS}
  ${NODE_HEADERS}
  ${REWARDS_HEADERS}
)

set(SOURCES
  ${CONSENSUS_SOURCES}
  ${NETWORK_SOURCES}
  ${STORAGE_SOURCES}
  ${NODE_SOURCES}
  ${REWARDS_SOURCES}
)

add_library(core_libs ${SOURCES} ${HEADERS})
target_include_directories(core_libs PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/include)
target_include_directories(core_libs PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/consensus/include)
target_include_directories(core_libs PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/network/include)
target_include_directories(core_libs PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/node/include)
target_include_directories(core_libs PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/storage/include)
target_include_directories(core_libs PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/rewards/include)
if(RUSTAXA_ENABLE)
    target_include_directories(core_libs BEFORE PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/network/shims/network_shim/include)
endif()
target_include_directories(core_libs PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})

find_package(RocksDB REQUIRED)
target_link_libraries(core_libs PUBLIC
  cli
  pbft_block
  taraxa-evm
  RocksDB::rocksdb
)

if(RUSTAXA_ENABLE)
    # The legacy public formatters still serve the named C++ parity fixtures.
    list(APPEND PUBLIC_CPP_FIXTURE_SOURCES ${GRAPHQL_GENERATED_SOURCES})
    list(REMOVE_DUPLICATES PUBLIC_CPP_FIXTURE_SOURCES)
    add_library(public_cpp_fixture STATIC EXCLUDE_FROM_ALL ${PUBLIC_CPP_FIXTURE_SOURCES})
    target_include_directories(public_cpp_fixture PUBLIC
        ${CMAKE_CURRENT_SOURCE_DIR}/network/graphql/gen
        ${CMAKE_CURRENT_SOURCE_DIR}/network/graphql/include
    )
    target_link_libraries(public_cpp_fixture PUBLIC
        core_libs
        metrics
        Jsonrpccpp
        cppgraphqlgen::graphqlservice
        cppgraphqlgen::graphqljson
    )
else()
    target_include_directories(core_libs PUBLIC
        ${CMAKE_CURRENT_SOURCE_DIR}/network/graphql/gen
        ${CMAKE_CURRENT_SOURCE_DIR}/network/graphql/include
    )
    target_link_libraries(core_libs PUBLIC
        metrics
        Jsonrpccpp
        cppgraphqlgen::graphqlservice
        cppgraphqlgen::graphqljson
    )
endif()

if(TCMALLOC_LIB)
    target_link_libraries(core_libs INTERFACE ${TCMALLOC_LIB}) # MUST BE LINKED LAST!!!
endif()

if(RUSTAXA_ENABLE)
    target_link_libraries(core_libs PUBLIC rustaxa-bridge RocksDB::rocksdb)
else()
    target_link_libraries(core_libs PUBLIC p2p)
endif()

install(TARGETS core_libs
  ARCHIVE DESTINATION ${CMAKE_INSTALL_LIBDIR}
  LIBRARY DESTINATION ${CMAKE_INSTALL_LIBDIR}
)
