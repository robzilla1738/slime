cmake_minimum_required(VERSION 3.22.1)
project(slime_mobile_host LANGUAGES C)

set(MOBILE_SHARED "${CMAKE_CURRENT_SOURCE_DIR}/../../../../shared")
set(MOBILE_CORE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../../.build/${ANDROID_ABI}" CACHE PATH "Directory holding mobile_core.h and libmobile_core.a")

if(NOT EXISTS "${MOBILE_CORE_DIR}/libmobile_core.a")
    message(FATAL_ERROR "Missing ${MOBILE_CORE_DIR}/libmobile_core.a — cross-compile packages/mobile_core for ${ANDROID_ABI} first.")
endif()

add_library(mobile_core STATIC IMPORTED)
set_target_properties(mobile_core PROPERTIES IMPORTED_LOCATION "${MOBILE_CORE_DIR}/libmobile_core.a")

add_library(slime_mobile_host SHARED
    mobile_jni.c
    "${MOBILE_SHARED}/mobile_bridge.c"
)

target_compile_options(slime_mobile_host PRIVATE -std=c11 -O2 -Wall -Wextra -Werror)
target_include_directories(slime_mobile_host PRIVATE "${MOBILE_SHARED}" "${MOBILE_CORE_DIR}")
target_link_libraries(slime_mobile_host PRIVATE mobile_core m log)
