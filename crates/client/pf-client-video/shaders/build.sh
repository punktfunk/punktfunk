#!/usr/bin/env bash
# Recompile the presenter's shaders to the committed .spv blobs. The blobs are committed
# so neither developer builds nor CI need a SPIR-V toolchain (glslc is a dev-time tool);
# rerun this after editing a .vert, .frag, .comp, tonemap.glsl or a vendored header and commit
# all of it. shaders.sha256 names the sources the blobs were built from; CI checks it, so an
# edit without a rebuild fails there.
set -euo pipefail
export LC_ALL=C # one glob order everywhere
cd "$(dirname "$0")"
for f in *.vert *.frag; do
    glslc -O "$f" -o "$f.spv"
    echo "compiled $f -> $f.spv"
done
glslc -O chroma_interleave.comp -o chroma_rg8.comp.spv
glslc -O -DWIDE chroma_interleave.comp -o chroma_rg16.comp.spv
echo "compiled chroma_interleave.comp -> chroma_rg8/rg16.comp.spv"
# Last, so a failed compile leaves the old hashes.
shasum -a 256 *.vert *.frag *.comp *.glsl vendor/*/*.h > shaders.sha256
echo "wrote shaders.sha256"
