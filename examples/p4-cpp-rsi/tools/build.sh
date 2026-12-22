#!/bin/sh
set -eu
exec g++ -std=c++17 -O2 -Iproduct/public -Ishared product/core/compute.cc -o "$1/compute"
