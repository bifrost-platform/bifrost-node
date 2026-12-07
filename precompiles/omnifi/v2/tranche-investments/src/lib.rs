#![cfg_attr(not(feature = "std"), no_std)]
#![warn(unused_crate_dependencies)]

use frame_support::dispatch::{GetDispatchInfo, PostDispatchInfo};
use frame_system::pallet_prelude::BlockNumberFor;
use pallet_tranche_investments_v2::{
	AdapterValuation, Allocation, AssetPosition, Call as InvestmentsCall, InvestmentApprovalInput,
	OrderType, TrancheSettle, MAX_ADAPTER_VALUATIONS, MAX_ALLOCATIONS, MAX_ASSET_POSITIONS,
	MAX_SETTLEMENT_REQUESTS,
};
use pallet_tranche_system::{AdapterKey, ProductId, VaultId};
use precompile_tranche_system::with_size_charged;
use precompile_utils::prelude::*;
use sp_core::{ConstU32, H160, H256, U256};
use sp_runtime::{traits::Dispatchable, BoundedVec};
use sp_std::{marker::PhantomData, vec::Vec};

// ---------------------------------------------------------------------------
// Event log selectors
// ---------------------------------------------------------------------------

pub(crate) const SELECTOR_LOG_INVESTMENT_REQUESTED: [u8; 32] =
	keccak256!("InvestmentRequested(uint64,bytes32,uint256,uint64,bytes32,bytes32,uint256,uint8)");
pub(crate) const SELECTOR_LOG_INVESTMENT_APPROVED: [u8; 32] =
	keccak256!("InvestmentApproved(uint64,bytes32,uint256,(bytes32,uint64,uint256)[],uint256)");
pub(crate) const SELECTOR_LOG_ADAPTER_VALUATIONS_RECORDED: [u8; 32] = keccak256!(
	"AdapterValuationsRecorded(uint64,uint256,(uint64,bytes32,uint256,uint64,uint256,(bytes32,uint256,uint256,uint256,bool)[])[])"
);
pub(crate) const SELECTOR_LOG_TRANCHE_SETTLEMENT_RECORDED: [u8; 32] =
	keccak256!("TrancheSettlementRecorded(uint64,uint256,uint256,uint256)");
pub(crate) const SELECTOR_LOG_INVESTMENT_REFUNDED: [u8; 32] =
	keccak256!("InvestmentRefunded(uint64,bytes32)");

// ---------------------------------------------------------------------------
// interface.sol struct <-> tuple mappings
// ---------------------------------------------------------------------------

/// `Allocation` — (adapter_address, adapter_chain_id, amount)
type EvmAllocation = (H256, u64, U256);
/// `InvestmentApprovalInput` — (request_id, allocations, receivable_amount)
type EvmInvestmentApprovalInput = (H256, Vec<EvmAllocation>, U256);
/// `AssetPosition` — (asset, amount, priceUsd, usdValue, counted)
type EvmAssetPosition = (H256, U256, U256, U256, bool);
/// `AdapterValuation` — (chainId, adapter, epochId, valuationCutoff, principal, positions)
type EvmAdapterValuation = (u64, H256, U256, u64, U256, Vec<EvmAssetPosition>);

/// An ABI array whose length is checked by the decoder. Decoding runs before the function
/// body, so before the role check and any gas charge, and array items may all point at
/// the same calldata: an unbounded nested array costs N×M×K decodes for N+M+K words of input.
type AbiVec<T, const N: u32> = precompile_utils::solidity::codec::BoundedVec<T, ConstU32<N>>;
type AbiApprovals =
	AbiVec<(H256, AbiVec<EvmAllocation, MAX_ALLOCATIONS>, U256), MAX_SETTLEMENT_REQUESTS>;
type AbiAdapterValuations = AbiVec<
	(u64, H256, U256, u64, U256, AbiVec<EvmAssetPosition, MAX_ASSET_POSITIONS>),
	MAX_ADAPTER_VALUATIONS,
>;

fn plain_approvals(approvals: AbiApprovals) -> Vec<EvmInvestmentApprovalInput> {
	Vec::from(approvals).into_iter().map(|(id, a, r)| (id, a.into(), r)).collect()
}

fn plain_adapter_valuations(valuations: AbiAdapterValuations) -> Vec<EvmAdapterValuation> {
	Vec::from(valuations)
		.into_iter()
		.map(|(c, a, e, v, p, ps)| (c, a, e, v, p, ps.into()))
		.collect()
}
/// `TrancheSettle` — (vault_chain_id, vault_address, tranche_nav, share_price,
/// units_outstanding, principal)
type EvmTrancheSettle = (u64, H256, U256, U256, U256, U256);
/// `VaultInput` — (chain_id, vault_address)
type EvmVaultInput = (u64, H256);
/// `ChainSettlement` — (chain_id, share_prices, tranche_navs), one entry per chain that has
/// at least one tranche — see `get_last_settlement`'s doc comment on why this is chain-grouped
/// rather than one flat pair of arrays (tranche priority became chain-scoped, not
/// product-wide, in `pallet-tranche-system` — see `TrancheInput`'s doc comment there).
type EvmChainSettlement = (u64, Vec<U256>, Vec<U256>);
/// `SettlementStateEntry` — (settlement_id, tranches, pending_deposit_assets, product_nav,
/// recorded_at, timestamp), the `get_settlement_state` tuple with `settlement_id` prepended
/// so `get_settlement_states`' batch of them is self-describing.
type EvmSettlementStateEntry = (U256, Vec<EvmTrancheSettle>, U256, U256, U256, U256);
/// `AdapterValuationsEntry` — (settlement_id, valuations), the `get_adapter_valuations` return
/// value with `settlement_id` prepended so `get_settlement_adapter_valuations`' batch of them
/// is self-describing.
type EvmAdapterValuationsEntry = (U256, Vec<EvmAdapterValuation>);

/// Upper bound on `get_pending_requests`'s `limit` — caps the page size so a
/// single `eth_call` can't be asked to serialize an unbounded response.
/// Rejected (not silently clamped) if exceeded, same "catch caller bugs early"
/// convention as the sentinel-gated params in `precompile-tranche-tx-registry`.
/// (Unrelated to `bp_tranche::history::HISTORY_PAGE_SIZE` — this pages pending
/// requests, not the paged-history storage.)
const MAX_HISTORY_PAGE_SIZE: u64 = 50;

// ---------------------------------------------------------------------------
// Precompile
// ---------------------------------------------------------------------------

/// A precompile that wraps `pallet_tranche_investments_v2`'s `record_*` extrinsics.
///
/// Called exclusively by the calling product's registered Valuation contract
/// — not by a Gateway. Every function reads `pallet-tranche-system`'s
/// `Products` storage directly to confirm `handle.context().caller` equals
/// that product's registered `valuation.valuation_address`, before
/// constructing `pallet_tranche_investments_v2::Origin::Valuation` — the pallet
/// itself trusts that check happened here and doesn't re-verify it (see
/// `Origin::Valuation`'s doc comment in `pallet_tranche_investments_v2`).
pub struct TrancheInvestmentsV2Precompile<Runtime>(PhantomData<Runtime>);

#[precompile_utils::precompile]
impl<Runtime> TrancheInvestmentsV2Precompile<Runtime>
where
	Runtime: pallet_tranche_investments_v2::Config
		+ pallet_tranche_system::Config
		+ pallet_evm::Config
		+ frame_system::Config,
	Runtime::RuntimeCall: Dispatchable<PostInfo = PostDispatchInfo> + GetDispatchInfo,
	Runtime::RuntimeCall: From<InvestmentsCall<Runtime>>,
	Runtime::RuntimeOrigin: From<pallet_tranche_investments_v2::Origin>,
	BlockNumberFor<Runtime>: Into<U256>,
{
	/// Record a pending deposit or redeem request. See
	/// `pallet_tranche_investments_v2::record_investment_request`'s doc comment.
	///
	/// @param order_type 0 = redeem, 1 = deposit
	#[precompile::public(
		"record_investment_request(uint64,bytes32,uint256,uint64,bytes32,bytes32,uint256,uint8)"
	)]
	fn record_investment_request(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		request_id: H256,
		settlement_id: U256,
		vault_chain_id: u64,
		vault_address: H256,
		investor_address: H256,
		amount: U256,
		order_type: u8,
	) -> EvmResult {
		let caller = handle.context().caller;
		ensure_caller_is_valuation::<Runtime>(handle, product_id, caller)?;
		let decoded_order_type = decode_order_type(order_type)?;

		let call = InvestmentsCall::<Runtime>::record_investment_request {
			product_id,
			request_id,
			settlement_id,
			vault_chain_id,
			vault_address,
			investor_address,
			amount,
			order_type: decoded_order_type,
		};
		RuntimeHelper::<Runtime>::try_dispatch(
			handle,
			pallet_tranche_investments_v2::Origin::Valuation.into(),
			call,
			0,
		)?;

		let event = log1(
			handle.context().address,
			SELECTOR_LOG_INVESTMENT_REQUESTED,
			solidity::encode_event_data((
				product_id,
				request_id,
				settlement_id,
				vault_chain_id,
				vault_address,
				investor_address,
				amount,
				order_type,
			)),
		);
		handle.record_log_costs(&[&event])?;
		event.record(handle)?;

		Ok(())
	}

	/// Record a pending request's full approval. See
	/// `pallet_tranche_investments_v2::record_investment_approval`'s doc comment.
	#[precompile::public(
		"record_investment_approval(uint64,bytes32,uint256,(bytes32,uint64,uint256)[],uint256)"
	)]
	fn record_investment_approval(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		request_id: H256,
		settlement_id: U256,
		allocations: AbiVec<EvmAllocation, MAX_ALLOCATIONS>,
		receivable_amount: U256,
	) -> EvmResult {
		let allocations: Vec<EvmAllocation> = allocations.into();
		let caller = handle.context().caller;
		ensure_caller_is_valuation::<Runtime>(handle, product_id, caller)?;
		let bounded_allocations = decode_allocations(&allocations)?;

		let call = InvestmentsCall::<Runtime>::record_investment_approval {
			product_id,
			request_id,
			settlement_id,
			allocations: bounded_allocations,
			receivable_amount,
		};
		RuntimeHelper::<Runtime>::try_dispatch(
			handle,
			pallet_tranche_investments_v2::Origin::Valuation.into(),
			call,
			0,
		)?;

		let event = log1(
			handle.context().address,
			SELECTOR_LOG_INVESTMENT_APPROVED,
			solidity::encode_event_data((
				product_id,
				request_id,
				settlement_id,
				allocations,
				receivable_amount,
			)),
		);
		handle.record_log_costs(&[&event])?;
		event.record(handle)?;

		Ok(())
	}

	/// Batch form of `record_investment_approval`. See
	/// `pallet_tranche_investments_v2::record_investment_approvals`'s doc comment.
	#[precompile::public(
		"record_investment_approvals(uint64,uint256,(bytes32,(bytes32,uint64,uint256)[],uint256)[])"
	)]
	fn record_investment_approvals(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		settlement_id: U256,
		approvals: AbiApprovals,
	) -> EvmResult {
		let approvals = plain_approvals(approvals);
		let caller = handle.context().caller;
		ensure_caller_is_valuation::<Runtime>(handle, product_id, caller)?;
		let bounded_approvals = decode_investment_approvals(&approvals)?;

		let call = InvestmentsCall::<Runtime>::record_investment_approvals {
			product_id,
			settlement_id,
			approvals: bounded_approvals,
		};
		RuntimeHelper::<Runtime>::try_dispatch(
			handle,
			pallet_tranche_investments_v2::Origin::Valuation.into(),
			call,
			0,
		)?;

		// One InvestmentApproved log per entry, same shape a caller would see from
		// `record_investment_approval` — so an indexer watching that event doesn't
		// need to special-case this batch entry point.
		for (request_id, allocations, receivable_amount) in approvals {
			let event = log1(
				handle.context().address,
				SELECTOR_LOG_INVESTMENT_APPROVED,
				solidity::encode_event_data((
					product_id,
					request_id,
					settlement_id,
					allocations,
					receivable_amount,
				)),
			);
			handle.record_log_costs(&[&event])?;
			event.record(handle)?;
		}

		Ok(())
	}

	/// Record the finalized per-Adapter NAV breakdown for a settlement. See
	/// `pallet_tranche_investments_v2::record_adapter_valuations`'s doc comment.
	#[precompile::public(
		"record_adapter_valuations(uint64,uint256,(uint64,bytes32,uint256,uint64,uint256,(bytes32,uint256,uint256,uint256,bool)[])[])"
	)]
	fn record_adapter_valuations(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		settlement_id: U256,
		valuations: AbiAdapterValuations,
	) -> EvmResult {
		let valuations = plain_adapter_valuations(valuations);
		let caller = handle.context().caller;
		ensure_caller_is_valuation::<Runtime>(handle, product_id, caller)?;
		let bounded_valuations = decode_adapter_valuations(&valuations)?;

		let call = InvestmentsCall::<Runtime>::record_adapter_valuations {
			product_id,
			settlement_id,
			valuations: bounded_valuations,
		};
		RuntimeHelper::<Runtime>::try_dispatch(
			handle,
			pallet_tranche_investments_v2::Origin::Valuation.into(),
			call,
			0,
		)?;

		let event = log1(
			handle.context().address,
			SELECTOR_LOG_ADAPTER_VALUATIONS_RECORDED,
			solidity::encode_event_data((product_id, settlement_id, valuations)),
		);
		handle.record_log_costs(&[&event])?;
		event.record(handle)?;

		Ok(())
	}

	/// Record the post-waterfall per-tranche settlement result, plus the
	/// product's finalized aggregate NAV. See
	/// `pallet_tranche_investments_v2::record_settlement`'s doc comment.
	#[precompile::public(
		"record_settlement(uint64,uint256,(uint64,bytes32,uint256,uint256,uint256,uint256)[],uint256,uint256)"
	)]
	fn record_settlement(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		settlement_id: U256,
		tranches: AbiVec<EvmTrancheSettle, { pallet_tranche_system::MAX_TRANCHE_INPUTS }>,
		pending_deposit_assets: U256,
		product_nav: U256,
	) -> EvmResult {
		let tranches: Vec<EvmTrancheSettle> = tranches.into();
		let caller = handle.context().caller;
		ensure_caller_is_valuation::<Runtime>(handle, product_id, caller)?;
		let bounded_tranches = decode_tranche_settles(&tranches)?;

		let call = InvestmentsCall::<Runtime>::record_settlement {
			product_id,
			settlement_id,
			tranches: bounded_tranches,
			pending_deposit_assets,
			product_nav,
		};
		RuntimeHelper::<Runtime>::try_dispatch(
			handle,
			pallet_tranche_investments_v2::Origin::Valuation.into(),
			call,
			0,
		)?;

		let event = log1(
			handle.context().address,
			SELECTOR_LOG_TRANCHE_SETTLEMENT_RECORDED,
			solidity::encode_event_data((
				product_id,
				settlement_id,
				pending_deposit_assets,
				product_nav,
			)),
		);
		handle.record_log_costs(&[&event])?;
		event.record(handle)?;

		Ok(())
	}

	/// Record that a pending request was refunded instead of approved. See
	/// `pallet_tranche_investments_v2::record_investment_refund`'s doc comment.
	#[precompile::public("record_investment_refund(uint64,bytes32)")]
	fn record_investment_refund(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		request_id: H256,
	) -> EvmResult {
		let caller = handle.context().caller;
		ensure_caller_is_valuation::<Runtime>(handle, product_id, caller)?;

		let call = InvestmentsCall::<Runtime>::record_investment_refund { product_id, request_id };
		RuntimeHelper::<Runtime>::try_dispatch(
			handle,
			pallet_tranche_investments_v2::Origin::Valuation.into(),
			call,
			0,
		)?;

		let event = log1(
			handle.context().address,
			SELECTOR_LOG_INVESTMENT_REFUNDED,
			solidity::encode_event_data((product_id, request_id)),
		);
		handle.record_log_costs(&[&event])?;
		event.record(handle)?;

		Ok(())
	}

	/// Read a product's current settlement_id — the value most recently passed to
	/// `record_settlement`. Zero if the product has never settled yet.
	///
	/// @param product_id The product to look up
	#[precompile::public("get_settlement_id(uint64)")]
	#[precompile::view]
	fn get_settlement_id(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
	) -> EvmResult<U256> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;
		Ok(pallet_tranche_investments_v2::LastSettlementId::<Runtime>::get(product_id)
			.unwrap_or_default())
	}

	/// Enumerate pending (unapproved) request IDs for a product, scoped to one
	/// settlement batch, with offset/limit pagination.
	///
	/// @param product_id    The product to look up
	/// @param settlement_id Only requests recorded against this settlement cycle are returned
	/// @param offset        Number of matching entries to skip
	/// @param limit         Maximum number of entries to return — MUST NOT exceed
	/// MAX_HISTORY_PAGE_SIZE (rejected, not clamped), same as
	/// TrancheTxRegistry's get_investor_request_history/get_investor_receive_history
	#[precompile::public("get_pending_requests(uint64,uint256,uint256,uint256)")]
	#[precompile::view]
	fn get_pending_requests(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		settlement_id: U256,
		offset: U256,
		limit: U256,
	) -> EvmResult<Vec<H256>> {
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;
		if limit > U256::from(MAX_HISTORY_PAGE_SIZE) {
			return Err(revert("limit exceeds MAX_HISTORY_PAGE_SIZE"));
		}
		let offset = to_u64(offset)?;
		let limit = to_u64(limit)?;

		let mut ids = Vec::new();
		let mut skipped = 0u64;
		let mut collected = 0u64;
		for (request_id, requested) in
			pallet_tranche_investments_v2::RequestedInvestments::<Runtime>::iter_prefix(product_id)
		{
			// One charge per entry `iter_prefix` actually yields — not once per
			// function call — since a caller can force many more entries to be
			// scanned (and filtered out below) than `limit` ever returns.
			handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
			if requested.settlement_id != settlement_id {
				continue;
			}
			if skipped < offset {
				skipped += 1;
				continue;
			}
			if collected >= limit {
				break;
			}
			ids.push(request_id);
			collected += 1;
		}
		Ok(ids)
	}

	/// Read a single request's current state — pending, approved or refunded.
	///
	/// @param product_id The product the request belongs to
	/// @param request_id The request to look up
	/// @return investor, vault_chain_id, vault, amount, settlement_id, order_type, status
	/// (status: 0 = pending, 1 = approved, 2 = refunded)
	#[precompile::public("get_request(uint64,bytes32)")]
	#[precompile::view]
	fn get_request(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		request_id: H256,
	) -> EvmResult<(H256, u64, H256, U256, U256, u8, u8)> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;

		if let Some(requested) = pallet_tranche_investments_v2::RequestedInvestments::<Runtime>::get(
			product_id, request_id,
		) {
			return Ok((
				requested.investor_address,
				requested.vault.chain_id,
				requested.vault.vault_address,
				requested.amount,
				requested.settlement_id,
				encode_order_type(requested.order_type),
				0u8,
			));
		}
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		if let Some(approved) = pallet_tranche_investments_v2::ApprovedInvestments::<Runtime>::get(
			product_id, request_id,
		) {
			let requested = &approved.requested;
			return Ok((
				requested.investor_address,
				requested.vault.chain_id,
				requested.vault.vault_address,
				requested.amount,
				approved.settlement_id,
				encode_order_type(requested.order_type),
				1u8,
			));
		}
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		if let Some(refunded) = pallet_tranche_investments_v2::RefundedInvestments::<Runtime>::get(
			product_id, request_id,
		) {
			let requested = &refunded.requested;
			return Ok((
				requested.investor_address,
				requested.vault.chain_id,
				requested.vault.vault_address,
				requested.amount,
				requested.settlement_id,
				encode_order_type(requested.order_type),
				2u8,
			));
		}
		Err(revert("request not found"))
	}

	/// Read a tranche's outstanding units and Senior principal claim, as of the
	/// product's most recently recorded settlement.
	///
	/// @param product_id The product the tranche belongs to
	/// @param tranche    The tranche's identifying vault (chain_id, vault_address)
	/// @return units_outstanding, principal
	#[precompile::public("get_tranche_state(uint64,(uint64,bytes32))")]
	#[precompile::view]
	fn get_tranche_state(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		tranche: EvmVaultInput,
	) -> EvmResult<(U256, U256)> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;
		let (chain_id, vault_address) = tranche;
		let vault = VaultId { chain_id, vault_address };

		let last_id = pallet_tranche_investments_v2::LastSettlementId::<Runtime>::get(product_id)
			.ok_or_else(|| revert("product has no recorded settlement"))?;
		let settlement = with_size_charged(
			handle,
			pallet_tranche_investments_v2::Settlements::<Runtime>::get(product_id, last_id),
		)?
		.ok_or_else(|| revert("product has no recorded settlement"))?;
		let settle = settlement
			.tranches
			.iter()
			.find(|s| s.vault == vault)
			.ok_or_else(|| revert("tranche not found in latest settlement"))?;
		Ok((settle.units_outstanding, settle.principal))
	}

	/// Read a product's pending (unconfirmed) deposit total, as of the product's
	/// most recently recorded settlement. Zero if the product has never settled.
	///
	/// @param product_id The product to look up
	#[precompile::public("get_pending_deposit_assets(uint64)")]
	#[precompile::view]
	fn get_pending_deposit_assets(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
	) -> EvmResult<U256> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;
		let Some(last_id) =
			pallet_tranche_investments_v2::LastSettlementId::<Runtime>::get(product_id)
		else {
			return Ok(U256::zero());
		};
		Ok(with_size_charged(
			handle,
			pallet_tranche_investments_v2::Settlements::<Runtime>::get(product_id, last_id),
		)?
		.map(|s| s.pending_deposit_assets)
		.unwrap_or_default())
	}

	/// Read a product's most recently recorded settlement: its settlement_id, each
	/// tranche's share price/NAV grouped by chain (tranche priority — and so this
	/// grouping — is scoped per chain in `pallet-tranche-system`, not product-wide; see
	/// `TrancheInput`'s doc comment there for why cross-chain tranche ordering was never
	/// meaningful to begin with), and the product's finalized aggregate NAV.
	///
	/// `chains` is ordered by ascending `chain_id`; within each chain's own entry,
	/// `share_prices`/`tranche_navs` are ordered by that chain's own tranche priority (see
	/// TrancheSystem's `get_tranches`), NOT the order Valuation happened to submit them in.
	///
	/// @param product_id The product to look up
	#[precompile::public("get_last_settlement(uint64)")]
	#[precompile::view]
	fn get_last_settlement(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
	) -> EvmResult<(U256, Vec<EvmChainSettlement>, U256)> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;

		// Checked first, before any pallet-tranche-investments storage reads below —
		// a single-chain product structurally can never have anything recorded there
		// (see `SingleChainProductDetails`'s doc comment), so there's no point
		// reading further only to hit a less specific "not found" error.
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		let product =
			with_size_charged(handle, pallet_tranche_system::Products::<Runtime>::get(product_id))?
				.ok_or_else(|| revert("product not found"))?;
		let product = match product {
			pallet_tranche_system::ProductDetails::Multichain(product) => product,
			pallet_tranche_system::ProductDetails::SingleChain(_) => {
				return Err(revert("product is a single-chain product; not tracked here"))
			},
		};

		let last_id = pallet_tranche_investments_v2::LastSettlementId::<Runtime>::get(product_id)
			.ok_or_else(|| revert("product has no recorded settlement"))?;
		let settlement = with_size_charged(
			handle,
			pallet_tranche_investments_v2::Settlements::<Runtime>::get(product_id, last_id),
		)?
		.ok_or_else(|| revert("product has no recorded settlement"))?;
		let product_nav =
			pallet_tranche_investments_v2::ProductNavs::<Runtime>::get(product_id, last_id)
				.ok_or_else(|| revert("product has no recorded settlement"))?;

		let mut chains = Vec::with_capacity(product.tranches.len());
		for (chain_id, chain_tranches) in product.tranches.iter() {
			let mut share_prices = Vec::with_capacity(chain_tranches.len());
			let mut tranche_navs = Vec::with_capacity(chain_tranches.len());
			for tranche in chain_tranches.iter() {
				let settle = settlement
					.tranches
					.iter()
					.find(|s| s.vault == tranche.vault)
					.ok_or_else(|| revert("tranche missing from latest settlement"))?;
				share_prices.push(settle.share_price);
				tranche_navs.push(settle.tranche_nav);
			}
			chains.push((*chain_id, share_prices, tranche_navs));
		}

		Ok((last_id, chains, product_nav))
	}

	/// Read one specific settlement's full state — unlike `get_last_settlement` (which
	/// only ever reads the product's most recent one), this looks up any `settlement_id`
	/// that's ever been recorded for `product_id`. Returns the raw per-tranche breakdown
	/// (`TrancheSettle[]`, keyed by vault rather than pre-matched against
	/// `pallet-tranche-system`'s tranche ordering the way `get_last_settlement`'s
	/// `share_prices`/`tranche_navs` arrays are) alongside `pending_deposit_assets`,
	/// `product_nav`, and both write-time fields (`recorded_at`/`timestamp` — see
	/// `Settlement`'s own doc comment for why both exist).
	///
	/// Reverts if no settlement with this `settlement_id` was ever recorded for
	/// `product_id` — same convention as `get_last_settlement`.
	///
	/// @param product_id    The product the settlement belongs to
	/// @param settlement_id The settlement to look up
	/// @return tranches Per-tranche breakdown, one entry per tranche settled
	/// @return pending_deposit_assets Product-level pending/unconfirmed deposit total as of
	/// this settlement
	/// @return product_nav Product's finalized aggregate NAV as of this settlement
	/// @return recorded_at This chain's own block number when this settlement was recorded
	/// @return timestamp This chain's `pallet_timestamp` value (ms since Unix epoch) at the
	/// same moment as `recorded_at`
	#[precompile::public("get_settlement_state(uint64,uint256)")]
	#[precompile::view]
	fn get_settlement_state(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		settlement_id: U256,
	) -> EvmResult<(Vec<EvmTrancheSettle>, U256, U256, U256, U256)> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;

		let settlement = with_size_charged(
			handle,
			pallet_tranche_investments_v2::Settlements::<Runtime>::get(product_id, settlement_id),
		)?
		.ok_or_else(|| revert("settlement not found"))?;

		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		let product_nav =
			pallet_tranche_investments_v2::ProductNavs::<Runtime>::get(product_id, settlement_id)
				.ok_or_else(|| revert("settlement not found"))?;

		let tranches = settlement
			.tranches
			.iter()
			.map(|settle| {
				(
					settle.vault.chain_id,
					settle.vault.vault_address,
					settle.tranche_nav,
					settle.share_price,
					settle.units_outstanding,
					settle.principal,
				)
			})
			.collect();

		Ok((
			tranches,
			settlement.pending_deposit_assets,
			product_nav,
			settlement.recorded_at.into(),
			settlement.timestamp.into(),
		))
	}

	/// Page through a product's recorded settlements, most-recent first — batches what
	/// would otherwise be one `get_settlement_state` call per `settlement_id` into a
	/// single `eth_call`, for the same reason `get_investor_request_history`/
	/// `get_investor_receive_history` exist on `precompile-tranche-tx-registry`.
	///
	/// Unlike those, this isn't backed by a separate paged-history storage list —
	/// `settlement_id` is itself a monotonically increasing counter the Valuation
	/// Contract assigns (see `LastSettlementId`'s doc comment), so this walks
	/// `settlement_id` directly downward from the product's latest to `1`. A
	/// `settlement_id` with nothing recorded for it is examined (gas charged) but not
	/// counted against `offset`/`limit` — same "filter mismatch" convention as
	/// `get_pending_requests`. This also covers the (should-never-happen, since
	/// `record_settlement` writes `Settlements`/`ProductNavs` together atomically) case
	/// where a `settlement_id` has tranche data recorded but no `product_nav`: it's
	/// skipped rather than reported with a fabricated zero NAV — same defensive
	/// treatment `get_settlement_state` gives the same condition by reverting.
	///
	/// `limit` MUST NOT exceed `MAX_HISTORY_PAGE_SIZE` (rejected, not clamped) — same
	/// convention as `get_pending_requests`. `offset` has no upper bound; gas is charged
	/// per `settlement_id` actually examined, not per entry returned — same tradeoff as
	/// `get_pending_requests`'s `offset`. Returns an empty array (not a revert) if the
	/// product has never settled, or if `offset` walks past `settlement_id` `1`.
	///
	/// @param product_id The product to look up
	/// @param offset     How many of the most-recent recorded settlements to skip
	/// @param limit      Max entries to return — MUST NOT exceed MAX_HISTORY_PAGE_SIZE
	/// @return entries Up to `limit` settlements, most-recent first
	/// @return total   The product's latest settlement_id (0 if never settled) — an upper
	/// bound on how many settlements could exist, not a count of how many `entries` this
	/// call (or any single call) actually returns
	#[precompile::public("get_settlement_states(uint64,uint256,uint256)")]
	#[precompile::view]
	fn get_settlement_states(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		offset: U256,
		limit: U256,
	) -> EvmResult<(Vec<EvmSettlementStateEntry>, U256)> {
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;
		if limit > U256::from(MAX_HISTORY_PAGE_SIZE) {
			return Err(revert("limit exceeds MAX_HISTORY_PAGE_SIZE"));
		}
		let offset = to_u64(offset)?;
		let limit = to_u64(limit)?;

		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		let Some(last_id) =
			pallet_tranche_investments_v2::LastSettlementId::<Runtime>::get(product_id)
		else {
			return Ok((Vec::new(), U256::zero()));
		};

		let entries = walk_recent_settlements(handle, last_id, offset, limit, |handle, id| {
			// One charge per `settlement_id` examined, not per entry returned — see
			// `get_pending_requests`'s identical rationale.
			handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
			let Some(settlement) = with_size_charged(
				handle,
				pallet_tranche_investments_v2::Settlements::<Runtime>::get(product_id, id),
			)?
			else {
				return Ok(None);
			};
			// `record_settlement` always writes `Settlements`/`ProductNavs`/
			// `LastSettlementId` together — see that extrinsic's doc comment — so this
			// should never actually miss for any settlement recorded through it. Still
			// treated as "no match" rather than defaulting to zero (`get_settlement_state`
			// reverts on the same condition): fabricating a `0` NAV here would be
			// indistinguishable from a genuinely recorded zero NAV.
			handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
			let Some(product_nav) =
				pallet_tranche_investments_v2::ProductNavs::<Runtime>::get(product_id, id)
			else {
				return Ok(None);
			};
			let tranches = settlement
				.tranches
				.iter()
				.map(|settle| {
					(
						settle.vault.chain_id,
						settle.vault.vault_address,
						settle.tranche_nav,
						settle.share_price,
						settle.units_outstanding,
						settle.principal,
					)
				})
				.collect();
			Ok(Some((
				id,
				tranches,
				settlement.pending_deposit_assets,
				product_nav,
				settlement.recorded_at.into(),
				settlement.timestamp.into(),
			)))
		})?;

		Ok((entries, last_id))
	}

	/// Read one settlement's full per-Adapter NAV breakdown, as recorded by
	/// `record_adapter_valuations` — one entry per Adapter, each with its own
	/// per-asset position breakdown. No other function exposes this; it's only
	/// otherwise observable via `AdapterValuationsRecorded`.
	///
	/// Reverts if no Adapter valuations were ever recorded for this
	/// `(product_id, settlement_id)` — same convention as `get_settlement_state`.
	///
	/// @param product_id    The product the settlement belongs to
	/// @param settlement_id The settlement to look up
	/// @return valuations Per-Adapter NAV breakdown, one entry per Adapter
	#[precompile::public("get_adapter_valuations(uint64,uint256)")]
	#[precompile::view]
	fn get_adapter_valuations(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		settlement_id: U256,
	) -> EvmResult<Vec<EvmAdapterValuation>> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;

		let valuations = with_size_charged(
			handle,
			pallet_tranche_investments_v2::AdapterValuations::<Runtime>::get(
				product_id,
				settlement_id,
			),
		)?
		.ok_or_else(|| revert("adapter valuations not found"))?;

		Ok(valuations.iter().map(encode_adapter_valuation).collect())
	}

	/// Page through a product's recorded per-Adapter NAV breakdowns across settlements,
	/// most-recent first — batches what would otherwise be one `get_adapter_valuations`
	/// call per `settlement_id` into a single `eth_call`. Same walk-`settlement_id`
	/// -downward strategy as `get_settlement_states` (see its doc comment for why there's
	/// no separate paged-history storage backing this).
	///
	/// Not every `settlement_id` up to `total` necessarily has Adapter valuations recorded
	/// — `record_adapter_valuations` is a separate call from `record_settlement`, so a
	/// `settlement_id` missing one is examined (gas charged) but not counted against
	/// `offset`/`limit`, same "filter mismatch" convention as `get_pending_requests`/
	/// `get_settlement_states`.
	///
	/// `limit` MUST NOT exceed `MAX_HISTORY_PAGE_SIZE` (rejected, not clamped). `offset`
	/// has no upper bound; gas is charged per `settlement_id` examined, not per entry
	/// returned. Returns an empty array (not a revert) if the product has never settled,
	/// or if `offset` walks past `settlement_id` `1`.
	///
	/// @param product_id The product to look up
	/// @param offset     How many of the most-recent recorded entries to skip
	/// @param limit      Max entries to return — MUST NOT exceed MAX_HISTORY_PAGE_SIZE
	/// @return entries Up to `limit` (settlement_id, valuations) pairs, most-recent first
	/// @return total   The product's latest settlement_id (0 if never settled) — an upper
	/// bound on how many entries could exist, not a count of how many actually have
	/// Adapter valuations recorded
	#[precompile::public("get_settlement_adapter_valuations(uint64,uint256,uint256)")]
	#[precompile::view]
	fn get_settlement_adapter_valuations(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		offset: U256,
		limit: U256,
	) -> EvmResult<(Vec<EvmAdapterValuationsEntry>, U256)> {
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;
		if limit > U256::from(MAX_HISTORY_PAGE_SIZE) {
			return Err(revert("limit exceeds MAX_HISTORY_PAGE_SIZE"));
		}
		let offset = to_u64(offset)?;
		let limit = to_u64(limit)?;

		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		let Some(last_id) =
			pallet_tranche_investments_v2::LastSettlementId::<Runtime>::get(product_id)
		else {
			return Ok((Vec::new(), U256::zero()));
		};

		let entries = walk_recent_settlements(handle, last_id, offset, limit, |handle, id| {
			handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
			let Some(valuations) = with_size_charged(
				handle,
				pallet_tranche_investments_v2::AdapterValuations::<Runtime>::get(product_id, id),
			)?
			else {
				return Ok(None);
			};
			let encoded = valuations.iter().map(encode_adapter_valuation).collect();
			Ok(Some((id, encoded)))
		})?;

		Ok((entries, last_id))
	}

	/// Read a request's approval details.
	///
	/// @param product_id The product the request belongs to
	/// @param request_id The request to look up
	/// @return settlement_id, receivable_amount, status (always 1 = approved; reverts if
	/// no approval is recorded for `request_id`)
	#[precompile::public("get_approval(uint64,bytes32)")]
	#[precompile::view]
	fn get_approval(
		handle: &mut impl PrecompileHandle,
		product_id: ProductId,
		request_id: H256,
	) -> EvmResult<(U256, U256, u8)> {
		handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
		ensure_not_single_chain_product::<Runtime>(handle, product_id)?;
		let approved = pallet_tranche_investments_v2::ApprovedInvestments::<Runtime>::get(
			product_id, request_id,
		)
		.ok_or_else(|| revert("approval not found"))?;
		Ok((approved.settlement_id, approved.receivable_amount, 1u8))
	}
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Shared walk-`settlement_id`-downward-with-offset/limit skeleton behind
/// `get_settlement_states`/`get_settlement_adapter_valuations` — both walk a
/// product's `settlement_id` space from `last_id` down to `1`, skipping `offset`
/// matches and then collecting up to `limit` of them, most-recent first.
///
/// `try_build` does the actual per-`settlement_id` lookup/encoding and decides what
/// "matches": `Ok(Some(item))` counts against `offset`/`limit`, `Ok(None)` means this
/// `settlement_id` was examined but doesn't count (no data recorded for it, or data
/// inconsistent in a way the caller has decided to treat as absent) — same "filter
/// mismatch" convention `get_pending_requests` uses. This helper does no storage
/// reads or gas charging of its own; `try_build` is responsible for both.
fn walk_recent_settlements<H, T>(
	handle: &mut H,
	last_id: U256,
	offset: u64,
	limit: u64,
	mut try_build: impl FnMut(&mut H, U256) -> EvmResult<Option<T>>,
) -> EvmResult<Vec<T>>
where
	H: PrecompileHandle,
{
	let mut entries = Vec::new();
	let mut skipped = 0u64;
	let mut collected = 0u64;
	let mut id = last_id;
	while !id.is_zero() && collected < limit {
		if let Some(item) = try_build(handle, id)? {
			if skipped < offset {
				skipped += 1;
			} else {
				entries.push(item);
				collected += 1;
			}
		}
		id -= U256::one();
	}
	Ok(entries)
}

/// Reverts if `product_id` is a registered single-chain product — this whole
/// precompile only ever tracks Multichain products (a single-chain product's
/// equivalent state lives in its own mirrored Ledger contract instead, see
/// `SingleChainProductDetails`'s doc comment). A no-op if `product_id`
/// doesn't exist at all, or is a Multichain product — each view function's
/// own "not found"/default-value handling further down is unaffected by this
/// check either way. Charges gas for the `Products` read it performs.
fn ensure_not_single_chain_product<Runtime>(
	handle: &mut impl PrecompileHandle,
	product_id: ProductId,
) -> EvmResult
where
	Runtime: pallet_tranche_system::Config + pallet_evm::Config,
{
	handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
	if let Some(pallet_tranche_system::ProductDetails::SingleChain(_)) =
		with_size_charged(handle, pallet_tranche_system::Products::<Runtime>::get(product_id))?
	{
		return Err(revert("product is a single-chain product; not tracked here"));
	}
	Ok(())
}

/// Reads `pallet-tranche-system`'s `Products` storage directly to confirm
/// `caller` equals `product_id`'s registered Valuation contract address. Charges the
/// read first: any account reaches this check, with a `product_id` of its choosing.
fn ensure_caller_is_valuation<Runtime>(
	handle: &mut impl PrecompileHandle,
	product_id: ProductId,
	caller: H160,
) -> EvmResult
where
	Runtime: pallet_tranche_system::Config + pallet_evm::Config,
{
	handle.record_cost(RuntimeHelper::<Runtime>::db_read_gas_cost())?;
	let product =
		with_size_charged(handle, pallet_tranche_system::Products::<Runtime>::get(product_id))?
			.ok_or_else(|| revert("product not found"))?;
	// Single-chain products never interact with pallet-tranche-investments (no
	// Hub-deployed Valuation to record against) — see
	// `SingleChainProductDetails`'s doc comment.
	let product = match product {
		pallet_tranche_system::ProductDetails::Multichain(product) => product,
		pallet_tranche_system::ProductDetails::SingleChain(_) => {
			return Err(revert("product is a single-chain product; not tracked here"))
		},
	};
	if product.valuation.valuation_address != caller {
		return Err(revert("caller is not product_id's registered Valuation contract"));
	}
	Ok(())
}

fn decode_order_type(order_type: u8) -> EvmResult<OrderType> {
	match order_type {
		0 => Ok(OrderType::Redeem),
		1 => Ok(OrderType::Deposit),
		_ => Err(revert("invalid order_type")),
	}
}

fn encode_order_type(order_type: OrderType) -> u8 {
	match order_type {
		OrderType::Redeem => 0,
		OrderType::Deposit => 1,
	}
}

/// Reverts rather than silently truncating if `value` doesn't fit `u64` —
/// shared by `get_pending_requests`'s `offset`/`limit` parameters.
fn to_u64(value: U256) -> EvmResult<u64> {
	if value > U256::from(u64::MAX) {
		return Err(revert("value exceeds u64::MAX"));
	}
	Ok(value.as_u64())
}

fn decode_allocations(
	allocations: &[EvmAllocation],
) -> EvmResult<BoundedVec<Allocation, ConstU32<MAX_ALLOCATIONS>>> {
	let mut bounded = BoundedVec::<Allocation, ConstU32<MAX_ALLOCATIONS>>::default();
	for (adapter_address, adapter_chain_id, amount) in allocations.iter().cloned() {
		let adapter = AdapterKey { address: adapter_address, chain_id: adapter_chain_id };
		bounded
			.try_push(Allocation { adapter, amount })
			.map_err(|_| revert("too many allocations"))?;
	}
	Ok(bounded)
}

fn decode_investment_approvals(
	approvals: &[EvmInvestmentApprovalInput],
) -> EvmResult<BoundedVec<InvestmentApprovalInput, ConstU32<MAX_SETTLEMENT_REQUESTS>>> {
	let mut bounded =
		BoundedVec::<InvestmentApprovalInput, ConstU32<MAX_SETTLEMENT_REQUESTS>>::default();
	for (request_id, allocations, receivable_amount) in approvals.iter().cloned() {
		let bounded_allocations = decode_allocations(&allocations)?;
		bounded
			.try_push(InvestmentApprovalInput {
				request_id,
				allocations: bounded_allocations,
				receivable_amount,
			})
			.map_err(|_| revert("too many approvals"))?;
	}
	Ok(bounded)
}

fn decode_asset_positions(
	positions: &[EvmAssetPosition],
) -> EvmResult<BoundedVec<AssetPosition, ConstU32<MAX_ASSET_POSITIONS>>> {
	let mut bounded = BoundedVec::<AssetPosition, ConstU32<MAX_ASSET_POSITIONS>>::default();
	for (asset, amount, price_usd, usd_value, counted) in positions.iter().cloned() {
		bounded
			.try_push(AssetPosition { asset, amount, price_usd, usd_value, counted })
			.map_err(|_| revert("too many asset positions"))?;
	}
	Ok(bounded)
}

fn encode_asset_position(position: &AssetPosition) -> EvmAssetPosition {
	(position.asset, position.amount, position.price_usd, position.usd_value, position.counted)
}

fn encode_adapter_valuation(valuation: &AdapterValuation) -> EvmAdapterValuation {
	(
		valuation.chain_id,
		valuation.adapter,
		valuation.epoch_id,
		valuation.valuation_cutoff,
		valuation.principal,
		valuation.positions.iter().map(encode_asset_position).collect(),
	)
}

fn decode_adapter_valuations(
	valuations: &[EvmAdapterValuation],
) -> EvmResult<BoundedVec<AdapterValuation, ConstU32<MAX_ADAPTER_VALUATIONS>>> {
	let mut bounded = BoundedVec::<AdapterValuation, ConstU32<MAX_ADAPTER_VALUATIONS>>::default();
	for (chain_id, adapter, epoch_id, valuation_cutoff, principal, positions) in
		valuations.iter().cloned()
	{
		let positions = decode_asset_positions(&positions)?;
		bounded
			.try_push(AdapterValuation {
				chain_id,
				adapter,
				epoch_id,
				valuation_cutoff,
				principal,
				positions,
			})
			.map_err(|_| revert("too many adapter valuations"))?;
	}
	Ok(bounded)
}

/// Bounded by `MAX_TRANCHE_INPUTS` (the product-wide cap across every chain),
/// not `MAX_TRANCHES_PER_CHAIN` (rescoped to a per-chain cap, 2026-08-20) — `tranches`
/// here spans a whole product's settlement, not any one chain's.
fn decode_tranche_settles(
	tranches: &[EvmTrancheSettle],
) -> EvmResult<BoundedVec<TrancheSettle, ConstU32<{ pallet_tranche_system::MAX_TRANCHE_INPUTS }>>> {
	let mut bounded = BoundedVec::<
		TrancheSettle,
		ConstU32<{ pallet_tranche_system::MAX_TRANCHE_INPUTS }>,
	>::default();
	for (vault_chain_id, vault_address, tranche_nav, share_price, units_outstanding, principal) in
		tranches.iter().cloned()
	{
		let vault = VaultId { chain_id: vault_chain_id, vault_address };
		bounded
			.try_push(TrancheSettle {
				vault,
				tranche_nav,
				share_price,
				units_outstanding,
				principal,
			})
			.map_err(|_| revert("too many tranches"))?;
	}
	Ok(bounded)
}
