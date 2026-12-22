#!/usr/bin/env bash

# build private testnet hub raw chain spec
./target/release/bifrost-node export-chain-spec --chain private-testnet-hub-local --raw > ./specs/bifrost-private-testnet-hub.json
