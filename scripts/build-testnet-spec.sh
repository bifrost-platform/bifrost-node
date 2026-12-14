#!/usr/bin/env bash

# build testnet raw chain spec
./target/release/bifrost-node export-chain-spec --chain testnet-local --raw > ./specs/bifrost-testnet.json
