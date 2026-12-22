use crate::{CouncilInstance, RelayExecutiveInstance, TechCommitteeInstance};

use pallet_evm_precompile_blake2::Blake2F;
use pallet_evm_precompile_bn128::{Bn128Add, Bn128Mul, Bn128Pairing};
use pallet_evm_precompile_modexp::Modexp;
use pallet_evm_precompile_simple::{Identity, Ripemd160, Sha256};

use precompile_balance::BalancePrecompile;
use precompile_bfc_offences::BfcOffencesPrecompile;
use precompile_bfc_staking::BfcStakingPrecompile;
use precompile_bifrost_evm_tx_payment::BifrostTransactionPaymentPrecompile;
use precompile_blaze::BlazePrecompile;
use precompile_btc_registration_pool::BtcRegistrationPoolPrecompile;
use precompile_btc_socket_queue::BtcSocketQueuePrecompile;
use precompile_collective::CollectivePrecompile;
use precompile_governance::GovernancePrecompile;
use precompile_pq_account::{GatedECRecover, PqAccountPrecompile};
use precompile_pq_transaction::PqTransactionPrecompile;
use precompile_pq_verifier::PqVerifierPrecompile;
use precompile_relay_manager::RelayManagerPrecompile;
use precompile_svm_pda::SvmPdaPrecompile;
use precompile_tranche_custom_flows::{
	TrancheCustomFlowsPrecompile, TrancheCustomFlowsUniversalPrecompile,
};
use precompile_tranche_investments::TrancheInvestmentsPrecompile;
use precompile_tranche_investments_v2::TrancheInvestmentsV2Precompile;
use precompile_tranche_permissions::{
	TranchePermissionsPrecompile, TranchePermissionsUniversalPrecompile,
};
use precompile_tranche_system::{TrancheSystemPrecompile, TrancheSystemUniversalPrecompile};
use precompile_tranche_tx_registry::TrancheTxRegistryPrecompile;
use precompile_tranche_tx_registry_v2::TrancheTxRegistryV2Precompile;
use precompile_tranche_tx_registry_v3::TrancheTxRegistryV3Precompile;

use precompile_utils::precompile_set::*;

type EthereumPrecompilesChecks = (AcceptDelegateCall, CallableByContract, CallableByPrecompile);
type BifrostPrecompilesChecks = (CallableByContract, CallableByPrecompile);
// TranchePermissions calls out to the Hub-chain Orchestrator contract
// (Orchestrator.sendWhitelist) as a subcall when propagating a TrancheInvestor
// grant/revoke to a Spoke chain — needs `SubcallWithMaxNesting` or
// `handle.call` is rejected before it ever reaches Orchestrator.
type TranchePermissionsPrecompilesChecks =
	(CallableByContract, CallableByPrecompile, SubcallWithMaxNesting<0>);

#[precompile_utils::precompile_name_from_address]
pub type BifrostPrecompilesAt<R> = (
	// Ethereum precompiles:
	// We allow DELEGATECALL to stay compliant with Ethereum behavior.
	// `ecrecover` recovers nothing for a signer whose ECDSA is off (pallet-pq-account).
	PrecompileAt<AddressU64<1>, GatedECRecover<R>, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<2>, Sha256, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<3>, Ripemd160, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<4>, Identity, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<5>, Modexp, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<6>, Bn128Add, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<7>, Bn128Mul, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<8>, Bn128Pairing, EthereumPrecompilesChecks>,
	PrecompileAt<AddressU64<9>, Blake2F, EthereumPrecompilesChecks>,
	// BIFROST specific precompiles:
	PrecompileAt<AddressU64<256>, BtcRegistrationPoolPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<257>, BtcSocketQueuePrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<258>, BlazePrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<1024>, BfcStakingPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<1280>, BfcOffencesPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<2048>, GovernancePrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<
		AddressU64<2049>,
		CollectivePrecompile<R, CouncilInstance>,
		BifrostPrecompilesChecks,
	>,
	PrecompileAt<
		AddressU64<2050>,
		CollectivePrecompile<R, TechCommitteeInstance>,
		BifrostPrecompilesChecks,
	>,
	PrecompileAt<
		AddressU64<2051>,
		CollectivePrecompile<R, RelayExecutiveInstance>,
		BifrostPrecompilesChecks,
	>,
	PrecompileAt<AddressU64<4096>, BalancePrecompile<R>, BifrostPrecompilesChecks>,
	// Solana PDA derivation (Agave `find_program_address`) at 0x0900 — a stateless view the hub
	// uses to predict a Solana spoke's accounts at product creation.
	PrecompileAt<AddressU64<2304>, SvmPdaPrecompile, BifrostPrecompilesChecks>,
	// Post-quantum account keys at 0x0A00. Contracts may call the views; key changes still
	// require msg.sender == tx.origin inside the precompile.
	PrecompileAt<AddressU64<2560>, PqAccountPrecompile<R>, BifrostPrecompilesChecks>,
	// PQ signature `verify` (the PQ counterpart of ecrecover) at 0x0A01.
	PrecompileAt<AddressU64<2561>, PqVerifierPrecompile<R>, BifrostPrecompilesChecks>,
	// A PQ transaction's extra gas (`txExtraGas`, `initExtraGas`) at 0x0A02.
	PrecompileAt<AddressU64<2562>, PqTransactionPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<8192>, RelayManagerPrecompile<R>, BifrostPrecompilesChecks>,
	// Bifrost Transaction Payment Precompile at 0x0810 (2064)
	PrecompileAt<
		AddressU64<2064>,
		BifrostTransactionPaymentPrecompile<R>,
		BifrostPrecompilesChecks,
	>,
	PrecompileAt<AddressU64<512>, TrancheSystemPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<513>, TrancheInvestmentsPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<
		AddressU64<514>,
		TranchePermissionsPrecompile<R>,
		TranchePermissionsPrecompilesChecks,
	>,
	PrecompileAt<AddressU64<515>, TrancheTxRegistryPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<516>, TrancheCustomFlowsPrecompile<R>, BifrostPrecompilesChecks>,
	// v2 — a new 0x0300 block rather than continuing the 0x0200 tranche block (a fresh,
	// independent address range for pallets with their own storage/extrinsics, not an
	// addition to the existing v1 contracts) — laid out with the *same offsets as v1*
	// for whichever slot each v2 pallet corresponds to (system=+0, investments=+1,
	// permissions=+2, tx-registry=+3, custom-flows=+4), so only investments and
	// tx-registry (the two actually forked into v1/v2 — see
	// docs/tranche-tx-registry/settlement-leg-chunking-design.md) occupy a slot here;
	// 0x0300 (system's slot), 0x0302 (permissions' — freed when permissions was
	// un-forked back to the shared pallet) and 0x0304 (custom-flows') stay unused,
	// since none of those three are forked.
	PrecompileAt<AddressU64<769>, TrancheInvestmentsV2Precompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<AddressU64<771>, TrancheTxRegistryV2Precompile<R>, BifrostPrecompilesChecks>,
	// v3 tx-registry — a new 0x0700 block at the tx-registry offset (+3); universal
	// (bytes32 address / bytes tx hash) ABI only. See docs/tranche-tx-registry-v3/design.md.
	PrecompileAt<AddressU64<1795>, TrancheTxRegistryV3Precompile<R>, BifrostPrecompilesChecks>,
	// Non-EVM-compatible ("universal") interfaces of tranche-system/permissions/custom-flows
	// — the 0x0600 block, same per-pallet offsets as the EVM-only 0x0200 block. Same
	// storage; spoke-chain addresses are `bytes32` and foreign tx hashes `bytes` here,
	// while the 0x0200 precompiles keep their original EVM-only ABI.
	PrecompileAt<AddressU64<1536>, TrancheSystemUniversalPrecompile<R>, BifrostPrecompilesChecks>,
	PrecompileAt<
		AddressU64<1538>,
		TranchePermissionsUniversalPrecompile<R>,
		TranchePermissionsPrecompilesChecks,
	>,
	PrecompileAt<
		AddressU64<1540>,
		TrancheCustomFlowsUniversalPrecompile<R>,
		BifrostPrecompilesChecks,
	>,
);

type BifrostPrecompilesInner<R> = PrecompileSetBuilder<
	R,
	(PrecompilesInRangeInclusive<(AddressU64<1>, AddressU64<8192>), BifrostPrecompilesAt<R>>,),
>;

bifrost_common_runtime::impl_bifrost_precompiles!(crate::Runtime, BifrostPrecompilesInner);
