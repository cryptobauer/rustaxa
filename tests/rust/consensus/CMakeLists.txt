include(GoogleTest)

add_library(historical_application_fixture STATIC historical_application.cpp external_evm_state_owner.cpp)
target_link_libraries(historical_application_fixture PUBLIC core_libs configuration_fixture)
rustaxa_use_fixture(historical_application_fixture)

add_executable(rust_consensus_tests
    test_concrete_root_rebuild.cpp
    test_external_evm_port.cpp
    test_final_chain.cpp
    test_network_api.cpp
)

rustaxa_use_fixture(rust_consensus_tests)
target_link_libraries(rust_consensus_tests
    PRIVATE
    historical_application_fixture
    Rustaxa::bridge
    app
    core_libs
    test_util
    vote
    GTest::gtest_main
    gmp::gmp
    mpfr::mpfr
)

if(UNIX AND NOT APPLE)
    target_link_libraries(rust_consensus_tests PRIVATE pthread dl)
elseif(APPLE)
    target_link_libraries(rust_consensus_tests PRIVATE pthread)
endif()

if(TARAXA_ENABLE_SANITIZERS)
    add_sanitizers(rust_consensus_tests)
endif()

gtest_discover_tests(rust_consensus_tests)
