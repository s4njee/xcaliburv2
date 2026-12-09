cmake_minimum_required(VERSION 3.24)
project(xsync LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()
set(CMAKE_CXX_FLAGS_RELEASE "-O3 -DNDEBUG")
set(CMAKE_INTERPROCEDURAL_OPTIMIZATION_RELEASE ON)

# Linux release builds must use a musl compiler (the release Dockerfile does).
option(XSYNC_RELEASE_STATIC "Vendor and statically link every third-party dependency" OFF)
option(XSYNC_BUILD_RELEASE_SET "Build Linux amd64/arm64 and macOS universal artifacts" OFF)
set(XSYNC_GIT_HASH "" CACHE STRING "Source revision (for exported trees without .git)")
if(NOT XSYNC_GIT_HASH)
  execute_process(COMMAND git rev-parse --short=12 HEAD WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
    OUTPUT_VARIABLE XSYNC_GIT_HASH OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
  if(XSYNC_GIT_HASH)
    execute_process(COMMAND git diff --quiet HEAD -- src cmake tools CMakeLists.txt CMakePresets.json
      WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}" RESULT_VARIABLE source_dirty ERROR_QUIET)
    if(source_dirty EQUAL 1)
      string(APPEND XSYNC_GIT_HASH "-dirty")
    endif()
  else()
    set(XSYNC_GIT_HASH "unknown")
  endif()
endif()
find_package(Threads REQUIRED)
if(XSYNC_RELEASE_STATIC)
  include(cmake/Vendored.cmake)
else()
# zstd (static if available) and header-only xxhash for development builds.
find_path(ZSTD_INCLUDE_DIR zstd.h HINTS /opt/homebrew/include /usr/local/include)
find_library(ZSTD_LIBRARY NAMES libzstd.a zstd HINTS /opt/homebrew/lib /usr/local/lib)
find_path(XXHASH_INCLUDE_DIR xxhash.h HINTS /opt/homebrew/include /usr/local/include)
if(NOT ZSTD_INCLUDE_DIR OR NOT ZSTD_LIBRARY OR NOT XXHASH_INCLUDE_DIR)
  message(FATAL_ERROR "xsync needs zstd and xxhash (brew install zstd xxhash / apt install libzstd-dev libxxhash-dev)")
endif()
if(APPLE AND NOT ICU_ROOT)
  if(EXISTS /opt/homebrew/opt/icu4c)
    set(ICU_ROOT /opt/homebrew/opt/icu4c)
  elseif(EXISTS /usr/local/opt/icu4c)
    set(ICU_ROOT /usr/local/opt/icu4c)
  endif()
endif()
find_package(ICU REQUIRED COMPONENTS uc)
set(XSYNC_ICU_LIBRARIES ICU::uc)
endif()

add_executable(xsync
  src/main.cpp src/dd.cpp src/http_download.cpp src/app.cpp src/app_json.cpp src/app_ssh.cpp src/app_conflict.cpp src/app_actions.cpp src/app_move.cpp src/app_partials.cpp src/app_actor.cpp src/app_preflight.cpp src/app_preview.cpp src/app_preview_guard.cpp src/app_preview_manifest.cpp src/app_mirror.cpp src/item.cpp src/util.cpp src/progress.cpp src/fs.cpp src/filter.cpp
  src/local.cpp src/remote.cpp src/names.cpp src/destination.cpp src/linux_scan.cpp src/compression.cpp src/fallback.cpp src/transport.cpp src/install.cpp src/arguments.cpp src/output.cpp src/hardlink.cpp src/delta.cpp src/listing.cpp src/rate_limit.cpp src/selection.cpp src/xattrs.cpp src/xattr_value.cpp src/acls.cpp src/permissions.cpp src/ownership.cpp src/sparse.cpp src/link_dest.cpp)
set_target_properties(xsync PROPERTIES OUTPUT_NAME xs)
target_include_directories(xsync PRIVATE src ${ZSTD_INCLUDE_DIR} ${XXHASH_INCLUDE_DIR} ${XSYNC_ICU_INCLUDE_DIR})
target_link_libraries(xsync PRIVATE ${ZSTD_LIBRARY} Threads::Threads ${XSYNC_ICU_LIBRARIES})
target_compile_definitions(xsync PRIVATE XSYNC_GIT_HASH="${XSYNC_GIT_HASH}")
if(XSYNC_RELEASE_STATIC)
  target_compile_definitions(xsync PRIVATE U_STATIC_IMPLEMENTATION)
  if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    target_link_options(xsync PRIVATE -static)
  endif()
endif()
target_compile_options(xsync PRIVATE -Wall -Wextra -Wno-unused-parameter)

include(GNUInstallDirs)
find_package(Python3 REQUIRED COMPONENTS Interpreter)
set(XSYNC_MAN_PAGE "${CMAKE_BINARY_DIR}/man/xs.1")
add_custom_command(OUTPUT "${XSYNC_MAN_PAGE}"
  COMMAND ${Python3_EXECUTABLE} "${CMAKE_SOURCE_DIR}/tools/help_to_man.py" "$<TARGET_FILE:xsync>" "${XSYNC_MAN_PAGE}"
  DEPENDS xsync "${CMAKE_SOURCE_DIR}/tools/help_to_man.py" VERBATIM)
add_custom_target(man-page ALL DEPENDS "${XSYNC_MAN_PAGE}")
install(TARGETS xsync RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})

# Keep the static, standalone xs releases independent of Rust. Source builds
# with the xc submodule checked out build and install its companion by default.
set(XSYNC_XC_SOURCE "${CMAKE_CURRENT_SOURCE_DIR}/third_party/xc")
set(XSYNC_BUILD_XC_DEFAULT OFF)
if(NOT XSYNC_RELEASE_STATIC AND EXISTS "${XSYNC_XC_SOURCE}/Cargo.toml")
  set(XSYNC_BUILD_XC_DEFAULT ON)
endif()
option(XSYNC_BUILD_XC "Build xc from the submodule for archive packing and extraction" ${XSYNC_BUILD_XC_DEFAULT})
if(XSYNC_BUILD_XC)
  if(NOT EXISTS "${XSYNC_XC_SOURCE}/Cargo.toml")
    message(FATAL_ERROR "Initialize xc with git submodule update --init third_party/xc")
  endif()
  find_program(XSYNC_CARGO cargo REQUIRED)
  set(XSYNC_XC_TARGET "${CMAKE_CURRENT_BINARY_DIR}/xc-cargo")
  add_custom_target(xsync_xc
    COMMAND ${CMAKE_COMMAND} -E env "CARGO_TARGET_DIR=${XSYNC_XC_TARGET}"
      "${XSYNC_CARGO}" build --release --locked --bin xc
    COMMAND ${CMAKE_COMMAND} -E make_directory "$<TARGET_FILE_DIR:xsync>"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
      "${XSYNC_XC_TARGET}/release/xc" "$<TARGET_FILE_DIR:xsync>/xc"
    BYPRODUCTS "${XSYNC_XC_TARGET}/release/xc"
    WORKING_DIRECTORY "${XSYNC_XC_SOURCE}"
    COMMENT "Building the pinned xc archive helper"
    VERBATIM)
  add_dependencies(xsync xsync_xc)
  install(PROGRAMS "$<TARGET_FILE_DIR:xsync>/xc" DESTINATION ${CMAKE_INSTALL_BINDIR})
endif()
install(FILES "${XSYNC_MAN_PAGE}" DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)
install(FILES completions/_xs DESTINATION ${CMAKE_INSTALL_DATADIR}/zsh/site-functions)

if(EXISTS "${CMAKE_SOURCE_DIR}/dist/manifest.json")
  foreach(release xs-linux-amd64 xs-linux-arm64 xs-darwin-universal)
    if(EXISTS "${CMAKE_SOURCE_DIR}/dist/${release}")
      install(PROGRAMS "${CMAKE_SOURCE_DIR}/dist/${release}" DESTINATION ${CMAKE_INSTALL_DATADIR}/xs/releases)
    endif()
  endforeach()
  install(FILES "${CMAKE_SOURCE_DIR}/dist/manifest.json" DESTINATION ${CMAKE_INSTALL_DATADIR}/xs/releases)
endif()

if(XSYNC_BUILD_RELEASE_SET)
  add_custom_target(release-set ALL
    COMMAND ${Python3_EXECUTABLE} "${CMAKE_SOURCE_DIR}/tools/release.py"
      --native "$<TARGET_FILE:xsync>" --revision "${XSYNC_GIT_HASH}"
    DEPENDS xsync USES_TERMINAL)
endif()

add_executable(filter_test EXCLUDE_FROM_ALL tests/filter_test.cpp src/filter.cpp)
target_include_directories(filter_test PRIVATE src)

add_executable(xattr_value_test EXCLUDE_FROM_ALL tests/xattr_value_test.cpp src/xattr_value.cpp)
target_include_directories(xattr_value_test PRIVATE src)
target_link_libraries(xattr_value_test PRIVATE Threads::Threads)
if(XSYNC_RELEASE_STATIC AND CMAKE_SYSTEM_NAME STREQUAL "Linux")
  target_link_options(xattr_value_test PRIVATE -static)
endif()

add_executable(sparse_test EXCLUDE_FROM_ALL tests/sparse_test.cpp src/sparse.cpp)
target_include_directories(sparse_test PRIVATE src)
target_compile_options(sparse_test PRIVATE -UNDEBUG)
if(XSYNC_RELEASE_STATIC AND CMAKE_SYSTEM_NAME STREQUAL "Linux")
  target_link_options(sparse_test PRIVATE -static)
endif()

add_executable(scan_admission_test EXCLUDE_FROM_ALL tests/scan_admission_test.cpp)
target_include_directories(scan_admission_test PRIVATE src)
target_compile_options(scan_admission_test PRIVATE -UNDEBUG)
target_link_libraries(scan_admission_test PRIVATE Threads::Threads)
if(XSYNC_RELEASE_STATIC AND CMAKE_SYSTEM_NAME STREQUAL "Linux")
  target_link_options(scan_admission_test PRIVATE -static)
endif()
