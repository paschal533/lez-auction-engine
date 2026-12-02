#!/usr/bin/env bash
# Checks guest ELFs against LEZ v0.4.1's deploy limits (lee/program_loader/src/lib.rs, checked in
# `compute_image_id` when the loader creates a program header):
#   MAX_LOAD_SEGMENTS   = 8          PT_LOAD program headers
#   MAX_LOADABLE_MEMORY = 4_194_304  bytes, the PT_LOAD segments' MemSiz summed
# A guest over either limit cannot be deployed. Pass the raw user ELFs risc0_build writes
# (`.../riscv32im-risc0-zkvm-elf/release/<guest>`, not the `.bin` program binaries).
#
# Usage: check-elf-limits.sh <elf>...
# Prints "<elf>: <n> PT_LOAD, <bytes> B MemSiz" per file; exits 1 naming every file over a limit,
# unreadable, or with no PT_LOAD segment (an object file or stub is not a loadable program). Needs `readelf` (binutils).
# Env (for testing the refusal only): ELF_MAX_LOAD_SEGMENTS, ELF_MAX_LOADABLE_MEMORY.
set -euo pipefail

MAX_SEGMENTS="${ELF_MAX_LOAD_SEGMENTS:-8}"
MAX_MEMORY="${ELF_MAX_LOADABLE_MEMORY:-4194304}"

[[ $# -ge 1 ]] || { echo "usage: $0 <elf>..." >&2; exit 2; }
command -v readelf >/dev/null || { echo "check-elf-limits: readelf not found (binutils)" >&2; exit 2; }

# measure <elf>: prints "<PT_LOAD count> <summed MemSiz>". `readelf -lW` program header rows are
# `LOAD Offset VirtAddr PhysAddr FileSiz MemSiz Flg Align`, so MemSiz is the 6th field.
measure() {
  local headers count=0 memory=0 type _off _virt _phys _file memsiz _rest
  headers="$(LC_ALL=C readelf -lW "$1")" || return 1
  while read -r type _off _virt _phys _file memsiz _rest; do
    [[ "$type" == LOAD ]] || continue
    count=$((count + 1))
    memory=$((memory + memsiz))
  done <<< "$headers"
  echo "$count $memory"
}

failed=0
for elf in "$@"; do
  if ! read -r segments memory < <(measure "$elf"); then
    echo "check-elf-limits: $elf: not a readable ELF" >&2; failed=1; continue
  fi
  if (( segments == 0 )); then
    echo "check-elf-limits: $elf: not a loadable ELF (no PT_LOAD segment)" >&2; failed=1; continue
  fi
  echo "$elf: $segments PT_LOAD, $memory B MemSiz"
  if (( segments > MAX_SEGMENTS )); then
    echo "check-elf-limits: $elf: $segments PT_LOAD segments, over the cap of $MAX_SEGMENTS" >&2
    failed=1
  fi
  if (( memory > MAX_MEMORY )); then
    echo "check-elf-limits: $elf: $memory B loadable memory, over the cap of $MAX_MEMORY" >&2
    failed=1
  fi
done
exit "$failed"
