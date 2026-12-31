cmake_minimum_required(VERSION 3.22.1)
project(slime_ui_kit_jni LANGUAGES C)

set(UI_KIT_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../../.build/${ANDROID_ABI}" CACHE PATH "Directory holding ui_kit.h and libui_kit.a")

if(NOT EXISTS "${UI_KIT_DIR}/libui_kit.a")
    message(FATAL_ERROR "Missing ${UI_KIT_DIR}/libui_kit.a — cross-compile packages/ui_kit for ${ANDROID_ABI} first.")
endif()

add_library(ui_kit STATIC IMPORTED)
set_target_properties(ui_kit PROPERTIES IMPORTED_LOCATION "${UI_KIT_DIR}/libui_kit.a")

add_library(slime_ui_kit_jni SHARED
    ui_kit_jni.c
)

target_compile_options(slime_ui_kit_jni PRIVATE -std=c11 -O2 -Wall -Wextra -Werror)
target_include_directories(slime_ui_kit_jni PRIVATE "${UI_KIT_DIR}")
target_link_libraries(slime_ui_kit_jni PRIVATE ui_kit m log)
