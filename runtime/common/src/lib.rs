#![cfg_attr(not(feature = "std"), no_std)]

mod apis;
mod precompiles;
mod self_contained_call;

pub mod extensions;
pub mod migrations;

use frame_support::{
	dispatch::{GetDispatchInfo, PostDispatchInfo},
	traits::Get,
};
use frame_system::pallet_prelude::BlockNumberFor;
use pallet_bifrost_evm_tx_payment::{
	AcceptedFeeTokens, Call as TxPaymentCall, LastFeeTokenUpdate, Pallet, UserFeeToken,
};
use pallet_evm::AddressMapping;
use precompile_bifrost_evm_tx_payment::BifrostTransactionPaymentPrecompileCall;
use precompile_tranche_custom_flows::{
	universal::TrancheCustomFlowsUniversalPrecompileCall, TrancheCustomFlowsPrecompileCall,
};
use precompile_tranche_tx_registry::TrancheTxRegistryPrecompileCall;
use precompile_tranche_tx_registry_v2::TrancheTxRegistryV2PrecompileCall;
use precompile_tranche_tx_registry_v3::TrancheTxRegistryV3PrecompileCall;
use sp_core::{H160, U256};
use sp_runtime::traits::{Dispatchable, Saturating, Zero};
use sp_std::marker::PhantomData;

/// Gas limit for RPC-driven EVM execution (`EthereumRuntimeRPCApi::call`/`create`,
/// `DebugRuntimeApi::trace_call`): capped at `block gas limit × 10`, the default bound fc-rpc
/// applies to `eth_call`. Enforced in the runtime so the bound holds for every caller of these
/// runtime APIs, not only fc-rpc.
pub fn rpc_gas_limit<T: pallet_evm::Config>(gas_limit: U256) -> u64 {
	gas_limit.min(T::BlockGasLimit::get().saturating_mul(U256::from(10))).low_u64()
}

/// Filter for feeless EVM calls.
///
/// **IMPORTANT**: This filter has two different effects depending on where it's used:
///
/// 1. **Pool validation** (`validate_transaction_in_pool`):
///    - `is_zero_balance_callable`: Skips native balance check for gas fees
///    - Used for: ERC20 fee users (they pay in ERC20, not native) and fee setup calls
///    - For ERC20 fee users, validates they have sufficient token balance to cover fees
///
/// 2. **Runner execution** (`call`/`create`):
///    - `is_feeless`: Sets `effective_max_fee_per_gas = 0` (truly free call)
///    - Used for: Only fee setup calls (`setUserFeeToken`, `clearUserFeeToken`)
///
/// # Security
/// - Rate limiting prevents spam on fee token setup calls
/// - ERC20 fee payment validation happens both here (pool) and in `BifrostFeeAdapter::withdraw_fee()`
/// - DoS is prevented by checking token balance at pool validation time
///
/// Also covers a third, unrelated feeless case: `pallet-tranche-tx-registry`'s
/// `record_request_tx`/`record_settlement_tx`/`record_receive_tx`/`record_whitelist_tx` and
/// `pallet-tranche-custom-flows`'s `record_flow_tx` (which share one recorder account), but
/// only when called by the account currently registered as that pallet's tx recorder
/// (`TxRecorder`) — see the `R` type parameter and `TxRegistryRecorderCheck`. Unlike the
/// fee-token-setup calls above, this isn't rate-limited: the set of callers who can ever reach
/// these functions at all is already limited to one account
/// (`EnsureTxRecorder` rejects everyone else at the dispatch level), so there's no spam
/// surface here the way there would be for a call any EOA can trigger.
///
/// `R` is a second, independently-parametrized type (default `()`) rather than folding the
/// tx-recorder check straight into `T`'s own bounds, specifically so runtimes that don't wire up
/// `pallet-tranche-tx-registry` at all (as of 2026-08-09: mainnet, testnet) aren't forced to
/// implement its `Config` just to keep using this filter for the fee-token-setup calls above —
/// only a runtime that actually wants the tx-registry feeless rule opts in by passing
/// `TxRegistryRecorder<Runtime>` as `R` (see `runtime/dev`).
pub struct BifrostFeelessCalls<T, R = ()>(PhantomData<(T, R)>);

impl<T, R> pallet_evm::FeelessCallFilter for BifrostFeelessCalls<T, R>
where
	T: frame_system::Config + pallet_bifrost_evm_tx_payment::Config,
	T::RuntimeCall: Dispatchable<PostInfo = PostDispatchInfo> + GetDispatchInfo,
	<T::RuntimeCall as Dispatchable>::RuntimeOrigin: From<Option<T::AccountId>>,
	T::RuntimeCall: From<TxPaymentCall<T>>,
	R: TxRegistryRecorderCheck,
{
	/// Returns `true` if the call can be submitted with zero native balance.
	///
	/// This includes:
	/// - Users with ERC20 fee token set who have sufficient token balance
	/// - Fee token setup calls (truly feeless, rate-limited)
	fn is_zero_balance_callable(
		caller: H160,
		target: Option<H160>,
		input: &[u8],
		gas_limit: U256,
		base_fee: U256,
	) -> bool {
		// Case 1: Fee token setup calls (truly feeless). First, so that an account whose fee
		// token no longer covers its fees can still change or clear it.
		if Self::is_feeless_internal(caller, target, input) {
			return true;
		}

		// Case 2: Check if user has ERC20 fee token set
		UserFeeToken::<T>::get(caller)
			.is_some_and(|token| Self::validate_erc20_fee_user(caller, token, gas_limit, base_fee))
	}

	/// Returns `true` if the call should have zero gas fee (truly free).
	///
	/// Only fee token setup calls are truly feeless. ERC20 fee users
	/// will pay fees via BifrostFeeAdapter, so they are NOT truly feeless.
	fn is_feeless(caller: H160, target: Option<H160>, input: &[u8]) -> bool {
		Self::is_feeless_internal(caller, target, input)
	}
}

impl<T, R> BifrostFeelessCalls<T, R>
where
	T: frame_system::Config + pallet_bifrost_evm_tx_payment::Config,
	T::RuntimeCall: Dispatchable<PostInfo = PostDispatchInfo> + GetDispatchInfo,
	<T::RuntimeCall as Dispatchable>::RuntimeOrigin: From<Option<T::AccountId>>,
	T::RuntimeCall: From<TxPaymentCall<T>>,
	R: TxRegistryRecorderCheck,
{
	/// Validate that an ERC20 fee token user has sufficient balance to pay for the transaction.
	///
	/// This is called during pool validation to prevent transactions from users who
	/// don't have enough tokens to cover the estimated fee.
	///
	/// # Arguments
	/// * `caller` - The user's address
	/// * `token` - The ERC20 token address they want to use for fees
	/// * `gas_limit` - The transaction's gas limit
	/// * `base_fee` - The current base fee per gas
	///
	/// # Returns
	/// `true` if the user has sufficient token balance to cover estimated fees
	fn validate_erc20_fee_user(caller: H160, token: H160, gas_limit: U256, base_fee: U256) -> bool {
		// Check if ERC20 fee payment is enabled (native oracle must be set)
		if !Pallet::<T>::is_erc20_fee_enabled() {
			// ERC20 fee payment not enabled, user will fall back to native
			// In this case, don't allow zero-balance callable for ERC20 users
			return false;
		}

		// Check if token is still accepted and enabled
		let config = match AcceptedFeeTokens::<T>::get(token) {
			Some(c) => c,
			None => return false,
		};

		if !config.enabled {
			return false;
		}

		// Calculate estimated native fee: gas_limit * base_fee
		let estimated_native_fee = match gas_limit.checked_mul(base_fee) {
			Some(fee) => fee,
			None => return false, // Overflow
		};

		// Convert native fee to token amount
		let required_token_amount =
			match Pallet::<T>::convert_native_to_token(estimated_native_fee, token) {
				Ok(amount) => amount,
				Err(_) => return false, // Oracle/conversion failure
			};

		// Get user's token balance
		let balance =
			match pallet_bifrost_evm_tx_payment::erc20::get_token_balance::<T>(caller, token) {
				Ok(b) => b,
				Err(_) => return false,
			};

		// Check if user has enough tokens
		balance >= required_token_amount
	}

	/// Returns `true` if this call should have zero gas fee (feeless).
	///
	/// Two independent groups of feeless calls:
	/// - Fee token setup calls (`setUserFeeToken`/`clearUserFeeToken`) — see the doc comments
	///   further down.
	/// - `pallet-tranche-tx-registry`'s `record_*` calls, but only when `caller` is the
	///   registered tx recorder — see `R::is_tx_recorder` (`TxRegistryRecorderCheck`).
	///
	/// This is called internally and by the trait implementation.
	fn is_feeless_internal(caller: H160, target: Option<H160>, input: &[u8]) -> bool {
		// BifrostTransactionPayment precompile address: 0x0000000000000000000000000000000000000810
		const TX_PAYMENT_PRECOMPILE: H160 =
			H160([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x08, 0x10]);

		if let Some(is_feeless) = is_tranche_recorder_feeless::<R>(caller, target, input) {
			return is_feeless;
		}

		if let Some(target) = target {
			if target == TX_PAYMENT_PRECOMPILE && input.len() >= 4 {
				// Function selectors, derived the same way as the tx-registry ones
				// in `is_tranche_recorder_feeless` — computed by `precompile_utils`'s own macro straight from
				// `precompile-bifrost-evm-tx-payment`'s `#[precompile::public("...")]`
				// signature strings, not a hand-verified `cast sig` constant.
				type Call<T> = BifrostTransactionPaymentPrecompileCall<T>;
				let selector = u32::from_be_bytes([input[0], input[1], input[2], input[3]]);
				return if Call::<T>::set_user_fee_token_selectors().contains(&selector) {
					// Rate limit check first
					if Self::is_rate_limited(caller) {
						return false;
					}

					// Extract a token address from input and validate
					if let Some(token) = Self::extract_token_from_input(input) {
						// Check if the token is accepted and caller has minimum balance
						return Self::validate_feeless_set_token(caller, token);
					}

					// Invalid input format
					false
				} else if Call::<T>::clear_user_fee_token_selectors().contains(&selector) {
					// An account without a fee token has nothing to clear, so it pays.
					UserFeeToken::<T>::contains_key(caller) && !Self::is_rate_limited(caller)
				} else {
					false
				};
			}
		}
		false
	}

	/// Extract token address from `setUserFeeToken(address)` input data.
	///
	/// Input format: 4 bytes selector + 32 bytes address (left-padded)
	fn extract_token_from_input(input: &[u8]) -> Option<H160> {
		// setUserFeeToken(address) requires 4 + 32 = 36 bytes
		if input.len() < 36 {
			return None;
		}

		// Address is in bytes 16..36 (after 4 bytes selector + 12 bytes padding)
		Some(H160::from_slice(&input[16..36]))
	}

	/// Validate that the caller can use feeless setUserFeeToken for the given token.
	///
	/// Checks:
	/// 1. Token is registered in AcceptedFeeTokens
	/// 2. Token is enabled
	/// 3. Caller holds at least `min_balance` of the token (if min_balance > 0)
	fn validate_feeless_set_token(caller: H160, token: H160) -> bool {
		// Get token configuration
		let config = match AcceptedFeeTokens::<T>::get(token) {
			Some(c) => c,
			None => return false,
		};

		// Check if token is enabled
		if !config.enabled {
			return false;
		}

		// Check minimum balance requirement
		if !config.min_balance.is_zero() {
			let balance =
				match pallet_bifrost_evm_tx_payment::erc20::get_token_balance::<T>(caller, token) {
					Ok(b) => b,
					Err(_) => return false,
				};

			if balance < config.min_balance {
				return false;
			}
		}

		true
	}

	/// Check if the caller is currently rate-limited.
	fn is_rate_limited(caller: H160) -> bool {
		let cooldown = T::FeeTokenUpdateCooldown::get();

		// If cooldown is 0, rate limiting is disabled
		if cooldown.is_zero() {
			return false;
		}

		let current_block = frame_system::Pallet::<T>::block_number();

		if let Some(last_update) = LastFeeTokenUpdate::<T>::get(caller) {
			let earliest_allowed = last_update.saturating_add(cooldown);
			return current_block < earliest_allowed;
		}

		false
	}
}

/// Feeless rule for the tranche recorder's `record_*` calls, shared by
/// `BifrostFeelessCalls` and `TrancheRecorderFeelessCalls`.
///
/// Returns `None` when `target` isn't one of the tranche recorder precompiles (so the caller
/// can fall through to its own rules), or `Some(is_feeless)` when it is.
fn is_tranche_recorder_feeless<R: TxRegistryRecorderCheck>(
	caller: H160,
	target: Option<H160>,
	input: &[u8],
) -> Option<bool> {
	// TrancheTxRegistry precompile address: 0x0000000000000000000000000000000000000203
	const TX_REGISTRY_PRECOMPILE: H160 =
		H160([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x03]);

	// TrancheTxRegistryV2 precompile address: 0x0000000000000000000000000000000000000303
	// — chunked Collect/Response/Finalize settlement pipeline, new products only (see
	// docs/tranche-tx-registry/settlement-leg-chunking-design.md). A separate pallet and
	// a separate precompile address from v1's, but the same recorder identity (v2's
	// `Config::RecorderOrigin` is `pallet_tranche_tx_registry::EnsureTxRecorder`, not its
	// own) — see `R::is_tx_recorder`, reused unchanged for this branch too. `0x0303`
	// (not `0x0300`) to mirror v1's own offset for this pallet's slot (`0x0200` block:
	// system=+0, investments=+1, permissions=+2, tx-registry=+3, custom-flows=+4) — see
	// `runtime/dev/src/precompiles.rs`'s own comment on the `0x0300` block's layout.
	const TX_REGISTRY_PRECOMPILE_V2: H160 =
		H160([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x03, 0x03]);

	// TrancheTxRegistryV3 precompile address: 0x0000000000000000000000000000000000000703
	// — template-driven registry for every flow (see docs/tranche-tx-registry-v3/design.md),
	// same recorder identity as v1/v2.
	const TX_REGISTRY_PRECOMPILE_V3: H160 =
		H160([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x07, 0x03]);

	// TrancheCustomFlows precompile address: 0x0000000000000000000000000000000000000204
	const CUSTOM_FLOWS_PRECOMPILE: H160 =
		H160([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x04]);

	// Its non-EVM-compatible ("universal") interface: 0x0000000000000000000000000000000000000604
	// — same pallet and recorder, different ABI, so its own selector set.
	const CUSTOM_FLOWS_UNIVERSAL_PRECOMPILE: H160 =
		H160([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x06, 0x04]);

	let target = target?;
	if input.len() < 4 {
		return None;
	}
	let selector = u32::from_be_bytes([input[0], input[1], input[2], input[3]]);

	if target == TX_REGISTRY_PRECOMPILE {
		return Some(R::is_record_call_selector(selector) && R::is_tx_recorder(caller));
	}

	// Separate address, separate selector set (`is_record_call_selector_v2` — v2's
	// `record_*` functions have different ABI signatures, e.g. `record_settlement_tx`
	// gained `chunk_index`/`chunk_count`, so different selectors) — but the *same*
	// recorder identity check as v1 (`R::is_tx_recorder`, not a separate
	// `is_tx_recorder_v2`), matching `Config::RecorderOrigin` above. Correlated
	// correctly by construction: this branch only ever runs for calls actually
	// targeting the v2 address, so a v1 selector can never be evaluated here and
	// vice versa.
	if target == TX_REGISTRY_PRECOMPILE_V2 {
		return Some(R::is_record_call_selector_v2(selector) && R::is_tx_recorder(caller));
	}

	if target == TX_REGISTRY_PRECOMPILE_V3 {
		return Some(R::is_record_call_selector_v3(selector) && R::is_tx_recorder(caller));
	}

	// Same recorder account, same "only one caller can ever reach it"
	// property as the tx-registry branch above — `pallet-tranche-custom-flows`'s
	// `RecorderOrigin` rejects everyone else at dispatch.
	if target == CUSTOM_FLOWS_PRECOMPILE {
		return Some(R::is_custom_flow_record_selector(selector) && R::is_tx_recorder(caller));
	}

	if target == CUSTOM_FLOWS_UNIVERSAL_PRECOMPILE {
		return Some(
			R::is_custom_flow_universal_record_selector(selector) && R::is_tx_recorder(caller),
		);
	}

	None
}

/// Feeless call filter for runtimes that wire up the tranche recorder pallets but not
/// `pallet-bifrost-evm-tx-payment` (e.g. `runtime/private-mainnet-hub`). Only the
/// tx recorder's `record_*` calls are feeless — there is no ERC20 fee-token path, so a
/// zero-balance caller can submit exactly the calls that are also truly feeless.
pub struct TrancheRecorderFeelessCalls<R>(PhantomData<R>);

impl<R: TxRegistryRecorderCheck> pallet_evm::FeelessCallFilter for TrancheRecorderFeelessCalls<R> {
	fn is_zero_balance_callable(
		caller: H160,
		target: Option<H160>,
		input: &[u8],
		_gas_limit: U256,
		_base_fee: U256,
	) -> bool {
		Self::is_feeless(caller, target, input)
	}

	fn is_feeless(caller: H160, target: Option<H160>, input: &[u8]) -> bool {
		is_tranche_recorder_feeless::<R>(caller, target, input).unwrap_or(false)
	}
}

/// Checked by `BifrostFeelessCalls<T, R>`'s tx-registry branch to decide whether `caller` is
/// eligible for the `record_*` feeless rule — see `BifrostFeelessCalls`'s doc comment for why
/// this is its own trait/type parameter instead of a bound on `BifrostFeelessCalls`'s own `T`.
pub trait TxRegistryRecorderCheck {
	/// `true` iff `caller` is the single registered tx recorder — checked against
	/// `pallet_tranche_tx_registry::TxRecorder` (v1's storage). v2 and
	/// `pallet-tranche-custom-flows` both configure their own `Config::RecorderOrigin`
	/// as `pallet_tranche_tx_registry::EnsureTxRecorder` too (one recorder identity
	/// managed in one place, not three independent ones), so this same check is
	/// reused for all three — there is no separate "v2 recorder"/"custom-flows
	/// recorder" to check.
	fn is_tx_recorder(caller: H160) -> bool;
	/// `true` iff `selector` is one of v1 pallet-tranche-tx-registry's four
	/// `record_*` precompile functions. `TxRegistryRecorder<T>`'s impl derives
	/// this from the actual precompile-generated selectors
	/// (`TrancheTxRegistryPrecompileCall::{method}_selectors()`, computed by
	/// `precompile_utils`'s own macro straight from the same
	/// `#[precompile::public("...")]` signature strings the precompile
	/// dispatches on) rather than a hand-verified `cast sig` constant — a
	/// signature change there is now caught by the type system (the call
	/// site simply recompiles against the new value) instead of silently
	/// desyncing this filter from what the precompile actually accepts.
	fn is_record_call_selector(selector: u32) -> bool;
	/// `true` iff `selector` is one of v2 pallet-tranche-tx-registry-v2's four
	/// `record_*` precompile functions — the v2 analogue of
	/// `is_record_call_selector`, checked against the v2 precompile address
	/// (0x0303) instead of v1's (0x0203). A genuinely different selector set from
	/// v1's: v2's `record_settlement_tx` gained `chunk_index`/`chunk_count`
	/// (see `docs/tranche-tx-registry/settlement-leg-chunking-design.md`), so
	/// its ABI signature — and therefore its selector — differs from v1's even
	/// for the "same" logical function.
	fn is_record_call_selector_v2(selector: u32) -> bool;
	/// `true` iff `selector` is one of pallet-tranche-tx-registry-v3's three
	/// recorder functions (`record_tx`/`record_tx_batch`/`close_instance`),
	/// checked against the v3 precompile address (0x0703).
	fn is_record_call_selector_v3(selector: u32) -> bool;
	/// `true` iff `selector` is `pallet-tranche-custom-flows`'s single
	/// `record_flow_tx` precompile function — the custom-flows analogue of
	/// `is_record_call_selector`, checked against the custom-flows precompile
	/// address. The recorder identity is the same account as v1/v2, so
	/// `is_tx_recorder` is reused for it.
	fn is_custom_flow_record_selector(selector: u32) -> bool;
	/// Same as `is_custom_flow_record_selector`, for the custom-flows "universal"
	/// (non-EVM-compatible) precompile's own ABI.
	fn is_custom_flow_universal_record_selector(selector: u32) -> bool;
}

/// Default: no caller is ever the tx recorder, and no selector is ever a
/// record call. Used as `BifrostFeelessCalls`'s default `R`, so runtimes that
/// don't pass a concrete `R` get the pre-existing fee-token-setup-only
/// behavior with the tx-registry branch permanently inert (falls straight
/// through to `false`) — and, not depending on
/// `pallet_tranche_tx_registry`/`precompile_tranche_tx_registry`'s `Config`
/// bounds at all here, aren't forced to wire up either just to keep using
/// this filter (see `BifrostFeelessCalls`'s own doc comment).
impl TxRegistryRecorderCheck for () {
	fn is_tx_recorder(_caller: H160) -> bool {
		false
	}
	fn is_record_call_selector(_selector: u32) -> bool {
		false
	}
	fn is_record_call_selector_v2(_selector: u32) -> bool {
		false
	}
	fn is_record_call_selector_v3(_selector: u32) -> bool {
		false
	}
	fn is_custom_flow_record_selector(_selector: u32) -> bool {
		false
	}
	fn is_custom_flow_universal_record_selector(_selector: u32) -> bool {
		false
	}
}

/// Concrete `TxRegistryRecorderCheck` for a runtime that actually wires up
/// `pallet-tranche-tx-registry` v1 and v2 (see
/// `docs/tranche-tx-registry/settlement-leg-chunking-design.md` for why there are two —
/// separate pallets/precompile addresses, new products only on v2 — and
/// `pallet-tranche-custom-flows`, which shares the same recorder account) — checks
/// `caller` (an EVM address) against `pallet_tranche_tx_registry::TxRecorder` (v1's
/// storage; v2/custom-flows both configure their own `RecorderOrigin` to read that
/// same value, not a value of their own — one recorder identity, managed in one
/// place). Every pallet's `EnsureTxRecorder`/`RecorderOrigin` already rejects every
/// other caller at the dispatch level for `record_*`, so this only needs to mirror
/// that same comparison to know whether a `record_*` call is *eligible* to be
/// feeless in the first place. `is_record_call_selector`/`is_record_call_selector_v2`
/// are checked against the *matching* precompile address at each call site in
/// `is_feeless_internal` (v1's 0x0203 vs v2's 0x0303), so a v1 selector can never be
/// evaluated against the v2 branch or vice versa — precise by construction, not by
/// correlating a selector to a registry after the fact. Pass as
/// `BifrostFeelessCalls<Runtime, TxRegistryRecorder<Runtime>>`.
pub struct TxRegistryRecorder<T>(PhantomData<T>);

impl<T> TxRegistryRecorderCheck for TxRegistryRecorder<T>
where
	T: pallet_evm::Config
		+ pallet_tranche_tx_registry::Config
		+ pallet_tranche_tx_registry_v2::Config
		+ pallet_tranche_system::Config
		+ pallet_tranche_custom_flows::Config
		+ pallet_tranche_tx_registry_v3::Config
		+ frame_system::Config,
	T::RuntimeCall: Dispatchable<PostInfo = PostDispatchInfo> + GetDispatchInfo,
	T::RuntimeCall: From<pallet_tranche_tx_registry::Call<T>>,
	T::RuntimeCall: From<pallet_tranche_tx_registry_v2::Call<T>>,
	T::RuntimeCall: From<pallet_tranche_custom_flows::Call<T>>,
	T::RuntimeCall: From<pallet_tranche_tx_registry_v3::Call<T>>,
	BlockNumberFor<T>: Into<U256>,
	<T as pallet_evm::Config>::AddressMapping: AddressMapping<T::AccountId>,
{
	fn is_tx_recorder(caller: H160) -> bool {
		let caller_account = <T as pallet_evm::Config>::AddressMapping::into_account_id(caller);
		pallet_tranche_tx_registry::TxRecorder::<T>::get() == Some(caller_account)
	}

	fn is_record_call_selector(selector: u32) -> bool {
		type Call<T> = TrancheTxRegistryPrecompileCall<T>;
		Call::<T>::record_request_tx_selectors().contains(&selector)
			|| Call::<T>::record_settlement_tx_selectors().contains(&selector)
			|| Call::<T>::record_receive_tx_selectors().contains(&selector)
			|| Call::<T>::record_whitelist_tx_selectors().contains(&selector)
	}

	fn is_record_call_selector_v2(selector: u32) -> bool {
		type CallV2<T> = TrancheTxRegistryV2PrecompileCall<T>;
		CallV2::<T>::record_request_tx_selectors().contains(&selector)
			|| CallV2::<T>::record_settlement_tx_selectors().contains(&selector)
			|| CallV2::<T>::record_receive_tx_selectors().contains(&selector)
			|| CallV2::<T>::record_whitelist_tx_selectors().contains(&selector)
	}

	fn is_record_call_selector_v3(selector: u32) -> bool {
		type CallV3<T> = TrancheTxRegistryV3PrecompileCall<T>;
		CallV3::<T>::record_tx_selectors().contains(&selector)
			|| CallV3::<T>::record_tx_batch_selectors().contains(&selector)
			|| CallV3::<T>::close_instance_selectors().contains(&selector)
	}

	fn is_custom_flow_record_selector(selector: u32) -> bool {
		TrancheCustomFlowsPrecompileCall::<T>::record_flow_tx_selectors().contains(&selector)
	}

	fn is_custom_flow_universal_record_selector(selector: u32) -> bool {
		TrancheCustomFlowsUniversalPrecompileCall::<T>::record_flow_tx_selectors()
			.contains(&selector)
	}
}

/// `TxRegistryRecorderCheck` for a runtime that carries tx-registry **v3 alone** (no v1
/// registry, so no shared recorder identity — e.g. `private-mainnet-hub`): the recorder is
/// v3's own `pallet_tranche_tx_registry_v3::TxRecorder` (the account its
/// `EnsureTxRecorder` accepts), and only v3's `record_*` selectors are recorder calls.
/// Pass as `TrancheRecorderFeelessCalls<TxRegistryV3Recorder<Runtime>>`.
pub struct TxRegistryV3Recorder<T>(PhantomData<T>);

impl<T> TxRegistryRecorderCheck for TxRegistryV3Recorder<T>
where
	T: pallet_evm::Config + pallet_tranche_tx_registry_v3::Config + frame_system::Config,
	T::RuntimeCall: Dispatchable<PostInfo = PostDispatchInfo> + GetDispatchInfo,
	T::RuntimeCall: From<pallet_tranche_tx_registry_v3::Call<T>>,
	BlockNumberFor<T>: Into<U256>,
	<T as pallet_evm::Config>::AddressMapping: AddressMapping<T::AccountId>,
{
	fn is_tx_recorder(caller: H160) -> bool {
		let caller_account = <T as pallet_evm::Config>::AddressMapping::into_account_id(caller);
		pallet_tranche_tx_registry_v3::TxRecorder::<T>::get() == Some(caller_account)
	}

	fn is_record_call_selector(_selector: u32) -> bool {
		false
	}

	fn is_record_call_selector_v2(_selector: u32) -> bool {
		false
	}

	fn is_record_call_selector_v3(selector: u32) -> bool {
		type CallV3<T> = TrancheTxRegistryV3PrecompileCall<T>;
		CallV3::<T>::record_tx_selectors().contains(&selector)
			|| CallV3::<T>::record_tx_batch_selectors().contains(&selector)
			|| CallV3::<T>::close_instance_selectors().contains(&selector)
	}

	fn is_custom_flow_record_selector(_selector: u32) -> bool {
		false
	}

	fn is_custom_flow_universal_record_selector(_selector: u32) -> bool {
		false
	}
}
