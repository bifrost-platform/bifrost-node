// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;

/**
 * @title TraceTest
 * @dev Fixture for the debug_* and trace_* RPC tests (tests/rpc/test_debug.ts, test_trace.ts).
 * Compiled with solc 0.8.30, optimizer off, evm version shanghai, no metadata.
 */
contract TraceTest {
    uint256 public value;

    event Stored(uint256 value);

    function store(uint256 v) external returns (uint256) {
        value = v;
        emit Stored(v);
        return v + 1;
    }

    /// Calls `store` on `target`, so the trace has one nested call.
    function forward(TraceTest target, uint256 v) external returns (uint256) {
        return target.store(v);
    }

    function fail() external pure {
        revert("TraceTest: failed");
    }
}
