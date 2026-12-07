#!/usr/bin/env bash

# build mainnet raw chain spec
./target/release/bifrost-node export-chain-spec --chain private-mainnet-hub-local --raw > ./specs/bifrost-private-mainnet-hub.json
