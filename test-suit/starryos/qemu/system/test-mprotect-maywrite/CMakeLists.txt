cmake_minimum_required(VERSION 3.20)
project(test-mprotect-maywrite C)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_EXTENSIONS OFF)

add_executable(test-mprotect-maywrite src/main.c)
target_compile_options(test-mprotect-maywrite PRIVATE -Wall -Wextra)

install(TARGETS test-mprotect-maywrite RUNTIME DESTINATION usr/bin/starry-test-suit)
