add_executable(taraxad main.cpp)
target_link_libraries(taraxad PRIVATE
    app
)

set(TARAXAD_INSTALL_DIR "/usr/local/bin" CACHE PATH "Taraxa application install directory")
if(RUSTAXA_ENABLE)
    set(RUSTAXAD_CARGO_ARTIFACT "${PROJECT_SOURCE_DIR}/rust/target/release/rustaxad" CACHE FILEPATH
        "Release rustaxad built with Cargo")
    install(PROGRAMS "${RUSTAXAD_CARGO_ARTIFACT}" DESTINATION "${TARAXAD_INSTALL_DIR}"
        RENAME rustaxad COMPONENT rustaxad)
else()
    install(PROGRAMS "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/taraxad" DESTINATION "${TARAXAD_INSTALL_DIR}"
        COMPONENT taraxad)
endif()
