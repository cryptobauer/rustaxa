add_subdirectory(consensus)
add_subdirectory(storage)

if(RUSTAXA_APP_OFFLINE_TEST)
    add_executable(rustaxa_offline_app_test production_owner_test.cpp)
    rustaxa_use_fixture(rustaxa_offline_app_test)
    target_link_libraries(rustaxa_offline_app_test PRIVATE app)
    target_include_directories(rustaxa_offline_app_test PRIVATE
        "${PROJECT_SOURCE_DIR}/rust/crates/rustaxa-native-config/include")
    add_test(NAME rustaxa_offline_app
        COMMAND sh "${CMAKE_CURRENT_SOURCE_DIR}/run_offline_app.sh" $<TARGET_FILE:rustaxa_offline_app_test>)
    add_test(NAME rustaxa_production_owner
        COMMAND sh "${CMAKE_CURRENT_SOURCE_DIR}/run_offline_app.sh" $<TARGET_FILE:rustaxa_offline_app_test> --owner)
    add_test(NAME rustaxa_concurrent_lifecycle
        COMMAND sh "${CMAKE_CURRENT_SOURCE_DIR}/run_offline_app.sh" $<TARGET_FILE:rustaxa_offline_app_test> --lifecycle)
    set_tests_properties(rustaxa_concurrent_lifecycle PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE)
    set_tests_properties(rustaxa_offline_app rustaxa_production_owner PROPERTIES TIMEOUT 300 RUN_SERIAL TRUE)
endif()
