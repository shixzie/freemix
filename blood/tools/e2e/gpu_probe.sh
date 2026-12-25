#!/bin/sh
# freemix-gpu-probe on a software Vulkan device: two shaders against the CPU, the validation layer silent, and plain words
# on a machine without a loader or without a driver.
# It installs nothing. Without Mesa's software driver, the validation layer or the shader tools it prints NEEDS and ends with
# 77, after it has seen that the probe itself starts there and says what is missing.
# A software device proves that the results are right. It proves nothing about speed or about a real driver.
set -eu
P="$FM_BIN/freemix-gpu-probe"
fail() { echo "FAIL $1"; exit 1; }
[ -x "$P" ] || fail "build freemix_gpu_probe.main first"

run() { # WANTED-EXIT NAME COMMAND...
  want=$1; name=$2; shift 2; code=0
  "$@" >"$FM_WORK/$name.out" 2>&1 || code=$?
  sed "s/^/$name| /" "$FM_WORK/$name.out" | grep -v 'Vulkan Loader' | cut -c1-300 | head -12
  [ "$code" = "$want" ] || fail "$name: exit $code, wanted $want"
}
objects() { grep -qE 'Validation (Error|Warning)|VUID-' "$1"; }

if ldd "$P" | grep -i vulkan; then fail "linked against a Vulkan library"; fi
echo "PASS no Vulkan library is needed to start"
run 3 no-loader "$P" missing
grep -q 'no GPU: this machine has no Vulkan loader' "$FM_WORK/no-loader.out" || fail "no words about a missing loader"
echo "PASS a missing loader is said in words"

lacks=""
if ! ldconfig -p | grep -q 'libvulkan\.so\.1'; then
  lacks="a Vulkan loader (libvulkan1)"
  run 3 bare "$P"
  grep -q 'no GPU: this machine has no Vulkan loader' "$FM_WORK/bare.out" || fail "no words about this machine"
else
  run 3 no-driver env VK_DRIVER_FILES=/nonexistent.json "$P"
  grep -q 'no GPU: Vulkan is installed' "$FM_WORK/no-driver.out" || fail "no words about a missing driver"
  echo "PASS a missing driver is said in words"
fi
ICD="$(ls /usr/share/vulkan/icd.d/lvp_icd*.json 2>/dev/null | head -1)" || true
[ -n "$ICD" ] || lacks="${lacks:+$lacks, }Mesa's software driver (mesa-vulkan-drivers)"
[ -e /usr/share/vulkan/explicit_layer.d/VkLayer_khronos_validation.json ] || lacks="${lacks:+$lacks, }the validation layer (vulkan-validationlayers)"
command -v glslangValidator >/dev/null 2>&1 || lacks="${lacks:+$lacks, }glslangValidator (glslang-tools)"
command -v spirv-val >/dev/null 2>&1 || lacks="${lacks:+$lacks, }spirv-val (spirv-tools)"
if [ -n "$lacks" ]; then echo "NEEDS $lacks; no shader was run or compared"; exit 77; fi

python3 -B tools/vulkan_shaders.py check || fail "the checked-in shaders"
echo "PASS the checked-in shaders are what their sources compile to"
run 0 plain env VK_DRIVER_FILES="$ICD" "$P"
echo "PASS both shaders agree with the CPU"
run 0 checked env VK_DRIVER_FILES="$ICD" VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation "$P"
if objects "$FM_WORK/checked.out"; then fail "the validation layer objects"; fi
# The same with a buffer that is never given back: a layer that is silent about this one says nothing about the other.
run 0 mistake env VK_DRIVER_FILES="$ICD" VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation "$P" leak
objects "$FM_WORK/mistake.out" || fail "the validation layer did not see a deliberate mistake"
echo "PASS the validation layer is silent, and objects to a deliberate mistake"
