if(RUSTAXA_ENABLE)
    set(bootnode_output "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/taraxa-bootnode")
    add_custom_target(taraxa-bootnode ALL
        COMMAND ${CMAKE_COMMAND} -E env
            "CC=${CMAKE_C_COMPILER}"
            "TARAXA_BOOTNODE_VERSION=${PROJECT_VERSION}"
            "TARAXA_BOOTNODE_GIT_BRANCH=${GIT_BRANCH}"
            "TARAXA_BOOTNODE_GIT_COMMIT_HASH=${GIT_COMMIT_HASH}"
            "TARAXA_BOOTNODE_GIT_COMMIT_DATE=${GIT_COMMIT_DATE}"
            "TARAXA_BOOTNODE_GIT_DESCRIPTION=${GIT_DESCRIBE}"
            "${CARGO_EXE}" build --locked ${CARGO_MODE_ARGS} -p rustaxa-bootnode --target-dir "${RUST_TARGET_DIR}"
        COMMAND ${CMAKE_COMMAND} -E make_directory "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}"
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "${RUST_LIB_DIR}/taraxa-bootnode" "${bootnode_output}"
        WORKING_DIRECTORY "${RUST_ROOT}"
        BYPRODUCTS "${bootnode_output}"
        VERBATIM)
else()
    add_executable(taraxa-bootnode main.cpp)
    target_link_libraries(taraxa-bootnode PRIVATE
        cli
        p2p
    )
endif()

set(TARAXA_BOOTNODE_INSTALL_DIR "/usr/local/bin" CACHE PATH "Taraxa bootnode install directory")
install(PROGRAMS ${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/taraxa-bootnode DESTINATION ${TARAXA_BOOTNODE_INSTALL_DIR} COMPONENT taraxa-bootnode)
