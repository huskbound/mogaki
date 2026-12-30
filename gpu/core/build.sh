#!/bin/bash
# Compiles the Core load's shaders to SPIR-V. The .spv files are committed, so a normal build doesn't need this.
# Run it after changing a shader.
#
# Needs glslangValidator 15.1.0 (package glslang-tools of Ubuntu 24.04), and stops at any other version, since another
# one can make other code.
version=15.1.0
found=$(glslangValidator --version 2>/dev/null | sed -n '1s/.*://p')
if [ "$found" != "$version" ]; then
    echo "This needs glslangValidator $version and found ${found:-none}."; exit 1
fi
cd "$(dirname "$0")" || exit 1
for f in *.vert *.frag *.comp; do
    glslangValidator --quiet -V --target-env vulkan1.3 -o "$f.spv" "$f" || exit 1
    if command -v spirv-val >/dev/null; then spirv-val --target-env vulkan1.3 "$f.spv" || exit 1; fi
done
# The lighting pass a second time, with ray tracing, for cards that can do it.
glslangValidator --quiet -V --target-env vulkan1.3 -DRAYS -o light_rt.comp.spv light.comp || exit 1
if command -v spirv-val >/dev/null; then spirv-val --target-env vulkan1.3 light_rt.comp.spv || exit 1; fi
# What was compiled from what: tests/gpu_code.rs fails if one is changed without the other.
sha256sum *.glsl *.vert *.frag *.comp *.spv > built.sha256
ls -l *.spv | awk '{print $5, $9}'
