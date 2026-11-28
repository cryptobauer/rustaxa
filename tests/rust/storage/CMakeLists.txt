include(GoogleTest)

add_executable(rust_storage_tests
    test_storage.cpp
)

rustaxa_use_fixture(rust_storage_tests)
target_link_libraries(rust_storage_tests
    PRIVATE
    Rustaxa::bridge
    core_libs
    GTest::gtest_main
    gmp::gmp
    mpfr::mpfr
)

if(UNIX AND NOT APPLE)
    target_link_libraries(rust_storage_tests PRIVATE pthread dl)
elseif(APPLE)
    target_link_libraries(rust_storage_tests PRIVATE pthread)
endif()

if(TARAXA_ENABLE_SANITIZERS)
    add_sanitizers(rust_storage_tests)
endif()

gtest_discover_tests(rust_storage_tests)
