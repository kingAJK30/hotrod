#!/usr/bin/env bash
# THROWAWAY (M0): ./run2.sh [task|all] [runs]
cd "$(dirname "$0")" || exit 1
export RG_DIR="$(dirname "$(readlink -f "$(command -v rg)")")"
exec node agent2.mjs "$@"
