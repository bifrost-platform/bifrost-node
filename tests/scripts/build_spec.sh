#!/usr/bin/env bash

# build dev custom chain spec
../target/release/bifrost-node export-chain-spec --chain dev > ../specs/customSpec.json

# build dev custom raw chain spec
../target/release/bifrost-node export-chain-spec --chain=../specs/customSpec.json --raw > ../specs/customSpecRaw.json
