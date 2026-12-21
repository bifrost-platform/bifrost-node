// SPDX-License-Identifier: GPL-3.0-only
pragma solidity >=0.8.0;

/// @dev The PqAccount contract's address.
address constant PQ_ACCOUNT_ADDRESS = 0x0000000000000000000000000000000000000A00;

/// @dev The PqAccount contract's instance.
PqAccount constant PQ_ACCOUNT_CONTRACT = PqAccount(PQ_ACCOUNT_ADDRESS);

/**
 * @title PqAccount Precompile Interface
 * @dev Deployed at 0x0000000000000000000000000000000000000A00.
 * @notice Registers post-quantum public keys for the caller's existing address.
 *
 *         Key changes are callable by EOAs only (msg.sender == tx.origin); the views are open
 *         to contracts.
 *
 *         scheme: 1 = ML-DSA-65 (public key 1,952 B, signature 3,309 B),
 *                 2 = SLH-DSA-SHA2-192s (public key 48 B, signature 16,224 B).
 *         role:   0 = Routine (signs transactions, manages Routine keys),
 *                 1 = Recovery (manages keys only).
 *
 *         One key per scheme. At least one Routine key always remains. A Recovery key, once
 *         registered, is the only key that can replace, remove or add Recovery keys.
 *
 *         popSig: signature by the new key over
 *             "bifrost/pq-account/pop/v1" || genesisHash (32 B) || account (20 B)
 *         authSig: signature by the account's `authScheme` key over
 *             "bifrost/pq-account/auth/v1" || genesisHash (32 B) || account (20 B)
 *             || nonce (uint32, little-endian) || action
 *         where nonce is from getAccount and action is SCALE-encoded:
 *             set:    0x00 || scheme || role || keccak256(publicKey)
 *             remove: 0x01 || scheme
 *         All signatures use the pure (non-prehash) mode with an empty context string.
 *
 *         Storage is charged as EVM storage gas for the bytes the call adds.
 */
interface PqAccount {
    struct NewKey {
        uint8 scheme;
        uint8 role;
        bytes publicKey;
        bytes popSig;
    }

    /// @dev First registration for an account with no PQ keys. Needs at least one Routine key.
    function registerKeys(NewKey[] calldata keys) external;

    /// @dev Adds a key, or replaces the caller's key of the same scheme.
    function setKey(
        uint8 scheme,
        uint8 role,
        bytes calldata publicKey,
        bytes calldata popSig,
        uint8 authScheme,
        bytes calldata authSig
    ) external;

    /// @dev Removes the caller's key of `scheme`.
    function removeKey(uint8 scheme, uint8 authScheme, bytes calldata authSig) external;

    /// @dev The account's keys as parallel arrays (empty for an account with none), whether
    ///      ECDSA is disabled (always false until Phase 2) and the nonce the next authSig signs.
    function getAccount(address account)
        external
        view
        returns (uint8[] memory schemes, uint8[] memory roles, bool ecdsaDisabled, uint32 nonce);

    /// @dev The account's public key of `scheme`, or empty bytes if it has none.
    function getKey(address account, uint8 scheme) external view returns (bytes memory);

    /// @dev Gas a PQ transaction (type 0x50, sent with eth_sendRawTransaction) signed with
    ///      `scheme` pays on top of an Ethereum transaction's intrinsic gas: the signature
    ///      verify plus 16 gas per signature byte. Set the gas limit to
    ///      eth_estimateGas × your margin + txExtraGas(scheme). Reverts on an unknown scheme.
    function txExtraGas(uint8 scheme) external view returns (uint64);

    /// @dev Gas a new PQ account's first transaction pays on top of txExtraGas(scheme): 16 gas
    ///      per public key byte, plus the storage gas of the key and account it stores. A new
    ///      account's address is the last 20 bytes of
    ///          keccak256("bifrost/pq-account/address/v1" || scheme || publicKey)
    ///      and its transactions carry publicKey until one of them initializes the account. Set
    ///      their gas limit to eth_estimateGas × your margin + txExtraGas + initExtraGas.
    ///      Reverts on an unknown scheme.
    function initExtraGas(uint8 scheme) external view returns (uint64);

    /// @dev Whether `signature` is by `signer`'s enabled Routine key of `scheme` over
    ///          "bifrost/pq-account/msg/v1" || hash
    ///      (pure mode, empty context string). Returns false on a bad signature or an unknown
    ///      scheme; reverts only on malformed input or a signature over 16,224 bytes. Costs
    ///      the verify's gas (ML-DSA-65 64,640, SLH-DSA-SHA2-192s 174,880). PQ signatures do
    ///      not recover a public key, so unlike ecrecover the signer is an input.
    function verify(address signer, bytes32 hash, uint8 scheme, bytes calldata signature)
        external
        view
        returns (bool);
}
