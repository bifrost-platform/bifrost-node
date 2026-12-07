#!/usr/bin/env bash

# build dev raw chain spec
./target/release/bifrost-node export-chain-spec --chain dev --raw > ./specs/bifrost-dev.json
