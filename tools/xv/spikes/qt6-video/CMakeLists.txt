# G1 spike (backlog-xv.md): can Qt 6 show xv's video inside the app window, with
# Blackbird chrome around and over it, and capture input like a remote desktop?
cmake_minimum_required(VERSION 3.21)
project(xv_qt6_spike LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# The Wayland surface handle comes from Qt's QPA interface, which is tied to this Qt build.
set(QT_NO_PRIVATE_MODULE_WARNING ON)
find_package(Qt6 6.7 REQUIRED COMPONENTS Gui GuiPrivate Quick ShaderTools)
find_package(PkgConfig REQUIRED)
pkg_check_modules(FFMPEG REQUIRED IMPORTED_TARGET libavformat libavcodec libavutil)
pkg_check_modules(WAYLAND REQUIRED IMPORTED_TARGET wayland-client)
pkg_check_modules(EGL REQUIRED IMPORTED_TARGET egl libdrm)
# Header files only (Arch: vulkan-headers). A checkout of KhronosGroup/Vulkan-Headers also works:
# -DVulkan_INCLUDE_DIR=.../Vulkan-Headers/include
find_path(Vulkan_INCLUDE_DIR vulkan/vulkan.h REQUIRED)
pkg_get_variable(WL_PROTOCOLS wayland-protocols pkgdatadir)
find_program(WAYLAND_SCANNER wayland-scanner REQUIRED)

qt_standard_project_setup(REQUIRES 6.7)

# The three Wayland protocols a remote desktop needs and Qt does not expose.
set(PROTOCOL_SOURCES)
foreach(name pointer-constraints relative-pointer keyboard-shortcuts-inhibit)
    set(xml ${WL_PROTOCOLS}/unstable/${name}/${name}-unstable-v1.xml)
    add_custom_command(
        OUTPUT ${name}-client.h ${name}-protocol.c
        COMMAND ${WAYLAND_SCANNER} client-header ${xml} ${name}-client.h
        COMMAND ${WAYLAND_SCANNER} private-code ${xml} ${name}-protocol.c
        DEPENDS ${xml})
    list(APPEND PROTOCOL_SOURCES ${CMAKE_CURRENT_BINARY_DIR}/${name}-client.h
                                 ${CMAKE_CURRENT_BINARY_DIR}/${name}-protocol.c)
endforeach()

qt_add_executable(xv-qt6-spike main.cpp decoder.cpp decoder.h stats.h ${PROTOCOL_SOURCES})

qt_add_qml_module(xv-qt6-spike
    URI XvSpike
    QML_FILES Main.qml
    SOURCES videoitem.cpp videoitem.h waylandinput.cpp waylandinput.h
            vulkanimport.cpp vulkanimport.h dmabuf.h)

qt_add_shaders(xv-qt6-spike "shaders"
    PREFIX "/shaders"
    FILES yuv.vert yuv.frag)

# The Dark theme's fonts, from the suite's GUI kit (blackbird/src/fonts.rs).
set(BLACKBIRD_FONTS ${CMAKE_CURRENT_SOURCE_DIR}/../../../../crates/gui/blackbird/assets/fonts)
qt_add_resources(xv-qt6-spike "fonts"
    PREFIX "/fonts"
    BASE ${BLACKBIRD_FONTS}
    FILES ${BLACKBIRD_FONTS}/XcaliburInter-Regular.ttf
          ${BLACKBIRD_FONTS}/XcaliburInter-Medium.ttf
          ${BLACKBIRD_FONTS}/XcaliburInter-SemiBold.ttf
          ${BLACKBIRD_FONTS}/XcaliburOpenMono-Regular.ttf)

target_include_directories(xv-qt6-spike PRIVATE ${CMAKE_CURRENT_BINARY_DIR} ${Vulkan_INCLUDE_DIR})
target_link_libraries(xv-qt6-spike PRIVATE
    Qt6::Quick Qt6::GuiPrivate PkgConfig::FFMPEG PkgConfig::WAYLAND PkgConfig::EGL)

# Test input for run-nested.sh: a virtual mouse and keyboard in the private KWin only.
pkg_check_modules(EI IMPORTED_TARGET libei-1.0 libsystemd)
if(EI_FOUND)
    add_executable(ei-inject ei-inject.c)
    target_link_libraries(ei-inject PRIVATE PkgConfig::EI)
endif()
