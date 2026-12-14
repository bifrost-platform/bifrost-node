#!/usr/bin/env bash

# build mainnet raw chain spec
./target/release/bifrost-node export-chain-spec --chain mainnet-local --raw > ./specs/bifrost-mainnet.json
