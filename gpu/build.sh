#!/bin/bash
# Compiles the GPU code into the files the app embeds. Only needed after changing a .cu file; the results are committed.
# Each file holds code for RTX 30 (sm_86), RTX 40 (sm_89) and RTX 50 (sm_120).
# -maxrregcount=64: the XBAR kernel runs 1024 threads per shader unit, which leaves each thread 64 registers. Without the
# flag the sm_120 build takes 70 and the card refuses to start it. With it, the compiler reports no spills.
#
# Needs CUDA 13.5.1, and stops at any other version, since another one makes other code for RTX 50 cards. If it isn't
# in the usual folder, name its compiler:
#   NVCC=/some/folder/bin/nvcc gpu/build.sh
nvcc=${NVCC:-/usr/local/cuda-13.5/bin/nvcc}
version=V13.5.79
if ! "$nvcc" --version 2>/dev/null | grep -qw "$version"; then
    echo "This needs the compiler of CUDA 13.5.1 ($version), and $nvcc isn't that."; exit 1
fi
cd "$(dirname "$0")" || exit 1
for n in xbar video; do
  "$nvcc" -O3 -std=c++17 -fmad=false -maxrregcount=64 -fatbin \
    -gencode arch=compute_86,code=sm_86 -gencode arch=compute_89,code=sm_89 -gencode arch=compute_120,code=sm_120 \
    -o $n.fatbin $n.cu || exit 1
done
# What was compiled from what: tests/gpu_code.rs fails if one is changed without the other.
sha256sum *.cu *.fatbin > built.sha256
ls -l *.fatbin
