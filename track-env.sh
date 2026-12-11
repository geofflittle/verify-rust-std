# Sourced by a worker on track b1-combine. Written by new-track, do not edit by
# hand: a second create overwrites it only when it would differ.
#
# PATH puts the Kani built from the commit the target pins ahead of
# everything, because the released driver under the home directory cannot
# compile this target's library at all. The released directory stays behind
# it for cbmc, goto-cc, goto-instrument and kissat, which the build from
# source does not ship.
#
# The model checker directory sits between the two, so the version the
# target's own CI installs answers to cbmc, goto-cc and goto-instrument
# while kissat still comes from the released directory behind it. The
# released Kani ships 6.8.0, so without this entry a track measures 6.8.0.
export TRACK_NAME=b1-combine
export TRACK_ROOT=/Users/geofflittle/code/corpus-lab/wt/b1-combine
export TRACK_KANI_COMMIT=152c6a8c875d9886a67e229247b4826d6105ccfd
export TRACK_FLUX_COMMIT=9c1b5e278791f57eed1fd109816bbe180423fa9d
export TRACK_TOOLCHAIN=nightly-2026-02-05
export TRACK_CBMC_BIN="/Users/geofflittle/code/corpus-lab/f2-cbmc/cbmc@6.10.0/6.10.0/bin"
export PATH="/Users/geofflittle/code/corpus-lab/tools/kani/152c6a8c875d9886a67e229247b4826d6105ccfd/scripts:/Users/geofflittle/code/corpus-lab/tools/flux/9c1b5e278791f57eed1fd109816bbe180423fa9d/bin:/Users/geofflittle/code/corpus-lab/f2-cbmc/cbmc@6.10.0/6.10.0/bin:/Users/geofflittle/.kani/kani-0.67.0/bin:$HOME/.cargo/bin:$PATH"
export CPATH="/Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk/usr/include"
export CARGO_TARGET_DIR="/Users/geofflittle/code/corpus-lab/wt/b1-combine/target"
export KANI_UNSTABLE="-Z function-contracts -Z mem-predicates -Z float-lib -Z c-ffi -Z loop-contracts -Z quantifiers -Z stubbing"

# What really resolved, asked of PATH rather than restated from the lines
# above, so a shadowing entry shows up here instead of being reported as the
# version this file intended. Every log header in the record carries this
# line, and a track measuring the wrong model checker is the one accident
# this cannot be allowed to hide. It goes to standard error so a command
# substitution around the source does not swallow it.
if command -v cbmc >/dev/null 2>&1; then
  echo "track b1-combine: cbmc $(command -v cbmc) version $(cbmc --version 2>&1 | head -1)" >&2
else
  echo "track b1-combine: no cbmc on PATH at all, so nothing here can verify" >&2
fi
